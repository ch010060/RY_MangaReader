// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Keep logical page order separate from physical decompression order. A
//! single-image block goes directly to the requesting page worker. Shared
//! blocks have one producer each, with a shared concurrency and storage budget.

use crate::{
    natural_cmp, rar_backend, reader_budget, seven_backend, work_gate::Gate, ArcKind, Book,
};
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
    seven_gate: Gate,
}

struct Solid {
    queue: mpsc::Sender<()>,
    file: Mutex<Option<File>>,
    state: Mutex<Progress>,
    changed: Condvar,
}

#[derive(Default)]
struct Progress {
    started: HashSet<usize>,
    pending: Vec<Demand>,
    ready: HashMap<usize, Location>,
    resident: Vec<usize>,
    used: usize,
    errors: HashMap<usize, String>,
}

#[derive(Clone)]
enum Location {
    Memory(Arc<Vec<u8>>),
    Disk(u64, usize),
}

struct Demand {
    group: usize,
    waiters: usize,
    foreground: usize,
}

impl Progress {
    fn take_next(&mut self) -> Option<usize> {
        if self.pending.is_empty() {
            return None;
        }
        let i = self
            .pending
            .iter()
            .position(|job| job.foreground > 0)
            .unwrap_or(0);
        let job = self.pending.remove(i);
        self.started.insert(job.group);
        Some(job.group)
    }

