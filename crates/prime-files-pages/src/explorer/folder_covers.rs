//! A folder in the icons view drawn as the first picture or video inside it,
//! full size, instead of Windows' folder with a small preview tucked in
//! (issue #39, what FolderThumbnailFix does for Explorer). On with
//! `ui.folder_previews`.
//!
//! Which file stands for a folder is read off the UI thread, once per folder,
//! and kept; the picture itself is the file's ordinary thumbnail.

use gpui::{Context, WeakEntity};
use std::collections::{HashMap, HashSet};

use super::ExplorerPane;

/// Files looked at in a folder before giving up: a folder of tens of
/// thousands is not read whole to find its cover.
const SCAN_LIMIT: usize = 5000;
/// Folders remembered before the memory starts over.
const KEPT: usize = 5000;
/// Folders of one pane read at once. A screen of folders on a share that
/// stopped answering holds each question about 21 s, and `ask_disk` has 30
/// places for the whole app: without this the covers took them all, and a
/// click on a place got "unknown" until they came back.
const READ_AT_ONCE: usize = 8;

/// The kinds a cover is taken from: what the Shell makes thumbnails of.
const PICTURES: [&str; 13] = [
    "jpg", "jpeg", "png", "webp", "bmp", "gif", "heic", "tif", "tiff", "mp4", "mov", "mkv", "webm",
];

/// Which file stands for each folder, by path; `None` for one with nothing
/// to show.
#[derive(Default)]
pub(crate) struct FolderCovers {
    found: HashMap<String, Option<String>>,
    asked: HashSet<String>,
    /// A folder on screen waited for a place: the next answer draws again,
    /// which is what asks for it.
    held_back: bool,
}

impl FolderCovers {
    // Whether to read `folder` now.
    fn begin(&mut self, folder: &str) -> bool {
        if self.asked.contains(folder) {
            return false;
        }
        if self.asked.len() >= READ_AT_ONCE {
            self.held_back = true;
            return false;
        }
        self.asked.insert(folder.to_string());
        true
    }

    // Takes the answer for `folder`, `None` when `ask_disk` was full and did
    // not ask: nothing is learned, so the folder is not marked as having no
    // cover, and it does not draw again, which would ask again at once.
    // Whether the pane has to draw.
    fn arrived(&mut self, folder: String, answer: Option<Option<String>>) -> bool {
        self.asked.remove(&folder);
        let Some(cover) = answer else {
            return false;
        };
        if self.found.len() >= KEPT {
            self.found.clear();
        }
        let has_cover = cover.is_some();
        self.found.insert(folder, cover);
        std::mem::take(&mut self.held_back) || has_cover
    }
}

impl ExplorerPane {
    /// The file to draw `folder` as, once known; asks for it the first time.
    pub(crate) fn folder_cover(&mut self, folder: &str, cx: &mut Context<Self>) -> Option<String> {
        if let Some(found) = self.folder_covers.found.get(folder) {
            return found.clone();
        }
        if !self.folder_covers.begin(folder) {
            return None;
        }
        let wanted = folder.to_string();
        let read = super::ask_disk::ask(cx, {
            let folder = wanted.clone();
            move || first_picture(std::path::Path::new(&folder))
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let answer = read.await;
            this.update(cx, |page, cx| {
                if page.folder_covers.arrived(wanted, answer) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        None
    }

    /// Forgets the covers, so a folder whose pictures changed is read again
    /// (a refresh of the folder on screen). What is being read stays counted:
    /// those questions still hold their places.
    pub(crate) fn forget_folder_covers(&mut self) {
        self.folder_covers.found.clear();
    }
}

// The first picture or video in `folder` by name, as the folder lists it.
fn first_picture(folder: &std::path::Path) -> Option<String> {
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .take(SCAN_LIMIT)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter(|entry| {
            entry
                .path()
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| PICTURES.contains(&extension.to_ascii_lowercase().as_str()))
        })
        .min_by_key(|entry| entry.file_name().to_string_lossy().to_lowercase())
        .map(|entry| entry.path().to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::{FolderCovers, READ_AT_ONCE, first_picture};

    #[test]
    fn a_screen_of_folders_is_read_a_few_at_a_time() {
        let mut covers = FolderCovers::default();
        let started = (0..READ_AT_ONCE + 5).filter(|n| covers.begin(&format!("C:\\{n}"))).count();
        assert_eq!(started, READ_AT_ONCE);
        assert!(!covers.begin("C:\\0"), "the same folder was asked twice");
        // An answer with no cover still draws, or the rest would never ask.
        assert!(covers.arrived("C:\\0".into(), Some(None)));
        assert!(covers.begin(&format!("C:\\{READ_AT_ONCE}")));
        assert!(!covers.arrived("C:\\1".into(), Some(None)), "nobody was waiting");
    }

    #[test]
    fn a_question_not_asked_is_not_an_answer() {
        let mut covers = FolderCovers::default();
        assert!(covers.begin("C:\\a"));
        assert!(!covers.arrived("C:\\a".into(), None));
        assert!(!covers.found.contains_key("C:\\a"));
        assert!(covers.begin("C:\\a"));
    }

    #[test]
    fn the_cover_is_the_first_picture_by_name() {
        let folder = std::env::temp_dir().join(format!("prime-files-covers-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("sub.jpg")).ok();
        for name in ["notes.txt", "b.PNG", "a.mp4", "c.jpg"] {
            std::fs::write(folder.join(name), b"x").ok();
        }
        let cover = first_picture(&folder);
        std::fs::remove_dir_all(&folder).ok();
        assert_eq!(cover.as_deref().and_then(|path| path.rsplit(['\\', '/']).next()), Some("a.mp4"));
    }

    #[test]
    fn a_folder_without_pictures_has_no_cover() {
        let folder = std::env::temp_dir().join(format!("prime-files-covers-none-{}", std::process::id()));
        std::fs::create_dir_all(&folder).ok();
        std::fs::write(folder.join("readme.md"), b"x").ok();
        let cover = first_picture(&folder);
        std::fs::remove_dir_all(&folder).ok();
        assert_eq!(cover, None);
    }
}
