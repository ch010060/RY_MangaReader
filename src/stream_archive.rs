// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Keep logical page order separate from physical decompression order. A
//! single-image block goes directly to the requesting page worker. Shared
//! blocks get one producer per book and a seekable, anonymous temporary file.

use crate::{natural_cmp, rar_backend, seven_backend, ArcKind, Book};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Condvar, Mutex, Weak};
use std::time::SystemTime;

pub(super) struct Item {
    pub name: String,
    pub ordinal: usize,
    pub size: u64,
    pub group: usize,
}

enum Backend {
    Rar,
    Seven(seven_backend::Index),
}

struct Source {
    path: PathBuf,
    identity: same_file::Handle,
    size: u64,
    modified: Option<SystemTime>,
}

impl Source {
    fn capture(path: &Path) -> Result<Self, String> {
        let identity = same_file::Handle::from_path(path).map_err(|e| e.to_string())?;
        let meta = identity.as_file().metadata().map_err(|e| e.to_string())?;
        Ok(Self {
            path: path.to_owned(),
            identity,
            size: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    fn check(&self) -> Result<(), String> {
        let now = Self::capture(&self.path)?;
        if now.identity != self.identity || now.size != self.size || now.modified != self.modified {
            return Err("壓縮檔已變更，請重新開啟".into());
        }
        Ok(())
    }
}

pub(super) struct Reader(Arc<Shared>);

pub(super) struct Page {
    reader: Weak<Shared>,
    group: usize,
    ordinal: usize,
}

struct Shared {
    source: Source,
    backend: Backend,
    // Physical (ordinal, size) pairs in the exact order emitted by the decoder.
    groups: HashMap<usize, Vec<(usize, u64)>>,
    pages: Vec<(usize, usize)>,
    solid: Option<Solid>,
    cancel: AtomicBool,
    failed: AtomicBool,
    // Do not allocate several large LZMA dictionaries for concurrent TOC,
    // scrub, lookahead and full-size page requests.
    seven_gate: Mutex<()>,
}

struct Solid {
    queue: mpsc::Sender<usize>,
    file: Mutex<File>,
    state: Mutex<Progress>,
    changed: Condvar,
}

#[derive(Default)]
struct Progress {
    requested: HashSet<usize>,
    ready: HashMap<usize, (u64, usize)>,
    errors: HashMap<usize, String>,
}

pub(super) fn open(
    path: &Path,
    kind: ArcKind,
    cancel: &AtomicBool,
) -> Result<Option<Book>, String> {
    let source = Source::capture(path)?;
    let (backend, items) = match kind {
        ArcKind::Rar => {
            let Some(items) = rar_backend::list(path, cancel)? else {
                return Ok(None);
            };
            (Backend::Rar, items)
        }
        ArcKind::SevenZ => {
            let Some((items, index)) = seven_backend::list(path, cancel)? else {
                return Ok(None);
            };
            (Backend::Seven(index), items)
        }
        ArcKind::Zip => unreachable!(),
    };
    source.check()?;
    if cancel.load(SeqCst) {
        return Err("已取消".into());
    }
    build(source, backend, items).map(Some)
}

fn build(source: Source, backend: Backend, mut items: Vec<Item>) -> Result<Book, String> {
    if items.is_empty() {
        return Err("這個壓縮檔裡沒有支援的圖片".into());
    }
    let mut groups = HashMap::<_, Vec<_>>::new();
    for item in &items {
        groups
            .entry(item.group)
            .or_default()
            .push((item.ordinal, item.size));
    }
    items.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    let (names, pages) = items
        .into_iter()
        .map(|i| (i.name, (i.group, i.ordinal)))
        .unzip();
    let (queue, rx) = mpsc::channel();
    let solid = if groups.values().any(|g| g.len() > 1) {
        Some(Solid {
            queue,
            file: Mutex::new(tempfile::tempfile().map_err(|e| format!("無法建立暫存檔：{e}"))?),
            state: Mutex::default(),
            changed: Condvar::new(),
        })
    } else {
        None
    };
    let shared = Arc::new(Shared {
        source,
        backend,
        groups,
        pages,
        solid,
        cancel: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        seven_gate: Mutex::new(()),
    });
    if shared.solid.is_some() {
        let weak = Arc::downgrade(&shared);
        std::thread::Builder::new()
            .name("solid-archive".into())
            .spawn(move || {
                while let Ok(group) = rx.recv() {
                    let Some(reader) = weak.upgrade() else { break };
                    if reader.cancel.load(SeqCst) {
                        break;
                    }
                    let solid = reader.solid.as_ref().unwrap();
                    if let Err(error) =
                        reader.decode(group, &mut |ordinal, bytes| solid.publish(ordinal, bytes))
                    {
                        reader.failed.store(true, SeqCst);
                        solid.state.lock().unwrap().errors.insert(group, error);
                        solid.changed.notify_all();
                    }
                }
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(Book::Stream {
        names,
        reader: Reader(shared),
    })
}

impl Reader {
    pub(super) fn page(&self, index: usize) -> Result<Page, String> {
        let &(group, ordinal) = self.0.pages.get(index).ok_or("頁碼超出範圍")?;
        Ok(Page {
            reader: Arc::downgrade(&self.0),
            group,
            ordinal,
        })
    }

    pub(super) fn skipped(&self) -> usize {
        match &self.0.backend {
            Backend::Rar => 0,
            Backend::Seven(index) => index.skipped,
        }
    }

    pub(super) fn healthy(&self) -> bool {
        self.skipped() == 0 && !self.0.failed.load(SeqCst)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.cancel.store(true, SeqCst);
        if let Some(solid) = &self.0.solid {
            // Synchronize with waiters without ever waiting for disk I/O.
            let _guard = solid.state.lock().unwrap();
            solid.changed.notify_all();
        }
    }
}

impl Shared {
    fn decode(
        &self,
        group: usize,
        emit: &mut dyn FnMut(usize, Vec<u8>) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut expected = self.groups[&group].iter();
        // Withhold only the last page until the decoder has checked the end
        // of the block. An unfinished block must not count as fully read.
        let mut last = None;
        let mut checked = |ordinal, bytes: Vec<u8>| {
            if self.cancel.load(SeqCst) {
                return Err("已取消".into());
            }
            if expected.next() != Some(&(ordinal, bytes.len() as u64)) {
                return Err("壓縮檔項目與目錄不符".into());
            }
            if expected.len() == 0 {
                last = Some((ordinal, bytes));
                Ok(())
            } else {
                emit(ordinal, bytes)
            }
        };
        let _gate =
            matches!(self.backend, Backend::Seven(_)).then(|| self.seven_gate.lock().unwrap());
        if self.cancel.load(SeqCst) {
            return Err("已取消".into());
        }
        self.source.check()?;
        let path = &self.source.path;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &self.backend {
            Backend::Rar => rar_backend::decode(path, group, &self.cancel, &mut checked),
            Backend::Seven(index) => index.decode(path, group, &self.cancel, &mut checked),
        }))
        .map_err(|_| "解壓縮時發生內部錯誤")??;
        self.source.check()?;
        if self.cancel.load(SeqCst) {
            return Err("已取消".into());
        }
        let (ordinal, bytes) = last.ok_or("壓縮檔內容不完整")?;
        emit(ordinal, bytes)
    }
}

impl Page {
    pub(super) fn read(self) -> Result<Vec<u8>, String> {
        let reader = self.reader.upgrade().ok_or("已取消")?;
        let result = if reader.groups[&self.group].len() == 1 {
            let mut data = None;
            reader
                .decode(self.group, &mut |_, bytes| {
                    data = Some(bytes);
                    Ok(())
                })
                .and_then(|()| data.ok_or_else(|| "壓縮檔內容不完整".into()))
        } else {
            reader
                .solid
                .as_ref()
                .unwrap()
                .read(&reader, self.group, self.ordinal)
        };
        if result.is_err() {
            reader.failed.store(true, SeqCst);
        }
        result
    }
}

impl Solid {
    fn publish(&self, ordinal: usize, bytes: Vec<u8>) -> Result<(), String> {
        let offset = {
            let mut file = self.file.lock().unwrap();
            let offset = file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
            file.write_all(&bytes)
                .map_err(|e| format!("寫入暫存檔失敗：{e}"))?;
            offset
        };
        self.state
            .lock()
            .unwrap()
            .ready
            .insert(ordinal, (offset, bytes.len()));
        self.changed.notify_all();
        Ok(())
    }

    fn read(&self, reader: &Shared, group: usize, ordinal: usize) -> Result<Vec<u8>, String> {
        let mut state = self.state.lock().unwrap();
        if state.requested.insert(group) {
            self.queue.send(group).map_err(|e| e.to_string())?;
        }
        let (offset, size) = loop {
            if reader.cancel.load(SeqCst) {
                return Err("已取消".into());
            }
            if let Some(err) = state.errors.get(&group) {
                return Err(err.clone());
            }
            if let Some(&location) = state.ready.get(&ordinal) {
                break location;
            }
            state = self.changed.wait(state).unwrap();
        };
        drop(state);
        reader.source.check()?;
        let mut data = vec![0; size];
        let mut file = self.file.lock().unwrap();
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| e.to_string())?;
        file.read_exact(&mut data).map_err(|e| e.to_string())?;
        Ok(data)
    }
}
