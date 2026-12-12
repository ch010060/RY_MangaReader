// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{work_key, App, Book, Fit, State, FIXED_ZOOM_PRESETS};
use percent_encoding::{percent_decode_str, utf8_percent_encode, CONTROLS};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct ReadingPreferences {
    continuous: bool,
    spread: bool,
    rtl: bool,
    cover_alone: bool,
    fit: Fit,
    trim: bool,
}

#[derive(Clone, PartialEq)]
pub(super) struct BookPreferences {
    reading: ReadingPreferences,
    starts: GroupStarts,
}

// Folder pages can move when the user sorts them. Archives and PDFs have
// a fixed page order, so their boundaries can keep compact numeric indices.
#[derive(Clone, PartialEq)]
enum GroupStarts {
    Pages(BTreeSet<usize>),
    Files(BTreeSet<String>),
}

impl GroupStarts {
    fn capture(book: &Book, indices: &BTreeSet<usize>) -> Self {
        match book {
            Book::Folder { files } => Self::Files(
                indices
                    .iter()
                    .filter_map(|&i| Some(files.get(i)?.file_name()?.to_str()?.to_owned()))
                    .collect(),
            ),
            _ => Self::Pages(indices.clone()),
        }
    }

    fn indices(&self, book: &Book) -> BTreeSet<usize> {
        match (book, self) {
            (Book::Folder { files }, Self::Files(names)) if !names.is_empty() => files
                .iter()
                .enumerate()
                .filter_map(|(i, path)| names.contains(path.file_name()?.to_str()?).then_some(i))
                .collect(),
            (Book::Folder { .. }, _) | (_, Self::Files(_)) => BTreeSet::new(),
            (_, Self::Pages(pages)) => pages.range(1..book.len().max(1)).copied().collect(),
        }
    }