    // A waiter may move away before a producer starts. Only remove the
    // queued block if no other page, preview or layout scan still wants it.
    fn withdraw(&mut self, group: usize, foreground: bool) {
        if let Some(i) = self.pending.iter().position(|job| job.group == group) {
            let demand = &mut self.pending[i];
            demand.waiters -= 1;
            demand.foreground -= usize::from(foreground);
            if demand.waiters == 0 {
                self.pending.remove(i);
            }
        }
    }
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
            file: Mutex::new(None),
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
        seven_gate: Gate::default(),
    });
    // Idle producers do not allocate a dictionary. Admission is evaluated
    // at the start of each block so memory headroom can recover mid-book.
    let workers = if matches!(shared.backend, Backend::Seven(_)) {
        2
    } else {
        1
    };
    let rx = Arc::new(Mutex::new(rx));
    for _ in 0..workers.min(shared.groups.values().filter(|g| g.len() > 1).count()) {
        let rx = rx.clone();
        let weak = Arc::downgrade(&shared);
        std::thread::Builder::new()
            .name("solid-archive".into())
            .spawn(move || {
                loop {
                    // Do not hold the receiver lock while decompressing.
                    let signal = rx.lock().unwrap().recv();
                    if signal.is_err() {
                        break;
                    }
                    let Some(reader) = weak.upgrade() else { break };
                    if reader.cancel.load(SeqCst) {
                        break;
                    }
                    let solid = reader.solid.as_ref().unwrap();
                    // A producer can wait behind another solid block or a
                    // direct read. Leave demands cancellable until admitted.
                    let foreground = solid
                        .state
                        .lock()
                        .unwrap()
                        .pending
                        .iter()
                        .any(|d| d.foreground > 0);
                    let Some(_permit) =
                        reader.seven_gate.enter(reader.workers(), foreground, &|| {
                            !reader.cancel.load(SeqCst)
                                && !solid.state.lock().unwrap().pending.is_empty()
                        })
                    else {
                        continue;
                    };
                    let Some(group) = solid.state.lock().unwrap().take_next() else {
                        continue;
                    };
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
    fn workers(&self) -> usize {
        match &self.backend {
            Backend::Rar => 1,
            Backend::Seven(index) => reader_budget::seven_workers(index.small_blocks),
        }
    }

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
    pub(super) fn rar_entry(&self) -> Option<(usize, u64)> {
        let reader = self.reader.upgrade()?;
        let entries = &reader.groups[&self.group];
        (matches!(reader.backend, Backend::Rar) && entries.len() == 1).then(|| entries[0])
    }

    pub(super) fn with_source<T>(
        &self,
        f: impl FnOnce(&Path) -> Result<T, String>,
    ) -> Result<T, String> {
        let reader = self.reader.upgrade().ok_or("已取消")?;
        reader.source.check()?;
        let result = f(&reader.source.path);
        reader.source.check()?;
        result
    }

    pub(super) fn parallel_group(&self) -> Option<usize> {
        let reader = self.reader.upgrade()?;
        (reader.workers() > 1).then_some(self.group)
    }

    pub(super) fn probe_prefix(&self, buf: &mut [u8], wanted: &dyn Fn() -> bool) -> Option<u64> {
        let reader = self.reader.upgrade()?;
        let current = || !reader.cancel.load(SeqCst) && wanted();
        if reader.groups[&self.group].len() > 1 {
            let solid = reader.solid.as_ref()?;
            let location = solid
                .wait(&reader, self.group, self.ordinal, false, &current)?
                .ok()?;
            let size = solid.prefix(location, buf)?;
            return current().then_some(size);
        }
        let Backend::Seven(index) = &reader.backend else {
            return None;
        };
        let _permit = reader.seven_gate.enter(reader.workers(), false, &current)?;
        reader.source.check().ok()?;
        let size = index.prefix(&reader.source.path, self.group, self.ordinal, buf)?;
        reader.source.check().ok()?;
        current().then_some(size)
    }

    pub(super) fn read(self) -> Result<Vec<u8>, String> {
        self.read_while(&|| true)
            .unwrap_or_else(|| Err("已取消".into()))
    }

    pub(super) fn read_while(self, wanted: &dyn Fn() -> bool) -> Option<Result<Vec<u8>, String>> {
        self.read_prioritized(false, wanted)
    }

    pub(super) fn read_prioritized(
        self,
        foreground: bool,
        wanted: &dyn Fn() -> bool,
    ) -> Option<Result<Vec<u8>, String>> {
        let reader = self.reader.upgrade()?;
        let current = || !reader.cancel.load(SeqCst) && wanted();
        if !current() {
            return None;
        }
        let result = if reader.groups[&self.group].len() == 1 {
            let _permit = if matches!(reader.backend, Backend::Seven(_)) {
                Some(
                    reader
                        .seven_gate
                        .enter(reader.workers(), foreground, &current)?,
                )
            } else {
                None
            };
            let mut data = None;
            reader
                .decode(self.group, &mut |_, bytes| {
                    data = Some(bytes);
                    Ok(())
                })
                .and_then(|()| data.ok_or_else(|| "壓縮檔內容不完整".into()))
        } else {
            let solid = reader.solid.as_ref().unwrap();
            solid
                .wait(&reader, self.group, self.ordinal, foreground, &current)?
                .and_then(|location| solid.load(location))
        };
        if result.is_err() {
            reader.failed.store(true, SeqCst);
        }
        Some(result)
    }
}

impl Solid {
    fn publish(&self, ordinal: usize, bytes: Vec<u8>) -> Result<(), String> {
        self.store(ordinal, bytes, reader_budget::cache_bytes())
    }

    fn append(&self, bytes: &[u8]) -> Result<Location, String> {
        let mut handle = self.file.lock().unwrap();
        if handle.is_none() {
            *handle = Some(tempfile::tempfile().map_err(|e| format!("無法建立暫存檔：{e}"))?);
        }
        let file = handle.as_mut().unwrap();
        let offset = file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        file.write_all(bytes)
            .map_err(|e| format!("寫入暫存檔失敗：{e}"))?;
        Ok(Location::Disk(offset, bytes.len()))
    }

    // Keep encoded pages, not pixels. Charge actual allocation capacity.
    // Overflow goes straight to disk, so reading a long book does not churn
    // RAM or require a second pass through its solid dictionary.
    fn store(&self, ordinal: usize, bytes: Vec<u8>, budget: usize) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.used + bytes.capacity() <= budget {
            state.used += bytes.capacity();
            state.resident.push(ordinal);
            state
                .ready
                .insert(ordinal, Location::Memory(Arc::new(bytes)));
            self.changed.notify_all();
            return Ok(());
        }
        // On a budget drop, spill at most one older allocation per new page.
        // The old location stays readable throughout I/O.
        let spill = if state.used > budget {
            state.resident.pop().map(|i| (i, state.ready[&i].clone()))
        } else {
            None
        };
        drop(state);
        if let Some((i, Location::Memory(old))) = spill {
            let disk = self.append(&old).inspect_err(|_| {
                self.state.lock().unwrap().resident.push(i);
            })?;
            let mut state = self.state.lock().unwrap();
            state.ready.insert(i, disk);
            state.used -= old.capacity();
        }
        let location = self.append(&bytes)?;
        self.state.lock().unwrap().ready.insert(ordinal, location);
        self.changed.notify_all();
        Ok(())
    }

    fn wait(
        &self,
        reader: &Shared,
        group: usize,
        ordinal: usize,
        foreground: bool,
        current: &dyn Fn() -> bool,
    ) -> Option<Result<Location, String>> {
        let mut state = self.state.lock().unwrap();
        if !state.started.contains(&group) {
            if let Some(demand) = state.pending.iter_mut().find(|d| d.group == group) {
                demand.waiters += 1;
                demand.foreground += usize::from(foreground);
            } else {
                if self.queue.send(()).is_err() {
                    return Some(Err("背景解壓執行緒已停止".into()));
                }
                state.pending.push(Demand {
                    group,
                    waiters: 1,
                    foreground: usize::from(foreground),
                });
            }
        }
        let location = loop {
            if !current() {
                state.withdraw(group, foreground);
                return None;
            }
            if let Some(err) = state.errors.get(&group) {
                return Some(Err(err.clone()));
            }
            if let Some(location) = state.ready.get(&ordinal) {
                break location.clone();
            }
            state = self
                .changed
                .wait_timeout(state, std::time::Duration::from_millis(10))
                .unwrap()
                .0;
        };
        drop(state);
        Some(reader.source.check().map(|()| location))
    }

    // Never clone or read back a multi-MiB cached page just to get its dimensions.
    fn prefix(&self, location: Location, buf: &mut [u8]) -> Option<u64> {
        match location {
            Location::Memory(bytes) => {
                buf.copy_from_slice(bytes.get(..buf.len())?);
                Some(bytes.len() as u64)
            }
            Location::Disk(offset, size) if size >= buf.len() => {
                self.read_at(offset, buf).ok()?;
                Some(size as u64)
            }
            _ => None,
        }
    }

    fn load(&self, location: Location) -> Result<Vec<u8>, String> {
        let (offset, size) = match location {
            Location::Memory(data) => return Ok((*data).clone()),
            Location::Disk(offset, size) => (offset, size),
        };
        let mut data = vec![0; size];
        self.read_at(offset, &mut data)?;
        Ok(data)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
        let mut handle = self.file.lock().unwrap();
        let file = handle.as_mut().ok_or("暫存檔已關閉")?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| e.to_string())?;
        file.read_exact(buf).map_err(|e| e.to_string())
    }
}

#[test]
fn foreground_blocks_overtake_probes_and_cancelled_waiters_dont_poison_the_book() {
    let mut state = Progress::default();
    state.pending = vec![
        Demand {
            group: 2,
            waiters: 2,
            foreground: 1,
        },
        Demand {
            group: 3,
            waiters: 1,
            foreground: 1,
        },
        Demand {
            group: 4,
            waiters: 1,
            foreground: 0,
        },
    ];
    state.withdraw(2, true);
    state.withdraw(4, false);
    assert_eq!(state.take_next(), Some(3));
    assert_eq!(state.take_next(), Some(2));
    assert!(state.take_next().is_none());
    assert!(!state.started.contains(&4));
}

#[test]
fn solid_cache_spills_under_pressure_and_keeps_every_page_readable() {
    let solid = Solid {
        queue: mpsc::channel().0,
        file: Mutex::default(),
        state: Mutex::default(),
        changed: Condvar::new(),
    };
    solid.store(1, vec![11; 8], 8).unwrap();
    assert!(solid.file.lock().unwrap().is_none());
    solid.store(2, vec![22; 8], 8).unwrap();
    let get = |i| {
        let location = solid.state.lock().unwrap().ready[&i].clone();
        let mut prefix = [0; 2];
        assert_eq!(solid.prefix(location.clone(), &mut prefix).unwrap(), 8);
        let data = solid.load(location).unwrap();
        assert_eq!(&data[..2], &prefix);
        data
    };
    assert_eq!(get(1), vec![11; 8]);
    assert_eq!(get(2), vec![22; 8]);
    assert_eq!(solid.state.lock().unwrap().used, 8);
    solid.store(3, vec![33; 8], 0).unwrap();
    assert_eq!(solid.state.lock().unwrap().used, 0);
    assert_eq!(get(1), vec![11; 8]);
    assert_eq!(get(2), vec![22; 8]);
    assert_eq!(get(3), vec![33; 8]);
    assert_eq!(
        solid
            .file
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .metadata()
            .unwrap()
            .len(),
        24
    );
}

#[test]
fn stale_solid_wait_withdraws_demand_without_marking_book_failed() {
    let source = tempfile::NamedTempFile::new().unwrap();
    let (queue, _rx) = mpsc::channel();
    let reader = Reader(Arc::new(Shared {
        source: Source::capture(source.path()).unwrap(),
        backend: Backend::Rar,
        groups: HashMap::from([(0, vec![(0, 8), (1, 8)])]),
        pages: vec![(0, 0), (0, 1)],
        solid: Some(Solid {
            queue,
            file: Mutex::default(),
            state: Mutex::default(),
            changed: Condvar::new(),
        }),
        cancel: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        seven_gate: Gate::default(),
    }));
    let wanted = AtomicBool::new(true);
    assert!(reader
        .page(1)
        .unwrap()
        .read_prioritized(true, &|| wanted.swap(false, SeqCst))
        .is_none());
    let solid = reader.0.solid.as_ref().unwrap();
    assert!(solid.state.lock().unwrap().pending.is_empty());
    assert!(reader.healthy());
}

#[test]
fn failed_spill_keeps_old_page_tracked_and_new_page_unpublished() {
    let read_only = tempfile::NamedTempFile::new().unwrap();
    let solid = Solid {
        queue: mpsc::channel().0,
        file: Mutex::new(Some(File::open(read_only.path()).unwrap())),
        state: Mutex::default(),
        changed: Condvar::new(),
    };
    solid.store(1, vec![1; 8], 8).unwrap();
    assert!(solid.store(2, vec![2; 8], 0).is_err());
    let state = solid.state.lock().unwrap();
    assert_eq!(state.resident, [1]);
    assert_eq!(state.used, 8);
    assert!(matches!(state.ready.get(&1), Some(Location::Memory(_))));
    assert!(!state.ready.contains_key(&2));
}
