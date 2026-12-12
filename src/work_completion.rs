use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};

const MARK_PATH_ESCAPE: &AsciiSet = &CONTROLS.add(b'%');

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FinishAction {
    #[default]
    None,
    MarkRead,
    Recycle,
}

impl FinishAction {
    pub fn parse(value: &str) -> Self {
        match value {
            "mark" => Self::MarkRead,
            "recycle" => Self::Recycle,
            _ => Self::None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::MarkRead => "mark",
            Self::Recycle => "recycle",
        }
    }
}

pub fn work_key(path: &Path) -> Option<PathBuf> {
    std::path::absolute(path).ok()
}

pub fn encode_mark(path: &Path, stamp: u64) -> Option<String> {
    let path = utf8_percent_encode(path.to_str()?, MARK_PATH_ESCAPE);
    Some(format!("{stamp:016x}\t{path}"))
}

pub fn decode_mark(value: &str) -> Option<(PathBuf, u64)> {
    let (stamp, path) = value.split_once('\t')?;
    let path = PathBuf::from(percent_decode_str(path).decode_utf8().ok()?.as_ref());
    let stamp = u64::from_str_radix(stamp, 16).ok()?;
    path.is_absolute().then_some((path, stamp))
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes directory junctions and other reparse points.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn ordinary_meta(path: &Path) -> Option<Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    (!is_link(&meta)).then_some(meta)
}

#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}

impl FileStamp {
    fn from_meta(meta: Metadata) -> Option<Self> {
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            created: meta.created().ok(),
        })
    }

    fn hash(&self, hash: &mut StampHasher) {
        hash.add(&self.len.to_le_bytes());
        hash.time(Some(self.modified));
        hash.time(self.created);
    }
}

// Stable across launches and compiler versions. The recycle check also compares
// the exact metadata and source identity, independently of this badge fingerprint.
struct StampHasher(u64);

impl StampHasher {
    fn add(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
        }
    }

    fn time(&mut self, time: Option<SystemTime>) {
        let nanos = time.map(|time| match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_nanos() as i128,
            Err(error) => -(error.duration().as_nanos() as i128),
        });
        self.add(&nanos.unwrap_or(i128::MIN).to_le_bytes());
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct WorkSnapshot {
    pub path: PathBuf,
    is_dir: bool,
    source: FileStamp,
    entries: Vec<(String, FileStamp)>,
    identity: Option<same_file::Handle>,
}

impl WorkSnapshot {
    pub fn capture(path: &Path, kind: super::EntryKind, protect_identity: bool) -> Option<Self> {
        if protect_identity
            && path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        {
            return None;
        }
        let path = work_key(path)?;
        path.to_str()?;
        path.file_name()?;
        let meta = ordinary_meta(&path)?;
        let is_dir = meta.is_dir();
        let entries = if is_dir && kind == super::EntryKind::Folder {
            let mut entries = Vec::new();
            let mut has_image = false;
            for entry in fs::read_dir(&path).ok()? {
                let entry = entry.ok()?;
                let meta = ordinary_meta(&entry.path())?;
                if !meta.is_file() {
                    return None;
                }
                let name = entry.file_name().into_string().ok()?;
                let ext = Path::new(&name)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                // This folder can contain sidecars, but never a second work.
                if super::ARCHIVE_EXTS.contains(&ext.as_str())
                    || super::VIDEO_EXTS.contains(&ext.as_str())
                    || ext == "pdf"
                {
                    return None;
                }
                has_image |= super::is_image_name(&name);
                entries.push((name, FileStamp::from_meta(meta)?));
            }
            if !has_image {
                return None;
            }
            entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            entries
        } else if meta.is_file() && kind == super::EntryKind::Archive {
            Vec::new()
        } else {
            return None;
        };
        let identity = if protect_identity {
            // Reject aliases, junctions, and traversals on the entire original path.
            for ancestor in path.ancestors().skip(1) {
                if !ordinary_meta(ancestor)?.is_dir() {
                    return None;
                }
            }
            Some(same_file::Handle::from_path(&path).ok()?)
        } else {
            None
        };
        Some(Self {
            path,
            is_dir,
            source: FileStamp::from_meta(meta)?,
            entries,
            identity,
        })
    }

