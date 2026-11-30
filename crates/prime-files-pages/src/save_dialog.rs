//! Reading and answering the Windows "Save as" dialog of another program.
//!
//! It is not the Open dialog with another caption: the name box and the list
//! of types are drawn by DirectUI, without the control ids `file_dialog`
//! looks for, so they are found by where they sit in the window tree.
//! Everything goes through window messages with a time limit: the program
//! that owns the dialog may be busy, and Prime Files must not wait on it.

/// What the dialog shows, to start Prime Files' own screen from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SaveState {
    /// The name the program suggested.
    pub name: String,
    /// The folder it opened in, when it is one on the disk.
    pub folder: Option<String>,
    /// The labels of its file types, and the one chosen.
    pub types: Vec<String>,
    /// See `types`.
    pub chosen: usize,
}

/// How an attempt to save through the dialog ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// The dialog closed, with the name sent.
    Saved,
    /// It is still open and needs the user: it refused the name or asks
    /// something Prime Files did not ask first.
    NeedsUser,
}

pub use platform::{bring_prompt_back, choose_type, dismiss, folder_of, is_browse_dialog, browse_to, is_folder_dialog, is_open_dialog, is_save_dialog, owner, read, save, screen_of};

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CB_ERR, CB_GETCOUNT, CB_GETCURSEL, CB_GETLBTEXT, CB_GETLBTEXTLEN, CB_SETCURSEL, CBN_EDITCHANGE, CBN_SELENDOK,
        EnumChildWindows, GW_OWNER, GetClassNameW, GetDlgCtrlID, GetDlgItem, GetLastActivePopup, GetParent,
        GetWindow, GetWindowRect, IDCANCEL, IDOK, IDYES, IsWindow, IsWindowVisible, PostMessageW,
        SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SendMessageTimeoutW, SetForegroundWindow,
        SetWindowPos, WM_COMMAND, WM_GETTEXT, WM_SETTEXT, WM_USER,
    };

    use super::{Outcome, SaveState};

    const NAME_EDIT: i32 = 1001;
    /// Task dialogs (the "replace it?" question is one) press the button
    /// with the given id on this message, whatever the language.
    const TDM_CLICK_BUTTON: u32 = WM_USER + 102;

    fn window(hwnd: isize) -> HWND {
        HWND(hwnd as *mut _)
    }

    pub(super) fn class_of(hwnd: HWND) -> String {
        let mut class = [0u16; 64];
        let length = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
        String::from_utf16_lossy(&class[..length])
    }

    fn parent_class(hwnd: HWND) -> String {
        unsafe { GetParent(hwnd) }.map(class_of).unwrap_or_default()
    }

    pub(super) fn descendants(parent: HWND) -> Vec<HWND> {
        unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
            unsafe { &mut *(lparam.0 as *mut Vec<HWND>) }.push(hwnd);
            true.into()
        }
        let mut found: Vec<HWND> = Vec::new();
        unsafe {
            // Its result is undocumented; what was visited is the answer.
            _ = EnumChildWindows(Some(parent), Some(visit), LPARAM(&mut found as *mut Vec<HWND> as isize));
        }
        found
    }

    fn ask(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> Option<isize> {
        ask_within(500, hwnd, message, wparam, lparam)
    }

    fn ask_within(wait: u32, hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> Option<isize> {
        let mut result = 0usize;
        let answered = unsafe {
            SendMessageTimeoutW(
                hwnd,
                message,
                WPARAM(wparam),
                LPARAM(lparam),
                SMTO_ABORTIFHUNG,
                wait,
                Some(&mut result),
            )
        };
        (answered.0 != 0).then_some(result as isize)
    }

    fn text_of(hwnd: HWND) -> Option<String> {
        let mut text = vec![0u16; 4096];
        let length = ask(hwnd, WM_GETTEXT, text.len(), text.as_mut_ptr() as isize)?;
        let length = usize::try_from(length).ok()?.min(text.len());
        Some(String::from_utf16_lossy(&text[..length]))
    }

    fn post(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> bool {
        unsafe { PostMessageW(Some(hwnd), message, WPARAM(wparam), LPARAM(lparam)) }.is_ok()
    }

    fn is_open(hwnd: isize) -> bool {
        unsafe { IsWindow(Some(window(hwnd))) }.as_bool()
    }

    fn name_edit(windows: &[HWND]) -> Option<HWND> {
        windows.iter().copied().find(|hwnd| {
            (unsafe { GetDlgCtrlID(*hwnd) }) == NAME_EDIT
                && class_of(*hwnd) == "Edit"
                && unsafe { GetParent(*hwnd) }
                    .is_ok_and(|combo| class_of(combo) == "ComboBox" && parent_class(combo) == "FloatNotifySink")
        })
    }

    /// Whether the window is the "Save as" dialog of Windows 10 and 11. Its
    /// controls come a moment after the window: asked too soon, it says no.
    pub fn is_save_dialog(hwnd: isize) -> bool {
        let dialog = window(hwnd);
        if class_of(dialog) != "#32770" || unsafe { GetDlgItem(Some(dialog), IDOK.0) }.is_err() {
            return false;
        }
        name_edit(&descendants(dialog)).is_some()
    }

    /// The name box's list in an "Open", and the box itself in a folder
    /// picker and in some old dialogs.
    const OPEN_COMBO: i32 = 1148;
    const FOLDER_EDIT: i32 = 1152;
    const FOLDER_TREE: &str = "SHBrowseForFolder ShellNameSpace Control";

    /// The same tree without the new style's frame around it.
    const OLD_FOLDER_TREE: i32 = 14145;

    fn shows(dialog: HWND, id: i32) -> bool {
        unsafe { GetDlgItem(Some(dialog), id) }.is_ok_and(|control| unsafe { IsWindowVisible(control) }.as_bool())
    }

    fn is_modern(windows: &[HWND]) -> bool {
        windows.iter().any(|bar| class_of(*bar) == "ToolbarWindow32" && parent_class(*bar) == "Breadcrumb Parent")
    }

    // What an old dialog's main button says, in the languages of Windows most
    // used: nothing else tells its "Open" from its "Save as".
    fn says_open(label: &str) -> bool {
        const WORDS: &[&str] = &[
            "open", "import", "load", "select", "choose", "insert", "add", "attach", "abrir", "importar",
            "carregar", "selecionar", "seleccionar", "escolher", "elegir", "inserir", "insertar", "adicionar",
            "agregar", "anexar", "ouvrir", "importer", "choisir", "öffnen", "importieren", "auswählen", "apri",
            "importa", "scegli", "открыть", "импорт", "выбрать", "開く", "インポート", "打开", "开启", "导入",
            "選擇", "开", "열기", "otwórz", "openen", "öppna", "megnyitás", "فتح", "aç",
        ];
        let label = label.replace('&', "").to_lowercase();
        let first = label.split(|character: char| !character.is_alphanumeric()).find(|word| !word.is_empty());
        first.is_some_and(|word| WORDS.contains(&word))
    }

    /// Whether the window is an "Open" dialog, of any program: today's, or
    /// the old one (no address bar) when its button says so. Asked too soon,
    /// it says no. A folder picker is not one: it answers with a folder.
    pub fn is_open_dialog(hwnd: isize) -> bool {
        let dialog = window(hwnd);
        let Ok(button) = (unsafe { GetDlgItem(Some(dialog), IDOK.0) }) else {
            return false;
        };
        if class_of(dialog) != "#32770" {
            return false;
        }
        let windows = descendants(dialog);
        if is_modern(&windows) {
            return shows(dialog, OPEN_COMBO) && name_edit(&windows).is_none();
        }
        (shows(dialog, OPEN_COMBO) || shows(dialog, FOLDER_EDIT))
            && windows.iter().any(|view| class_of(*view) == "SHELLDLL_DefView")
            && text_of(button).is_some_and(|label| says_open(&label))
    }

    /// Whether the window asks for a folder: today's picker, or the old tree.
    pub fn is_folder_dialog(hwnd: isize) -> bool {
        if is_browse_dialog(hwnd) {
            return true;
        }
        let dialog = window(hwnd);
        class_of(dialog) == "#32770"
            && shows(dialog, FOLDER_EDIT)
            && !shows(dialog, OPEN_COMBO)
            && is_modern(&descendants(dialog))
    }

    /// Whether the window is the old tree of folders (`SHBrowseForFolder`).
    pub fn is_browse_dialog(hwnd: isize) -> bool {
        let dialog = window(hwnd);
        class_of(dialog) == "#32770"
            && unsafe { GetDlgItem(Some(dialog), IDOK.0) }.is_ok()
            && descendants(dialog).iter().any(|tree| {
                let class = class_of(*tree);
                class == FOLDER_TREE
                    || (class == "SysTreeView32" && unsafe { GetDlgCtrlID(*tree) } == OLD_FOLDER_TREE)
            })
    }

    /// Selects `folder` in the old tree and presses OK. The tree takes the
    /// path as a pointer, which has to be to memory of its own program.
    pub fn browse_to(hwnd: isize, folder: &str) -> bool {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
        };
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_VM_OPERATION, PROCESS_VM_WRITE};
        use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
        const BFFM_SETSELECTIONW: u32 = WM_USER + 103;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn WriteProcessMemory(
                process: *mut std::ffi::c_void,
                address: *mut std::ffi::c_void,
                buffer: *const std::ffi::c_void,
                size: usize,
                written: *mut usize,
            ) -> i32;
        }

        let wide: Vec<u16> = folder.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = std::mem::size_of_val(wide.as_slice());
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(window(hwnd), Some(&mut pid)) };
        let Ok(process) = (unsafe { OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_WRITE, false, pid) }) else {
            return false;
        };
        let selected = unsafe {
            let memory = VirtualAllocEx(process, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            let mut written = 0;
            let selected = !memory.is_null()
                && WriteProcessMemory(process.0, memory, wide.as_ptr().cast(), bytes, &mut written) != 0
                // Reads every folder on the way down before it answers.
                && ask_within(6000, window(hwnd), BFFM_SETSELECTIONW, 1, memory as isize).is_some();
            // Not freed when the dialog did not answer: it may still read it.
            if selected && let Err(error) = VirtualFreeEx(process, memory, 0, MEM_RELEASE) {
                tracing::debug!("the folder tree's memory was not freed: {error}");
            }
            selected
        };
        if let Err(error) = unsafe { CloseHandle(process) } {
            tracing::debug!("CloseHandle: {error}");
        }
        if !selected {
            return false;
        }
        // The tree opens down to the folder after it answers.
        std::thread::sleep(Duration::from_millis(400));
        press(hwnd, IDOK.0)
    }

    fn labels(combo: HWND) -> Vec<String> {
        let count = ask(combo, CB_GETCOUNT, 0, 0).unwrap_or(0).clamp(0, 256);
        let mut labels = Vec::new();
        for index in 0..count as usize {
            let Some(length) = ask(combo, CB_GETLBTEXTLEN, index, 0).filter(|length| (0..4096).contains(length))
            else {
                return Vec::new();
            };
            let mut text = vec![0u16; length as usize + 1];
            if ask(combo, CB_GETLBTEXT, index, text.as_mut_ptr() as isize).is_none() {
                return Vec::new();
            }
            labels.push(String::from_utf16_lossy(&text[..length as usize]));
        }
        labels
    }

    // The program may add lists of its own (Notepad's encoding) that look the
    // same from outside. The one of file types is told by its patterns; with
    // none there is no list to offer, rather than the wrong one.
    fn type_combo(windows: &[HWND]) -> Option<(HWND, Vec<String>)> {
        windows
            .iter()
            .copied()
            .filter(|hwnd| class_of(*hwnd) == "ComboBox" && parent_class(*hwnd) == "FloatNotifySink")
            .filter(|combo| {
                !windows.iter().any(|edit| {
                    class_of(*edit) == "Edit" && unsafe { GetParent(*edit) }.is_ok_and(|parent| parent == *combo)
                })
            })
            .map(|combo| (combo, labels(combo)))
            .find(|(_, labels)| labels.iter().any(|label| label.contains("(*")))
    }

    // The address bar says "Endereço: C:\…", the word in Windows' language,
    // and some known folders by name instead of by path.
    fn folder(windows: &[HWND]) -> Option<String> {
        let bar = windows
            .iter()
            .copied()
            .find(|hwnd| class_of(*hwnd) == "ToolbarWindow32" && parent_class(*hwnd) == "Breadcrumb Parent")?;
        let text = text_of(bar)?;
        let shown = text.split_once(": ").map_or(text.as_str(), |(_, shown)| shown).trim();
        if std::path::Path::new(shown).is_absolute() {
            return Some(shown.to_string());
        }
        known_folder(shown)
    }

    /// The folder an "Open" or a "Save as" is on. Waits on the other program.
    pub fn folder_of(hwnd: isize) -> Option<String> {
        folder(&descendants(window(hwnd)))
    }

    fn known_folder(name: &str) -> Option<String> {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
        use windows::Win32::UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
            FOLDERID_Videos, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN, SIGDN_FILESYSPATH,
            SIGDN_NORMALDISPLAY,
        };
        unsafe {
            let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let found = [
                FOLDERID_Desktop,
                FOLDERID_Downloads,
                FOLDERID_Documents,
                FOLDERID_Pictures,
                FOLDERID_Videos,
                FOLDERID_Music,
            ]
            .iter()
            .find_map(|id| {
                let item: IShellItem = SHGetKnownFolderItem(id, KF_FLAG_DEFAULT, None).ok()?;
                let text = |kind: SIGDN| {
                    let raw = item.GetDisplayName(kind).ok()?;
                    let text = raw.to_string().ok();
                    CoTaskMemFree(Some(raw.0 as *const _));
                    text
                };
                (text(SIGDN_NORMALDISPLAY)? == name).then(|| text(SIGDN_FILESYSPATH)).flatten()
            });
            if initialized {
                CoUninitialize();
            }
            found
        }
    }

    /// What the dialog shows. Waits on the other program: call it off the UI
    /// thread. `None` while the dialog has no name box.
    pub fn read(hwnd: isize) -> Option<SaveState> {
        let windows = descendants(window(hwnd));
        let name = text_of(name_edit(&windows)?)?;
        let folder = folder(&windows);
        let (types, chosen) = match type_combo(&windows) {
            Some((combo, types)) => {
                let chosen = ask(combo, CB_GETCURSEL, 0, 0)
                    .and_then(|chosen| usize::try_from(chosen).ok())
                    .filter(|chosen| *chosen < types.len())
                    .unwrap_or(0);
                (types, chosen)
            }
            None => (Vec::new(), 0),
        };
        Some(SaveState { name, folder, types, chosen })
    }

    /// Chooses a file type in the dialog itself: the program saves in the
    /// format chosen there, whatever the name says. Waits on it. Returns
    /// whether it took the choice.
    pub fn choose_type(hwnd: isize, index: usize) -> bool {
        let windows = descendants(window(hwnd));
        let Some((combo, _)) = type_combo(&windows) else {
            return false;
        };
        // Windows answers -1 to an entry it does not have.
        if ask(combo, CB_SETCURSEL, index, 0).is_none_or(|chosen| chosen == CB_ERR as isize) {
            return false;
        }
        // Setting the choice does not tell the dialog. Of what the list says
        // when a person chooses in it, SELENDOK is the one it listens to:
        // with SELCHANGE the list showed PNG and the program saved a GIF.
        notify(combo, CBN_SELENDOK)
    }

    // What a combo box tells the dialog that it did.
    fn notify(combo: HWND, code: u32) -> bool {
        let Ok(parent) = (unsafe { GetParent(combo) }) else {
            return false;
        };
        let id = unsafe { GetDlgCtrlID(combo) } as usize & 0xFFFF;
        ask(parent, WM_COMMAND, id | ((code as usize) << 16), combo.0 as isize).is_some()
    }

    fn press(hwnd: isize, button: i32) -> bool {
        let dialog = window(hwnd);
        let control = unsafe { GetDlgItem(Some(dialog), button) }.map_or(0, |control| control.0 as isize);
        // Posted: Save answers only after the dialog's own questions do.
        post(dialog, WM_COMMAND, button as usize & 0xFFFF, control)
    }

    /// Cancels the dialog, as its own Cancel does.
    pub fn dismiss(hwnd: isize) {
        if !press(hwnd, IDCANCEL.0) {
            tracing::warn!("the save dialog did not take Cancel");
        }
    }

    // A question or an error over the dialog.
    pub(super) fn prompt(hwnd: isize) -> Option<HWND> {
        let popup = unsafe { GetLastActivePopup(window(hwnd)) };
        (!popup.is_invalid() && popup != window(hwnd) && unsafe { IsWindowVisible(popup) }.as_bool()).then_some(popup)
    }

    /// Writes `name` (a whole path) in the dialog and presses Save. With
    /// `replace` the user already said the file there may be replaced, and
    /// the dialog's own question is answered yes. Blocks until the dialog
    /// closes or needs the user.
    pub fn save(hwnd: isize, name: &str, replace: bool) -> Outcome {
        let Some(edit) = name_edit(&descendants(window(hwnd))) else {
            return if is_open(hwnd) { Outcome::NeedsUser } else { Outcome::Saved };
        };
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // The box read back, so Save is never pressed on the suggested name.
        // Once its type was changed the dialog saves with a name it keeps,
        // whatever the box shows, until the box says it was edited.
        if ask(edit, WM_SETTEXT, 0, wide.as_ptr() as isize).is_none()
            || !unsafe { GetParent(edit) }.is_ok_and(|combo| notify(combo, CBN_EDITCHANGE))
            || text_of(edit).as_deref() != Some(name)
        {
            return Outcome::NeedsUser;
        }
        if !press(hwnd, IDOK.0) {
            return Outcome::NeedsUser;
        }
        let mut may_answer = replace;
        let mut until = Instant::now() + Duration::from_millis(3000);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(30));
            if !is_open(hwnd) {
                return Outcome::Saved;
            }
            if let Some(question) = prompt(hwnd) {
                if !may_answer {
                    return Outcome::NeedsUser;
                }
                // Once: anything asked after this was not answered by the user.
                may_answer = false;
                // A question just put up may not listen yet.
                std::thread::sleep(Duration::from_millis(120));
                if ask(question, TDM_CLICK_BUTTON, IDYES.0 as usize, 0).is_none() {
                    return Outcome::NeedsUser;
                }
                let closing = Instant::now() + Duration::from_millis(800);
                while prompt(hwnd) == Some(question) && Instant::now() < closing {
                    std::thread::sleep(Duration::from_millis(30));
                }
                until = Instant::now() + Duration::from_millis(3000);
            }
        }
        if is_open(hwnd) { Outcome::NeedsUser } else { Outcome::Saved }
    }

    /// Brings a question over the dialog next to it: it came up centred on
    /// the dialog while that was off the screen.
    pub fn bring_prompt_back(hwnd: isize) {
        let Some(question) = prompt(hwnd) else {
            return;
        };
        let mut rect = windows::Win32::Foundation::RECT::default();
        if unsafe { GetWindowRect(window(hwnd), &mut rect) }.is_err() {
            return;
        }
        unsafe {
            if let Err(error) = SetWindowPos(
                question,
                None,
                rect.left + 60,
                rect.top + 60,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            ) {
                tracing::warn!("the save dialog's question stayed off the screen: {error}");
            }
            // Refused when Prime Files is not in front; the question is on
            // screen either way.
            SetForegroundWindow(question).ok().ok();
        }
    }

    /// The usable part of the screen the dialog's program is on, as x, y,
    /// width and height in logical pixels.
    pub fn screen_of(hwnd: isize) -> Option<(f32, f32, f32, f32)> {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        // Not the dialog's own: by now it is off every screen.
        let monitor = unsafe { MonitorFromWindow(window(owner(hwnd)?), MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dpi, mut dpi_y) = (96u32, 96u32);
        unsafe {
            GetMonitorInfoW(monitor, &mut info).ok().ok()?;
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y).ok()?;
        }
        let scale = dpi as f32 / 96.0;
        let work = info.rcWork;
        Some((
            work.left as f32 / scale,
            work.top as f32 / scale,
            (work.right - work.left) as f32 / scale,
            (work.bottom - work.top) as f32 / scale,
        ))
    }

    /// The window the dialog belongs to.
    pub fn owner(hwnd: isize) -> Option<isize> {
        unsafe { GetWindow(window(hwnd), GW_OWNER) }.ok().map(|owner| owner.0 as isize)
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{Outcome, SaveState};

    pub fn is_save_dialog(_hwnd: isize) -> bool {
        false
    }
    pub fn is_open_dialog(_hwnd: isize) -> bool {
        false
    }
    pub fn is_folder_dialog(_hwnd: isize) -> bool {
        false
    }
    pub fn is_browse_dialog(_hwnd: isize) -> bool {
        false
    }
    pub fn browse_to(_hwnd: isize, _folder: &str) -> bool {
        false
    }
    pub fn folder_of(_hwnd: isize) -> Option<String> {
        None
    }
    pub fn read(_hwnd: isize) -> Option<SaveState> {
        None
    }
    pub fn choose_type(_hwnd: isize, _index: usize) -> bool {
        false
    }
    pub fn dismiss(_hwnd: isize) {}
    pub fn save(_hwnd: isize, _name: &str, _replace: bool) -> Outcome {
        Outcome::NeedsUser
    }
    pub fn bring_prompt_back(_hwnd: isize) {}
    pub fn owner(_hwnd: isize) -> Option<isize> {
        None
    }
    pub fn screen_of(_hwnd: isize) -> Option<(f32, f32, f32, f32)> {
        None
    }
}

