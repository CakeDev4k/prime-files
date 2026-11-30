//! The picture another program is about to save, for the "Save as" screen.
//!
//! The dialog has a name and a folder, never the picture, so it is looked for
//! where the program keeps it: a Firefox's cache holds what its page shows,
//! and a Chromium writes a download to a temporary file while the dialog is
//! still up. Of any other program there is only its window to show, and it is
//! said to be that. Everything is read from this computer, and only looked at.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// The longest side a picture is decoded at.
const EDGE: u32 = 1400;
/// How long the search through a cache may take.
const SEARCH: Duration = Duration::from_millis(10000);

/// Where a picture came from, which says how far it can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The picture itself.
    Exact,
    /// One of several with that name: the one seen last.
    Likely,
    /// The program's window.
    Window,
}

/// A picture found, premultiplied BGRA.
pub struct Found {
    /// Its width as decoded.
    pub width: u32,
    /// Its height as decoded.
    pub height: u32,
    /// The pixels.
    pub pixels: Vec<u8>,
    /// See [`Source`].
    pub source: Source,
}

impl Found {
    /// The picture's own size, when it was not made smaller to be shown.
    pub fn size(&self) -> Option<(u32, u32)> {
        (self.source != Source::Window && self.width.max(self.height) < EDGE).then_some((self.width, self.height))
    }
}

const EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "jfif", "jpe", "webp", "gif", "bmp", "avif", "tif", "tiff", "heic", "heif", "jxl", "ico",
];

fn is_image_extension(extension: &str) -> bool {
    EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(extension))
}

/// Whether what is saved as `name`, with the type of `patterns`, is a picture.
pub fn is_image(name: &str, patterns: Option<&[String]>) -> bool {
    match Path::new(name).extension().and_then(|extension| extension.to_str()) {
        Some(extension) if is_image_extension(extension) => true,
        _ => patterns.is_some_and(|patterns| {
            patterns.iter().any(|pattern| pattern.rsplit('.').next().is_some_and(is_image_extension))
        }),
    }
}

/// Looks for the picture `program` is saving as `name`. Blocks: it reads the
/// disk, and may wait on the program.
pub fn find(dialog: isize, program: &str, name: &str, folder: Option<&str>) -> Option<Found> {
    let decode = |path: &Path, source: Source| {
        let (width, height, pixels) =
            crate::explorer::picture::decode_fitted(&path.to_string_lossy(), EDGE).ok()?;
        Some(Found { width, height, pixels, source })
    };
    let found = match firefox_cache(program) {
        Some(profiles) => in_caches(&profiles, name).and_then(|(path, source)| decode(&path, source)),
        None => downloading(program, folder).and_then(|path| decode(&path, Source::Exact)),
    };
    found.or_else(|| {
        let owner = crate::save_dialog::owner(dialog)?;
        let (width, height, pixels) = platform::picture_of(owner, EDGE)?;
        Some(Found { width, height, pixels, source: Source::Window })
    })
}

// ---- Firefox and what is built from it ----

fn firefox_cache(program: &str) -> Option<PathBuf> {
    let folder = match program {
        "firefox.exe" => "Mozilla/Firefox",
        "zen.exe" => "zen",
        "librewolf.exe" => "librewolf",
        "floorp.exe" => "Floorp",
        "waterfox.exe" => "Waterfox",
        _ => return None,
    };
    Some(dirs::cache_dir()?.join(folder).join("Profiles"))
}