    pub fn stamp(&self) -> u64 {
        let mut hash = StampHasher(0xcbf29ce484222325);
        hash.add(&[1, u8::from(self.is_dir)]);
        self.source.hash(&mut hash);
        for (name, meta) in &self.entries {
            hash.add(&(name.len() as u64).to_le_bytes());
            hash.add(name.as_bytes());
            meta.hash(&mut hash);
        }
        hash.0
    }

    pub fn matches_folder_pages(&self, pages: &[PathBuf]) -> bool {
        let names: Vec<_> = self
            .entries
            .iter()
            .filter_map(|(name, _)| super::is_image_name(name).then_some(name.as_str()))
            .collect();
        let mut pages: Vec<_> = pages
            .iter()
            .filter_map(|page| page.file_name()?.to_str())
            .collect();
        pages.sort_unstable();
        self.is_dir && names == pages
    }

    pub fn unchanged(&self) -> bool {
        let kind = if self.is_dir {
            super::EntryKind::Folder
        } else {
            super::EntryKind::Archive
        };
        Self::capture(&self.path, kind, self.identity.is_some()).as_ref() == Some(self)
    }

    pub fn is_same_work(&self, other: &Path) -> bool {
        work_key(other).as_ref() == Some(&self.path)
            || same_file::is_same_file(&self.path, other).unwrap_or(true)
    }

    pub fn recycle(self) -> Result<(), String> {
        if self.identity.is_none() {
            return Err("The source work changed or is unavailable.".into());
        }
        recycle_native(&self)
    }
}

#[derive(Default)]
pub struct ReadingRound {
    pub source: Option<WorkSnapshot>,
    seen: Vec<bool>,
    unseen: usize,
    last_view: Option<usize>,
}

impl ReadingRound {
    pub fn new(source: Option<WorkSnapshot>, pages: usize) -> Self {
        if source.is_none() {
            return Self::default();
        }
        Self {
            source,
            seen: vec![false; pages],
            unseen: pages,
            last_view: None,
        }
    }

    pub fn presented(&mut self, anchor: usize, visible: &[usize]) {
        self.last_view = None;
        let last = self.seen.len().checked_sub(1);
        for &page in visible {
            if let Some(seen) = self.seen.get_mut(page) {
                if !*seen {
                    *seen = true;
                    self.unseen -= 1;
                }
                if Some(page) == last {
                    self.last_view = Some(anchor);
                }
            }
        }
    }

    pub fn finished(&self, anchor: usize) -> bool {
        self.unseen == 0 && self.last_view == Some(anchor)
    }

    pub fn is_tracking(&self) -> bool {
        !self.seen.is_empty()
    }
}