#[cfg(all(test, windows))]
#[allow(unsafe_code)]
pub(crate) mod tests {
    //! Against the real Windows dialog, on a desktop of its own that is never
    //! shown: nothing comes up on the screen of whoever runs the tests.

    use std::ffi::c_void;
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Duration;

    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileSaveDialog, IFileSaveDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::Win32::UI::WindowsAndMessaging::EnumThreadWindows;
    use windows::core::{HSTRING, w};

    use super::{Outcome, choose_type, dismiss, is_save_dialog, read, save};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateDesktopW(
            name: *const u16,
            device: *const u16,
            mode: *const c_void,
            flags: u32,
            access: u32,
            security: *const c_void,
        ) -> *mut c_void;
        fn SetThreadDesktop(desktop: *mut c_void) -> i32;
    }

    // Two dialogs on the same desktop take the foreground from each other, and
    // one was left waiting for good.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(crate) fn enter_desktop() -> bool {
        // One for the whole run: tests opening it at once were refused.
        static DESKTOP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let desktop = *DESKTOP.get_or_init(|| unsafe {
            CreateDesktopW(
                w!("prime-files-tests").as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0x1000_0000,
                std::ptr::null(),
            ) as usize
        });
        desktop != 0 && unsafe { SetThreadDesktop(desktop as *mut c_void) } != 0
    }

    // Opens the dialog on a thread of its own, and runs `act` on it from
    // another. Returns the path chosen and the type, or `None` cancelled.
    fn with_dialog(folder: &Path, act: impl FnOnce(isize) + Send + 'static) -> Option<(String, u32)> {
        let folder = folder.to_path_buf();
        let (thread_sender, thread_receiver) = mpsc::channel();
        let dialog = std::thread::spawn(move || unsafe {
            assert!(enter_desktop());
            thread_sender.send(windows::Win32::System::Threading::GetCurrentThreadId()).unwrap();
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap();
            let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).unwrap();
            let types = [
                COMDLG_FILTERSPEC { pszName: w!("GIF Image (*.gif)"), pszSpec: w!("*.gif") },
                COMDLG_FILTERSPEC { pszName: w!("PNG Image (*.png)"), pszSpec: w!("*.png") },
            ];
            dialog.SetFileTypes(&types).unwrap();
            dialog.SetDefaultExtension(w!("gif")).unwrap();
            dialog.SetFileName(w!("suggested.gif")).unwrap();
            let item: IShellItem =
                SHCreateItemFromParsingName(&HSTRING::from(folder.as_os_str()), None).unwrap();
            dialog.SetFolder(&item).unwrap();
            dialog.Show(None).ok()?;
            let raw = dialog.GetResult().unwrap().GetDisplayName(SIGDN_FILESYSPATH).unwrap();
            let path = raw.to_string().unwrap();
            CoTaskMemFree(Some(raw.0 as *const _));
            Some((path, dialog.GetFileTypeIndex().unwrap()))
        });
        let thread = thread_receiver.recv().unwrap();
        let acting = std::thread::spawn(move || {
            assert!(enter_desktop());
            unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
                unsafe { &mut *(lparam.0 as *mut Vec<isize>) }.push(hwnd.0 as isize);
                true.into()
            }
            for _ in 0..600 {
                std::thread::sleep(Duration::from_millis(50));
                let mut windows: Vec<isize> = Vec::new();
                unsafe {
                    _ = EnumThreadWindows(thread, Some(visit), LPARAM(&mut windows as *mut Vec<isize> as isize));
                }
                if let Some(found) = windows.into_iter().find(|hwnd| {
                    is_save_dialog(*hwnd)
                        && read(*hwnd).is_some_and(|state| state.folder.is_some() && !state.types.is_empty())
                }) {
                    act(found);
                    return;
                }
            }
            panic!("the dialog never came up");
        });
        acting.join().unwrap();
        dialog.join().unwrap()
    }

    fn open_dialog(folder: &Path, send: Vec<String>) -> Vec<String> {
        use windows::Win32::UI::Shell::{FOS_ALLOWMULTISELECT, FileOpenDialog, IFileOpenDialog};
        let folder = folder.to_path_buf();
        let (thread_sender, thread_receiver) = mpsc::channel();
        let shown = folder.clone();
        let dialog = std::thread::spawn(move || unsafe {
            assert!(enter_desktop());
            thread_sender.send(windows::Win32::System::Threading::GetCurrentThreadId()).unwrap();
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap();
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).unwrap();
            dialog.SetOptions(dialog.GetOptions().unwrap() | FOS_ALLOWMULTISELECT).unwrap();
            let item: IShellItem =
                SHCreateItemFromParsingName(&HSTRING::from(folder.as_os_str()), None).unwrap();
            dialog.SetFolder(&item).unwrap();
            dialog.Show(None).unwrap();
            let items = dialog.GetResults().unwrap();
            (0..items.GetCount().unwrap())
                .map(|index| {
                    let raw = items.GetItemAt(index).unwrap().GetDisplayName(SIGDN_FILESYSPATH).unwrap();
                    let path = raw.to_string().unwrap();
                    CoTaskMemFree(Some(raw.0 as *const _));
                    path
                })
                .collect::<Vec<_>>()
        });
        let thread = thread_receiver.recv().unwrap();
        std::thread::spawn(move || {
            assert!(enter_desktop());
            unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
                unsafe { &mut *(lparam.0 as *mut Vec<isize>) }.push(hwnd.0 as isize);
                true.into()
            }
            for _ in 0..600 {
                std::thread::sleep(Duration::from_millis(50));
                let mut windows: Vec<isize> = Vec::new();
                unsafe {
                    _ = EnumThreadWindows(thread, Some(visit), LPARAM(&mut windows as *mut Vec<isize> as isize));
                }
                if let Some((found, folder)) =
                    windows.into_iter().find_map(|hwnd| super::folder_of(hwnd).map(|folder| (hwnd, folder)))
                {
                    assert_eq!(std::fs::canonicalize(folder).unwrap(), std::fs::canonicalize(&shown).unwrap());
                    assert!(!is_save_dialog(found));
                    assert!(super::is_open_dialog(found));
                    assert!(!super::is_folder_dialog(found));
                    // Its listing: until it is up, Open is ignored.
                    std::thread::sleep(Duration::from_millis(800));
                    assert!(crate::file_dialog::fill_for_tests(found, &send));
                    return;
                }
            }
            panic!("the dialog never came up");
        })
        .join()
        .unwrap();
        dialog.join().unwrap()
    }

    // Runs `show` (a dialog, until it closes) on a thread of the hidden
    // desktop, and sends `folder` to the dialog `ready` recognizes.
    fn answer_dialog(
        folder: &str,
        ready: fn(isize) -> bool,
        show: impl FnOnce() -> Option<String> + Send + 'static,
    ) -> Option<String> {
        let (thread_sender, thread_receiver) = mpsc::channel();
        let dialog = std::thread::spawn(move || {
            assert!(enter_desktop());
            thread_sender.send(unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }).unwrap();
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
            show()
        });
        let thread = thread_receiver.recv().unwrap();
        let folder = folder.to_string();
        std::thread::spawn(move || {
            assert!(enter_desktop());
            unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
                unsafe { &mut *(lparam.0 as *mut Vec<isize>) }.push(hwnd.0 as isize);
                true.into()
            }
            let windows_of = |thread: u32| {
                let mut windows: Vec<isize> = Vec::new();
                unsafe {
                    _ = EnumThreadWindows(thread, Some(visit), LPARAM(&mut windows as *mut Vec<isize> as isize));
                }
                windows
            };
            for _ in 0..200 {
                std::thread::sleep(Duration::from_millis(50));
                if let Some(found) = windows_of(thread).into_iter().find(|hwnd| ready(*hwnd)) {
                    std::thread::sleep(Duration::from_millis(1000));
                    let still = ready(found);
                    let filled = crate::file_dialog::fill_for_tests(found, &[folder]);
                    // Closed whatever happened, or the test would never end.
                    std::thread::sleep(Duration::from_millis(2500));
                    for window in windows_of(thread) {
                        dismiss(window);
                    }
                    assert!(still && filled, "recognized: {still}, filled: {filled}");
                    return;
                }
            }
            let seen: Vec<String> = windows_of(thread)
                .into_iter()
                .map(|hwnd| {
                    let hwnd = HWND(hwnd as *mut _);
                    let inside: Vec<String> = super::platform::descendants(hwnd)
                        .into_iter()
                        .map(|child| {
                            let id = unsafe { windows::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(child) };
                            format!("{}#{id}", super::platform::class_of(child))
                        })
                        .collect();
                    format!("{}: {}", super::platform::class_of(hwnd), inside.join(" "))
                })
                .collect();
            for window in windows_of(thread) {
                dismiss(window);
            }
            panic!("the dialog was not recognized: {seen:#?}");
        })
        .join()
        .unwrap();
        dialog.join().unwrap()
    }

    #[test]
    fn the_windows_folder_picker_takes_the_folder() {
        use windows::Win32::UI::Shell::{FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog};
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let wanted = dir.path().join("uma pasta");
        std::fs::create_dir(&wanted).unwrap();
        let wanted = wanted.to_string_lossy().into_owned();
        let folder_only = |hwnd| {
            super::is_folder_dialog(hwnd) && !super::is_open_dialog(hwnd) && !is_save_dialog(hwnd)
        };
        let chosen = answer_dialog(&wanted, folder_only, {
            let start = dir.path().to_path_buf();
            move || unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).unwrap();
            dialog.SetOptions(dialog.GetOptions().unwrap() | FOS_PICKFOLDERS).unwrap();
            // Or it starts where the last one was, a folder another test
            // has removed, and puts up an error nobody sees.
            let item: IShellItem =
                SHCreateItemFromParsingName(&HSTRING::from(start.as_os_str()), None).unwrap();
            dialog.SetFolder(&item).unwrap();
            dialog.Show(None).ok()?;
            let raw = dialog.GetResult().unwrap().GetDisplayName(SIGDN_FILESYSPATH).unwrap();
            Some(raw.to_string().unwrap())
            }
        });
        assert_eq!(chosen, Some(wanted));
    }

    #[test]
    fn the_old_folder_tree_takes_the_folder() {
        use windows::Win32::UI::Shell::{
            BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW,
        };
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let wanted = dir.path().join("a").join("uma pasta");
        std::fs::create_dir_all(&wanted).unwrap();
        for flags in [BIF_RETURNONLYFSDIRS, BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE] {
            let path = wanted.to_string_lossy().into_owned();
            let chosen = answer_dialog(&path, super::is_folder_dialog, move || unsafe {
                let mut name = [0u16; 260];
                let info = BROWSEINFOW {
                    pszDisplayName: windows::core::PWSTR(name.as_mut_ptr()),
                    ulFlags: flags,
                    ..Default::default()
                };
                let item = SHBrowseForFolderW(&info);
                if item.is_null() {
                    return None;
                }
                let mut path = [0u16; 260];
                assert!(SHGetPathFromIDListW(item, &mut path).as_bool());
                let length = path.iter().position(|unit| *unit == 0).unwrap_or(path.len());
                Some(String::from_utf16_lossy(&path[..length]))
            });
            // `%TEMP%` may be in its short (8.3) form on one side.
            assert_eq!(chosen.map(std::fs::canonicalize).unwrap().unwrap(), std::fs::canonicalize(&wanted).unwrap());
        }
    }

    // `GetOpenFileName` with a hook: the dialog from before Vista.
    #[test]
    fn the_old_open_dialog_takes_the_file_and_the_old_save_is_left_alone() {
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, GetSaveFileNameW, OFN_ENABLEHOOK, OFN_EXPLORER, OPENFILENAMEW,
        };
        use windows::Win32::Foundation::WPARAM;
        unsafe extern "system" fn hook(_: HWND, _: u32, _: WPARAM, _: LPARAM) -> usize {
            0
        }
        fn run(save: bool) -> Option<String> {
            unsafe {
                let mut name = vec![0u16; 1024];
                let mut info = OPENFILENAMEW {
                    lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
                    lpstrFile: windows::core::PWSTR(name.as_mut_ptr()),
                    nMaxFile: name.len() as u32,
                    Flags: OFN_EXPLORER | OFN_ENABLEHOOK,
                    lpfnHook: Some(hook),
                    ..Default::default()
                };
                let chosen =
                    if save { GetSaveFileNameW(&mut info) } else { GetOpenFileNameW(&mut info) }.as_bool();
                let length = name.iter().position(|unit| *unit == 0).unwrap_or(0);
                chosen.then(|| String::from_utf16_lossy(&name[..length]))
            }
        }
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let path = file.to_string_lossy().into_owned();
        assert_eq!(answer_dialog(&path, super::is_open_dialog, || run(false)), Some(path));
        // Recognized as none of the others, and closed by a name of its own.
        let saved = dir.path().join("b.txt").to_string_lossy().into_owned();
        let old_save = |hwnd| {
            (unsafe { windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(HWND(hwnd as *mut _)), 1148) }).is_ok()
                && super::platform::descendants(HWND(hwnd as *mut _)).iter().any(|view| super::platform::class_of(*view) == "SHELLDLL_DefView")
                && !super::is_open_dialog(hwnd)
                && !super::is_folder_dialog(hwnd)
        };
        assert_eq!(answer_dialog(&saved, old_save, || run(true)), Some(saved));
    }

    #[test]
    fn the_windows_open_dialog_takes_the_files() {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let path = other.path().join(name);
            std::fs::write(&path, b"x").unwrap();
            path.to_string_lossy().into_owned()
        };
        let (first, second) = (file("a b.png"), file("c.png"));
        assert_eq!(open_dialog(dir.path(), vec![first.clone()]), vec![first.clone()]);
        let mut several = open_dialog(dir.path(), vec![first.clone(), second.clone()]);
        several.sort();
        assert_eq!(several, vec![first, second]);
    }

    #[test]
    fn the_windows_save_dialog_is_read_and_answered() {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_path_buf();

        let new = folder.join("novo nome.gif").to_string_lossy().into_owned();
        let expected = new.clone();
        let shown_folder = folder.clone();
        let chosen = with_dialog(&folder, move |hwnd| {
            assert!(!super::is_open_dialog(hwnd));
            let state = read(hwnd).unwrap();
            assert!(state.name.starts_with("suggested"), "{state:?}");
            assert_eq!(state.types.len(), 2);
            assert_eq!(state.chosen, 0);
            let shown = std::fs::canonicalize(state.folder.unwrap()).unwrap();
            assert_eq!(shown, std::fs::canonicalize(shown_folder).unwrap());
            assert_eq!(save(hwnd, &new, false), Outcome::Saved);
        });
        assert_eq!(chosen, Some((expected, 1)));

        let chosen = with_dialog(&folder, |hwnd| {
            assert!(choose_type(hwnd, 1));
            assert_eq!(read(hwnd).unwrap().chosen, 1);
            dismiss(hwnd);
        });
        assert_eq!(chosen, None);

        let type_folder = folder.clone();
        let chosen = with_dialog(&folder, move |hwnd| {
            assert!(choose_type(hwnd, 1));
            let name = type_folder.join("outro.png").to_string_lossy().into_owned();
            assert_eq!(save(hwnd, &name, false), Outcome::Saved);
        });
        assert_eq!(chosen, Some((folder.join("outro.png").to_string_lossy().into_owned(), 2)));

        // A file that is there: replaced when the user said so here first,
        // asked by Windows otherwise.
        let old = folder.join("old.gif");
        std::fs::write(&old, b"x").unwrap();
        let path = old.to_string_lossy().into_owned();
        let sent = path.clone();
        let chosen = with_dialog(&folder, move |hwnd| assert_eq!(save(hwnd, &sent, true), Outcome::Saved));
        assert_eq!(chosen.map(|(path, _)| path), Some(path.clone()));
        let chosen = with_dialog(&folder, move |hwnd| {
            assert_eq!(save(hwnd, &path, false), Outcome::NeedsUser);
            let question = super::platform::prompt(hwnd).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            // Its No (IDNO).
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(question),
                    0x400 + 102,
                    windows::Win32::Foundation::WPARAM(7),
                    LPARAM(0),
                )
                .unwrap();
            }
            std::thread::sleep(Duration::from_millis(500));
            dismiss(hwnd);
        });
        assert_eq!(chosen, None);
    }
}