    fn decode(list: &str) -> Option<Self> {
        if let Some(names) = list.strip_prefix("files:") {
            let files = names
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| {
                    percent_decode_str(s)
                        .decode_utf8()
                        .ok()
                        .map(|s| s.into_owned())
                })
                .collect::<Option<_>>()?;
            Some(Self::Files(files))
        } else {
            let pages = list
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| s.parse().ok())
                .collect::<Option<_>>()?;
            Some(Self::Pages(pages))
        }
    }

    fn encode(&self) -> String {
        const ESCAPE: &percent_encoding::AsciiSet = &CONTROLS.add(b'%').add(b',');
        match self {
            Self::Pages(indices) => indices
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(","),
            Self::Files(files) => format!(
                "files:{}",
                files
                    .iter()
                    .map(|s| utf8_percent_encode(s, ESCAPE).to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

impl Fit {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "window" => Some(Self::Window),
            "width" => Some(Self::Width),
            "original" => Some(Self::Original),
            _ => value
                .strip_prefix("fixed:")?
                .parse()
                .ok()
                .filter(|p| FIXED_ZOOM_PRESETS.contains(p))
                .map(Self::Fixed),
        }
    }

    pub(super) fn setting(self) -> String {
        match self {
            Self::Window => "window".to_owned(),
            Self::Width => "width".to_owned(),
            Self::Original => "original".to_owned(),
            Self::Fixed(percent) => format!("fixed:{percent}"),
        }
    }
}

impl BookPreferences {
    pub(super) fn decode(line: &str) -> Option<(PathBuf, Self)> {
        let mut fields = line.split('\t');
        let reading = ReadingPreferences {
            continuous: fields.next()?.parse().ok()?,
            spread: fields.next()?.parse().ok()?,
            rtl: fields.next()?.parse().ok()?,
            cover_alone: fields.next()?.parse().ok()?,
            fit: Fit::parse(fields.next()?)?,
            trim: fields.next()?.parse().ok()?,
        };
        let starts = GroupStarts::decode(fields.next()?)?;
        let path = PathBuf::from(
            percent_decode_str(fields.next()?)
                .decode_utf8()
                .ok()?
                .as_ref(),
        );
        (path.is_absolute() && fields.next().is_none()).then_some((path, Self { reading, starts }))
    }

    pub(super) fn encode(&self, path: &Path) -> Option<String> {
        const ESCAPE: &percent_encoding::AsciiSet = &CONTROLS.add(b'%');
        let path = utf8_percent_encode(path.to_str()?, ESCAPE);
        let starts = self.starts.encode();
        let p = self.reading;
        Some(format!(
            "book_preferences\t{}\t{}\t{}\t{}\t{}\t{}\t{starts}\t{path}\n",
            p.continuous,
            p.spread,
            p.rtl,
            p.cover_alone,
            p.fit.setting(),
            p.trim
        ))
    }
}

impl State {
    fn reading_defaults(&self) -> ReadingPreferences {
        ReadingPreferences {
            continuous: self.continuous_reading,
            spread: self.spread.unwrap_or(false),
            rtl: self.rtl.unwrap_or(true),
            cover_alone: self.cover_alone.unwrap_or(true),
            fit: self.fit.unwrap_or(Fit::Window),
            trim: self.trim_margins,
        }
    }

    fn reading_for(&self, path: &Path) -> Option<&BookPreferences> {
        self.book_preferences.get(&work_key(path)?)
    }

    // Called after the OS confirms the move. Restarting a reading round or
    // marking a work read must never discard its layout.
    pub(super) fn forget_recycled_work(&mut self, path: &Path) {
        self.aspect_cache.remove(path);
        self.book_preferences.remove(path);
        self.read_works.remove(path);
        self.clear_book_progress(&path.to_string_lossy());
    }
}

impl App {
    pub(super) fn reading_preferences(&self) -> ReadingPreferences {
        ReadingPreferences {
            continuous: self.continuous_reading,
            spread: self.spread,
            rtl: self.rtl,
            cover_alone: self.cover_alone,
            fit: self.fit,
            trim: self.trim_margins,
        }
    }

    pub(super) fn restore_grouping(&mut self, path: &Path) {
        self.spread_starts = self
            .book
            .as_ref()
            .zip(self.state.reading_for(path))
            .map(|(book, prefs)| prefs.starts.indices(book))
            .unwrap_or_default();
    }

    pub(super) fn restore_reading(&mut self, source: Option<(&Path, &Book)>) {
        let saved =
            source.and_then(|(path, book)| self.state.reading_for(path).map(|prefs| (prefs, book)));
        self.spread_starts = saved
            .map(|(prefs, book)| prefs.starts.indices(book))
            .unwrap_or_default();
        let p = saved.map_or_else(|| self.state.reading_defaults(), |(prefs, _)| prefs.reading);
        self.continuous_reading = p.continuous;
        self.spread = p.spread;
        self.rtl = p.rtl;
        self.cover_alone = p.cover_alone;
        self.fit = p.fit;
        self.trim_margins = p.trim;
        *self.page_work.lock().unwrap() = 0..0;
    }

    pub(super) fn reset_book_preferences(&mut self, ctx: &eframe::egui::Context) {
        if let Some(path) = self.book_path.as_deref().and_then(work_key) {
            self.state.book_preferences.remove(&path);
        }
        self.set_continuous_reading(self.state.continuous_reading, ctx);
        self.restore_reading(None);
        self.paged_scroll_position = None;
        self.state.save();
        ctx.request_repaint();
    }

    pub(super) fn remember_preferences(&mut self) {
        self.state.sort_key = Some(self.sort.key);
        self.state.sort_asc = Some(self.sort.asc);
        if let Some(book) = &self.book {
            let Some(key) = self.book_path.as_deref().and_then(work_key) else {
                return;
            };
            let reading = self.reading_preferences();
            if reading == self.state.reading_defaults() && self.spread_starts.is_empty() {
                self.state.book_preferences.remove(&key);
            } else {
                self.state.book_preferences.insert(
                    key,
                    BookPreferences {
                        reading,
                        starts: GroupStarts::capture(book, &self.spread_starts),
                    },
                );
            }
        } else {
            self.state.continuous_reading = self.continuous_reading;
            self.state.spread = Some(self.spread);
            self.state.rtl = Some(self.rtl);
            self.state.cover_alone = Some(self.cover_alone);
            self.state.fit = Some(self.fit);
            self.state.trim_margins = self.trim_margins;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> (State, PathBuf, PathBuf) {
        let a = work_key(Path::new("漫畫 %2F.cbz")).unwrap();
        let b = a.with_file_name("second");
        let mut state = State::from_text("fit\twidth\nrtl\tfalse\n");
        for path in [&a, &b] {
            let mut prefs = BookPreferences {
                reading: state.reading_defaults(),
                starts: GroupStarts::Pages(BTreeSet::from([2, 4])),
            };
            prefs.reading.continuous = true;
            prefs.reading.trim = true;
            prefs.reading.fit = Fit::Fixed(120);
            state.book_preferences.insert(path.clone(), prefs);
        }
        (state, a, b)
    }

    #[test]
    fn per_work_settings_round_trip_without_modifying_defaults() {
        let (state, a, _) = sample();
        let loaded = State::from_text(&state.to_text());
        assert!(loaded.book_preferences == state.book_preferences);
        let p = loaded.reading_for(&a).unwrap();
        assert!(p.reading.continuous && p.reading.trim && p.reading.fit == Fit::Fixed(120));
        assert!(p.starts == GroupStarts::Pages(BTreeSet::from([2, 4])));
        assert!(loaded.reading_for(&a.with_file_name("new")).is_none());
        let fresh = loaded.reading_defaults();
        assert!(!fresh.continuous && !fresh.rtl && fresh.fit == Fit::Width);
    }

    #[test]
    fn folder_boundaries_follow_filenames_through_sorting_and_reopening() {
        let folder = |files: &[&str]| Book::Folder {
            files: files.iter().map(PathBuf::from).collect(),
        };
        let name = "03,%2C漫畫.png";
        let before = folder(&["01.png", "02.png", name, "04.png"]);
        let starts = GroupStarts::capture(&before, &BTreeSet::from([2]));
        let restored = GroupStarts::decode(&starts.encode()).unwrap();
        let reversed = folder(&["04.png", name, "02.png", "01.png"]);
        assert_eq!(restored.indices(&reversed), BTreeSet::from([1]));
        assert!(restored
            .indices(&folder(&["01.png", "02.png", "04.png"]))
            .is_empty());
    }

    #[test]
    fn only_successful_recycle_forgets_layout_and_progress_for_the_completed_work() {
        let (mut state, a, b) = sample();
        let name = a.to_string_lossy().into_owned();
        state.clear_book_progress(&name);
        state.read_works.insert(a.clone(), 42);
        assert!(state.book_preferences.contains_key(&a));
        state.pos.insert(name.clone(), 3);
        state.forget_recycled_work(&a);
        let loaded = State::from_text(&state.to_text());
        assert!(!loaded.pos.contains_key(&name));
        assert!(!loaded.read_works.contains_key(&a));
        assert!(!loaded.book_preferences.contains_key(&a));
        assert!(loaded.book_preferences.contains_key(&b));
    }
}