#[cfg(windows)]
fn recycle_native(source: &WorkSnapshot) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName, SHQueryRecycleBinW,
        FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NOERRORUI,
        FOF_NO_CONNECTED_ELEMENTS, FOF_SILENT, FOF_WANTNUKEWARNING, SHQUERYRBINFO,
    };

    let Some(Component::Prefix(prefix)) = source.path.components().next() else {
        return Err("The Recycle Bin requires a local fixed drive.".into());
    };
    let drive = match prefix.kind() {
        Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive,
        _ => return Err("The Recycle Bin requires a local fixed drive.".into()),
    };
    let root = [u16::from(drive), b':' as u16, b'\\' as u16, 0];
    let path: Vec<u16> = source
        .path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    unsafe {
        let root = PCWSTR(root.as_ptr());
        if GetDriveTypeW(root) != 3 {
            return Err("The Recycle Bin requires a local fixed drive.".into());
        }
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            ..Default::default()
        };
        SHQueryRecycleBinW(root, &mut info).map_err(|error| error.to_string())?;
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|error| error.to_string())?;
        let _apartment = Apartment;
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)
                .map_err(|error| error.to_string())?;
        operation
            .SetOperationFlags(
                FOFX_RECYCLEONDELETE
                    | FOF_ALLOWUNDO
                    | FOF_NO_CONNECTED_ELEMENTS
                    | FOF_SILENT
                    | FOF_NOERRORUI
                    | FOF_WANTNUKEWARNING
                    | FOFX_EARLYFAILURE,
            )
            .map_err(|error| error.to_string())?;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)
            .map_err(|error| error.to_string())?;
        if !source.unchanged() {
            return Err("The source work changed or is unavailable.".into());
        }
        operation
            .DeleteItem(&item, None)
            .map_err(|error| error.to_string())?;
        operation
            .PerformOperations()
            .map_err(|error| error.to_string())?;
        if operation
            .GetAnyOperationsAborted()
            .map_err(|error| error.to_string())?
            .as_bool()
        {
            return Err("Windows cancelled the Recycle Bin operation.".into());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn recycle_native(source: &WorkSnapshot) -> Result<(), String> {
    use std::ffi::{c_char, CString};
    use std::os::unix::ffi::OsStrExt;

    extern "C" {
        fn ry_trash_item(path: *const c_char) -> bool;
    }

    let path =
        CString::new(source.path.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
    if !source.unchanged() {
        return Err("The source work changed or is unavailable.".into());
    }
    if unsafe { ry_trash_item(path.as_ptr()) } {
        Ok(())
    } else {
        Err("macOS could not move the work to the Trash.".into())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn recycle_native(_source: &WorkSnapshot) -> Result<(), String> {
    Err("Moving works to the Recycle Bin is unavailable on this platform.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EntryKind, State};

    #[test]
    fn seen_pages_require_the_last_page_in_the_current_view() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("book.cbz");
        fs::write(&archive, b"fixture").unwrap();
        let source = WorkSnapshot::capture(&archive, EntryKind::Archive, false).unwrap();
        let mut round = ReadingRound::new(Some(source), 3);
        round.presented(0, &[0]);
        round.presented(2, &[2]);
        assert!(!round.finished(2));
        round.presented(1, &[1, 2]);
        assert!(round.finished(1));
        assert!(!round.finished(2));
        round.presented(1, &[]);
        assert!(!round.finished(1));
        assert!(!ReadingRound::default().finished(1));
    }

    #[test]
    fn old_state_defaults_to_none_and_marks_survive_a_state_file_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("漫畫 %2F.cbz");
        fs::write(&archive, b"fixture").unwrap();
        let source = WorkSnapshot::capture(&archive, EntryKind::Archive, false).unwrap();
        let stamp = source.stamp();
        let mut state = State::from_text("mouse_left_button_next\ttrue\n");
        assert_eq!(state.finish_action, FinishAction::None);
        state.finish_action = FinishAction::MarkRead;
        state.read_works.insert(archive.clone(), stamp);
        let path = dir.path().join("state.txt");
        crate::write_state_atomically(&path, state.to_text().as_bytes()).unwrap();
        let restored = State::from_text(&fs::read_to_string(path).unwrap());
        assert!(restored.mouse_left_button_next);
        assert_eq!(restored.finish_action, FinishAction::MarkRead);
        assert_eq!(restored.read_works.get(&archive), Some(&stamp));
    }

    #[test]
    fn unsafe_recycle_leaves_changed_works_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        fs::create_dir(&work).unwrap();
        // macOS TMPDIR commonly starts with /var, itself a symlink. This test
        // needs an initially eligible work before changing its contents.
        #[cfg(target_os = "macos")]
        let work = work.canonicalize().unwrap();
        let page = work.join("page.png");
        fs::write(&page, b"fixture").unwrap();
        let original = WorkSnapshot::capture(&work, EntryKind::Folder, true).unwrap();
        assert!(original.matches_folder_pages(&[page.clone()]));
        fs::write(&page, b"new contents").unwrap();
        assert!(!original.unchanged());
        assert!(original.recycle().is_err());
        assert_eq!(fs::read(page).unwrap(), b"new contents");
        fs::create_dir(work.join(".nested")).unwrap();
        assert!(WorkSnapshot::capture(&work, EntryKind::Folder, false).is_none());
    }

    #[test]
    fn next_leaf_folder_can_be_read_without_a_source_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("page.png"), b"fixture").unwrap();
        fs::write(dir.path().join("bonus.mp4"), b"fixture").unwrap();
        let (book, path, _) = crate::Book::open(
            dir.path(),
            crate::SortSpec {
                key: crate::SortKey::Name,
                asc: true,
            },
        )
        .unwrap();
        assert!(WorkSnapshot::capture(&path, EntryKind::Folder, true).is_none());
        assert!(book.can_finish_previous_work(&path, false));
        fs::create_dir(dir.path().join(".nested")).unwrap();
        assert!(!book.can_finish_previous_work(&path, false));
    }
}