#[allow(clippy::disallowed_methods)]
fn in_caches(profiles: &Path, name: &str) -> Option<(PathBuf, Source)> {
    let mut entries: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(profiles)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|profile| std::fs::read_dir(profile.path().join("cache2").join("entries")).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0));

    let started = Instant::now();
    // The newest entry's address, its largest copy (a site serves a picture
    // small and whole under one name), and whether another address has the
    // name too.
    let mut best: Option<(String, u64, PathBuf)> = None;
    let mut others = false;
    // The newest first: what is being saved was most likely just seen, and a
    // whole cache not read since Windows started takes some eight seconds.
    let found = entries.chunks(1200).map(|entries| matching(entries, name, started)).find(|found| !found.is_empty());
    for (path, address, length) in found.unwrap_or_default() {
        let address = picture_identity(&address);
        match &mut best {
            None => best = Some((address, length, path)),
            Some((known, longest, kept)) if *known == address => {
                if length > *longest {
                    *longest = length;
                    *kept = path;
                }
            }
            Some(_) => others = true,
        }
    }
    best.map(|(_, _, path)| (path, if others { Source::Likely } else { Source::Exact }))
}

// The entries that are pictures of that name, newest first. Thousands of
// files, each opened for a few bytes: the disk and the antivirus take them
// side by side, in a fraction of the time one after the other takes.
fn matching(entries: &[(SystemTime, PathBuf)], name: &str, started: Instant) -> Vec<(PathBuf, String, u64)> {
    const THREADS: usize = 8;
    let mut found: Vec<(usize, (PathBuf, String, u64))> = std::thread::scope(|scope| {
        let searches: Vec<_> = (0..THREADS)
            .map(|thread| {
                scope.spawn(move || {
                    let mut found = Vec::new();
                    for (index, (_, path)) in entries.iter().enumerate().skip(thread).step_by(THREADS) {
                        if started.elapsed() > SEARCH {
                            break;
                        }
                        let Some((address, length)) = cache_entry(path) else {
                            continue;
                        };
                        if names_match(&address, name) && starts_as_image(path) {
                            found.push((index, (path.clone(), address, length)));
                        }
                    }
                    found
                })
            })
            .collect();
        searches.into_iter().filter_map(|search| search.join().ok()).flatten().collect()
    });
    found.sort_by_key(|(index, _)| *index);
    found.into_iter().map(|(_, entry)| entry).collect()
}

// The address an entry of the cache holds and the length of its content. The
// entry is the content, then (at the offset its last four bytes give) a hash
// for each 256 KB of it, and a header that ends with the key.
#[allow(clippy::disallowed_methods)]
fn cache_entry(path: &Path) -> Option<(String, u64)> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    const CHUNK: u64 = 256 * 1024;
    let mut file = std::fs::File::open(path).ok()?;
    let whole = file.seek(SeekFrom::End(0)).ok()?;
    file.seek(SeekFrom::Start(whole.checked_sub(4)?)).ok()?;
    let mut word = [0u8; 4];
    file.read_exact(&mut word).ok()?;
    let length = u64::from(u32::from_be_bytes(word));
    let header = length + 4 + 2 * length.div_ceil(CHUNK);
    if header + 32 > whole {
        return None;
    }
    file.seek(SeekFrom::Start(header)).ok()?;
    let mut fields = [0u8; 32];
    file.read_exact(&mut fields).ok()?;
    let field = |index: usize| {
        fields.get(index * 4..index * 4 + 4).and_then(|bytes| bytes.try_into().ok()).map(u32::from_be_bytes)
    };
    let key_length = u64::from(field(6)?);
    if key_length == 0 || key_length > 16 * 1024 || header + 32 + key_length > whole {
        return None;
    }
    // The flags came with the second version; before it the key is there.
    file.seek(SeekFrom::Start(header + if field(0)? >= 2 { 32 } else { 28 })).ok()?;
    let mut key = vec![0u8; key_length as usize];
    file.read_exact(&mut key).ok()?;
    let key = String::from_utf8(key).ok()?;
    // Before the address, what the entry is kept apart by: "O^partitionKey=…,:".
    let address = key.split_once(":http").map(|(_, rest)| format!("http{rest}")).or_else(|| {
        key.starts_with("http").then(|| key.clone())
    })?;
    Some((address, length))
}

fn picture_address(address: &str) -> String {
    let address = address.split(['?', '#']).next().unwrap_or(address);
    // What Discord shows and what it saves are the same file on two hosts.
    address.replacen("media.discordapp.net", "cdn.discordapp.com", 1)
}

// What makes two entries the same picture. A name that is a hash says it by
// itself: Pinterest keeps each size of a picture in a folder of its own.
fn picture_identity(address: &str) -> String {
    let address = picture_address(address);
    let stem = plain_stem(address.rsplit('/').next().unwrap_or_default());
    let is_hash = stem.len() >= 20 && stem.chars().all(|character| character.is_ascii_hexdigit());
    if is_hash { stem } else { address }
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let code = (byte == b'%')
            .then(|| text.get(at + 1..at + 3).and_then(|code| u8::from_str_radix(code, 16).ok()))
            .flatten();
        out.push(code.unwrap_or(byte));
        at += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

// What is left of a name once written on the disk: browsers change the
// characters Windows refuses, and the extension to the picture's own.
fn plain_stem(name: &str) -> String {
    let stem = match Path::new(name).extension().and_then(|extension| extension.to_str()) {
        Some(extension) if is_image_extension(extension) => &name[..name.len() - extension.len() - 1],
        _ => name,
    };
    stem.chars().filter(|character| character.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn names_match(address: &str, name: &str) -> bool {
    let last = picture_address(address);
    let last = percent_decoded(last.rsplit('/').next().unwrap_or_default());
    // `photo.jpg:large`, as X's addresses end.
    let last = last.split(':').next().unwrap_or_default();
    let wanted = plain_stem(name);
    !wanted.is_empty() && plain_stem(last) == wanted
}

#[allow(clippy::disallowed_methods)]
fn starts_as_image(path: &Path) -> bool {
    use std::io::Read as _;
    let mut start = [0u8; 16];
    std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut start)).is_ok() && is_image_start(&start)
}

fn is_image_start(start: &[u8; 16]) -> bool {
    start.starts_with(b"\x89PNG")
        || start.starts_with(b"\xff\xd8\xff")
        || start.starts_with(b"GIF8")
        || start.starts_with(b"BM")
        || &start[8..12] == b"WEBP"
        || [&b"ftypavif"[..], b"ftypheic", b"ftypmif1"].contains(&&start[4..12])
}

// ---- Chrome and what is built from it ----

// The temporary file a Chromium is downloading to while its dialog is up.
#[allow(clippy::disallowed_methods)]
fn downloading(program: &str, folder: Option<&str>) -> Option<PathBuf> {
    const BROWSERS: &[&str] =
        &["chrome.exe", "msedge.exe", "brave.exe", "opera.exe", "vivaldi.exe", "thorium.exe", "arc.exe"];
    if !BROWSERS.contains(&program) {
        return None;
    }
    let folders = [folder.map(PathBuf::from), dirs::download_dir(), Some(std::env::temp_dir())];
    newest_download(folders.into_iter().flatten(), SystemTime::now())
}

#[allow(clippy::disallowed_methods)]
fn newest_download(folders: impl Iterator<Item = PathBuf>, now: SystemTime) -> Option<PathBuf> {
    // Written since the dialog was asked for: an older one is another download.
    const FRESH: Duration = Duration::from_secs(20);
    folders
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            name.ends_with(".tmp") || name.ends_with(".crdownload")
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .filter(|(modified, path)| {
            now.duration_since(*modified).map_or(true, |age| age < FRESH) && starts_as_image(path)
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

// ---- Any other program ----

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsHungAppWindow, IsIconic};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PrintWindow(hwnd: *mut std::ffi::c_void, context: *mut std::ffi::c_void, flags: u32) -> i32;
    }

    /// The window as it draws itself, whatever is over it, made smaller to
    /// fit in `edge`.
    pub fn picture_of(hwnd: isize, edge: u32) -> Option<(u32, u32, Vec<u8>)> {
        const RENDER_FULL_CONTENT: u32 = 2;
        let window = HWND(hwnd as *mut _);
        let mut rect = RECT::default();
        unsafe {
            // Asked to draw, a program that does not answer would hold this.
            if IsHungAppWindow(window).as_bool() || IsIconic(window).as_bool() {
                return None;
            }
            GetWindowRect(window, &mut rect).ok()?;
        }
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        if !(16..=16384).contains(&width) || !(16..=16384).contains(&height) {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let length = width as usize * height as usize * 4;
        let pixels = unsafe {
            let context = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(context), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                _ = DeleteDC(context);
                return None;
            };
            let before = SelectObject(context, bitmap.into());
            let drawn = PrintWindow(window.0, context.0, RENDER_FULL_CONTENT) != 0;
            let pixels = (drawn && !bits.is_null())
                .then(|| std::slice::from_raw_parts(bits.cast::<u8>(), length).to_vec());
            SelectObject(context, before);
            _ = DeleteObject(bitmap.into());
            _ = DeleteDC(context);
            pixels
        }?;
        // All black: the program draws where it cannot be read.
        if pixels.chunks_exact(4).all(|pixel| pixel.iter().take(3).all(|level| *level < 4)) {
            return None;
        }
        let mut image = image::RgbaImage::from_raw(width as u32, height as u32, pixels)?;
        // GDI leaves the fourth byte at nothing: the window would be unseen.
        image.pixels_mut().for_each(|pixel| pixel.0[3] = 255);
        let longest = image.width().max(image.height());
        if longest > edge {
            let scale = edge as f32 / longest as f32;
            let (width, height) = (image.width() as f32 * scale, image.height() as f32 * scale);
            image = image::imageops::thumbnail(&image, (width as u32).max(1), (height as u32).max(1));
        }
        Some((image.width(), image.height(), image.into_raw()))
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn picture_of(_hwnd: isize, _edge: u32) -> Option<(u32, u32, Vec<u8>)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n and the rest of the picture";

    // An entry as Firefox writes it (cache2, version 4).
    fn entry(folder: &Path, file: &str, key: &str, content: &[u8], age: u64) {
        let mut bytes = content.to_vec();
        bytes.extend([0u8; 4]);
        bytes.extend(vec![0u8; 2 * content.len().div_ceil(256 * 1024)]);
        for field in [4u32, 1, 0, 0, 0, 0, key.len() as u32, 0] {
            bytes.extend(field.to_be_bytes());
        }
        bytes.extend(key.as_bytes());
        bytes.push(0);
        bytes.extend((content.len() as u32).to_be_bytes());
        let path = folder.join(file);
        std::fs::write(&path, bytes).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
    }

    #[test]
    fn the_browsers_picture_is_found_by_its_address() {
        let dir = tempfile::tempdir().unwrap();
        let entries = dir.path().join("abc.Default").join("cache2").join("entries");
        std::fs::create_dir_all(&entries).unwrap();
        let big = [PNG, &vec![7u8; 600 * 1024]].concat();
        entry(&entries, "A", "O^partitionKey=%28https%2Csite%29,:https://a.com/x/Minha%20Foto.png?w=20", PNG, 5);
        entry(&entries, "B", "O^partitionKey=%28https%2Csite%29,:https://a.com/x/Minha%20Foto.png", &big, 9);
        entry(&entries, "C", ":https://a.com/outra.png", PNG, 1);
        entry(&entries, "D", ":https://a.com/Minha%20Foto.png", b"<html>not a picture, whatever it is called", 1);
        let found = |name: &str| {
            in_caches(dir.path(), name).map(|(path, source)| {
                (path.file_name().unwrap().to_string_lossy().into_owned(), source)
            })
        };
        // The larger copy of the one address, and no other address has the name.
        assert_eq!(found("Minha Foto.png"), Some(("B".into(), Source::Exact)));
        assert_eq!(found("minha_foto.webp"), Some(("B".into(), Source::Exact)));
        assert_eq!(found("outra.png"), Some(("C".into(), Source::Exact)));
        assert_eq!(found("nenhuma.png"), None);
        // One hash, in the folders of two sizes.
        let hash = "a254f4b5b07e787e4ed3b5d672cf8338.jpg";
        entry(&entries, "F", &format!(":https://i.site.com/236x/a2/{hash}"), PNG, 0);
        entry(&entries, "G", &format!(":https://i.site.com/736x/a2/{hash}"), &big, 3);
        assert_eq!(found(hash), Some(("G".into(), Source::Exact)));
        // The same name from another place: the one seen last, said as likely.
        entry(&entries, "E", ":https://b.com/outra.png", PNG, 0);
        assert_eq!(found("outra.png"), Some(("E".into(), Source::Likely)));
    }

    #[test]
    fn a_download_just_started_is_found_and_an_old_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("3f2a.tmp");
        std::fs::write(&file, PNG).unwrap();
        std::fs::write(dir.path().join("other.tmp"), b"nothing of a picture here").unwrap();
        let folders = || std::iter::once(dir.path().to_path_buf());
        assert_eq!(newest_download(folders(), SystemTime::now()), Some(file));
        assert_eq!(newest_download(folders(), SystemTime::now() + Duration::from_secs(60)), None);
    }

    #[test]
    fn only_pictures_are_looked_for() {
        assert!(is_image("a.PNG", None));
        assert!(is_image("sem extensão", Some(&["*.jpg".to_string()])));
        assert!(!is_image("a.prproj", Some(&["*.prproj".to_string()])));
        assert!(!is_image("a", None));
    }

    // A window of the hidden desktop: nothing comes up on the screen of whoever runs it.
    #[cfg(windows)]
    #[test]
    #[allow(unsafe_code)]
    fn a_programs_window_is_drawn_whole_and_made_smaller() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP, WS_VISIBLE};
        use windows::core::w;
        // On a thread of its own, which is the one moved to the hidden desktop.
        std::thread::spawn(|| unsafe {
            assert!(crate::save_dialog::tests::enter_desktop());
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("BUTTON"), w!("texto"), WS_POPUP | WS_VISIBLE, 0, 0, 400, 200, None, None, None, None,
            )
            .unwrap();
            // Black until the desktop first draws it.
            let drawn = (0..100).find_map(|_| {
                std::thread::sleep(Duration::from_millis(50));
                platform::picture_of(window.0 as isize, 100)
            });
            let (width, height, pixels) = drawn.unwrap();
            assert_eq!((width, height, pixels.len()), (100, 50, 100 * 50 * 4));
            assert!(pixels.chunks_exact(4).all(|pixel| pixel[3] == 255));
            DestroyWindow(window).unwrap();
        })
        .join()
        .unwrap();
    }

    // Against the Firefox of whoever runs it: how many of its newest entries
    // are read, and how long the search takes.
    #[test]
    #[ignore]
    fn print_this_machines_cache() {
        let profiles = firefox_cache("zen.exe").unwrap();
        let started = Instant::now();
        println!("{:?} in {:?}", in_caches(&profiles, "no picture has this name").is_some(), started.elapsed());
        let (mut read, mut pictures, mut decoded) = (0, 0, 0);
        for profile in std::fs::read_dir(&profiles).unwrap().flatten() {
            let Ok(entries) = std::fs::read_dir(profile.path().join("cache2").join("entries")) else { continue };
            for entry in entries.flatten().take(400) {
                read += usize::from(cache_entry(&entry.path()).is_some());
                if starts_as_image(&entry.path()) {
                    pictures += 1;
                    let path = entry.path().to_string_lossy().into_owned();
                    decoded += usize::from(crate::explorer::picture::decode_fitted(&path, 64).is_ok());
                }
            }
        }
        println!("entries read {read}/400, pictures {pictures}, decoded {decoded}");
    }
}
