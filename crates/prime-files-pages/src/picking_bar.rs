//! The bottom of the Windows Open dialog, in Prime Files while it picks for one
//! (`file_dialog`): a Name box that follows the selection and takes a name
//! or a path typed by hand, the dialog's own list of file types, and Open and
//! Cancel. The owner asked for it to work as the Windows dialog does
//! (07/11/2026); a double click on a file was the only way to send one.
//!
//! For a "Save as" (`save_dialog`) the bar starts from what that dialog shows
//! (its folder, name and type) and asks here before replacing a file.

use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Icon, IconName};
use prime_files_core::telemetry::LogErr as _;
use prime_files_core::{t, tf};
use prime_files_ui::theme::theme;

use crate::explorer::StatusLevel;
use crate::file_dialog::{self, FileType};
use crate::root::RootView;

/// The bar's state while a dialog waits on Prime Files.
pub struct PickingBar {
    hwnd: isize,
    name: Entity<InputState>,
    _enter: Subscription,
    types: Vec<FileType>,
    chosen: usize,
    /// Patterns typed in the Name box (`*.png`), shown instead of the chosen
    /// type until another type is picked.
    typed: Option<String>,
    menu_open: bool,
    /// The files the Name box was last filled from: a new selection fills
    /// it again, and text typed since is left alone until then.
    shown_selection: Vec<String>,
    /// A folder is asked for, rather than a file.
    folder: bool,
    /// A "Save as" waits, rather than an "Open".
    save: bool,
    /// The file there already that Save would replace, asked about.
    replacing: Option<String>,
    /// The window went to the folder the "Save as" was on.
    placed: bool,
    /// The user named the file: what the dialog still reports comes after.
    touched: bool,
    _edits: Subscription,
    /// The picture being saved, once found.
    picture: Option<SavedPicture>,
    /// The search for it was started.
    picture_sought: bool,
}

// The two rows of the bar and the gap between: the picture sits beside them
// and takes no height of its own.
const PICTURE: f32 = 74.0;

struct SavedPicture {
    image: std::sync::Arc<RenderImage>,
    size: Option<(u32, u32)>,
    source: crate::save_preview::Source,
}

// What the Name box asks for, read as the Windows dialog reads it.
#[derive(Debug, PartialEq)]
enum Typed {
    Send(Vec<String>),
    Folder(String),
    Patterns(String),
    Missing(String),
    Nothing,
}

impl RootView {
    /// Opens, keeps or closes the bar with the dialog, and fills the Name box
    /// from the selection. Runs on every render: the selection lives in the
    /// panes, which tell nobody when it changes.
    pub(crate) fn sync_picking_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = file_dialog::picking().filter(|dialog| dialog.id() == self.picking_target);
        let Some(dialog) = waiting else {
            if self.picking_bar.take().is_some() {
                window.defer(cx, |window, _| window.remove_window());
            }
            return;
        };
        if self.picking_bar.as_ref().is_none_or(|bar| bar.hwnd != dialog.id()) {
            self.open_picking_bar(dialog.id(), dialog.save, dialog.folder, window, cx);
        }
        if self.save_window {
            // New tabs and panes too.
            for tab in self.explorer_entity().read(cx).group.all_tabs() {
                if !tab.read(cx).answers_save {
                    tab.update(cx, |pane, _| {
                        pane.answers_save = true;
                        pane.apply_filter();
                    });
                }
            }
        }
        let pane = self.explorer_entity().read(cx).group.active_pane().clone();
        let folder = self.picking_bar.as_ref().is_some_and(|bar| bar.folder);
        let files = if folder { pane.read(cx).picked_folders() } else { pane.read(cx).picked_files() };
        let Some(bar) = self.picking_bar.as_mut() else {
            return;
        };
        if bar.save {
            if let Some(path) = file_dialog::take_proposed() {
                let text = names_text(std::slice::from_ref(&path));
                bar.name.update(cx, |name, cx| name.set_value(text, window, cx));
                bar.touched = true;
                bar.replacing = Some(path);
            }
            if files != bar.shown_selection {
                bar.shown_selection = files.clone();
                // A save has one name: the file clicked lends its own.
                if let [file] = files.as_slice() {
                    let text = names_text(std::slice::from_ref(file));
                    bar.name.update(cx, |name, cx| name.set_value(text, window, cx));
                    bar.touched = true;
                }
            }
        } else if files != bar.shown_selection {
            bar.shown_selection = files.clone();
            // Going into the folder picked: its name must not be read there.
            if !files.is_empty() || bar.folder {
                let files = if bar.folder { files.get(..1).unwrap_or_default().to_vec() } else { files };
                let text = names_text(&files);
                bar.name.update(cx, |name, cx| name.set_value(text, window, cx));
            }
        }
    }

    fn open_picking_bar(&mut self, hwnd: isize, save: bool, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx));
        let enter = cx.subscribe_in(&name, window, |root, _name, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                root.commit_picking(window, cx);
            }
        });
        let edits = cx.subscribe_in(&name, window, |root, name, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change)
                // The text set from the dialog or a click changes it too.
                && name.read(cx).focus_handle(cx).is_focused(window)
                && let Some(bar) = root.picking_bar.as_mut()
            {
                bar.touched = true;
            }
        });
        // The types of a "Save as" are read with the rest of it, off this
        // thread.
        let (types, chosen) = if save || folder { (Vec::new(), 0) } else { file_dialog::file_types(hwnd) };
        let empty = types.is_empty() && !folder;
        file_dialog::set_patterns(types.get(chosen).and_then(|kind| kind.patterns.clone()));
        let selected = self.explorer_entity().read(cx).group.active_pane().read(cx).picked_files();
        self.picking_bar = Some(PickingBar {
            hwnd,
            name,
            _enter: enter,
            types,
            chosen,
            typed: None,
            menu_open: false,
            // What was selected before a "Save as" came up is not its name.
            shown_selection: if save { selected } else { Vec::new() },
            save,
            folder,
            replacing: None,
            placed: false,
            touched: false,
            _edits: edits,
            picture: None,
            picture_sought: false,
        });
        self.refilter_listings(cx);
        if save {
            // Left by a save that ended before its bar was drawn.
            drop(file_dialog::take_proposed());
            self.follow_save_dialog(hwnd, window, cx);
            return;
        }
        self.follow_open_folder(hwnd, window, cx);
        if empty {
            // The hook sees the dialog before it has filled its list of
            // types; it is read again for a few seconds.
            cx.spawn_in(window, async move |this, cx| {
                for _ in 0..12 {
                    cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                    let done = this
                        .update(cx, |root, cx| {
                            let Some(bar) = root.picking_bar.as_mut().filter(|bar| bar.hwnd == hwnd) else {
                                return true;
                            };
                            let (types, chosen) = file_dialog::file_types(hwnd);
                            if types.is_empty() {
                                return false;
                            }
                            if bar.typed.is_none() {
                                file_dialog::set_patterns(types.get(chosen).and_then(|kind| kind.patterns.clone()));
                            }
                            bar.types = types;
                            bar.chosen = chosen;
                            root.refilter_listings(cx);
                            cx.notify();
                            true
                        })
                        .unwrap_or(true);
                    if done {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    // Takes the window to the folder the "Open" is on, which it shows a
    // moment after it comes up.
    fn follow_open_folder(&mut self, hwnd: isize, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..20 {
                let folder = cx.background_executor().spawn(async move { crate::save_dialog::folder_of(hwnd) }).await;
                let done = this
                    .update_in(cx, |root, window, cx| {
                        let pane = root.explorer_entity().read(cx).group.active_pane().clone();
                        if root.picking_bar.as_ref().is_none_or(|bar| bar.hwnd != hwnd) {
                            return true;
                        }
                        let Some(folder) = folder else {
                            return false;
                        };
                        pane.update(cx, |pane, cx| pane.change_dir(folder, window, cx));
                        true
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
            }
        })
        .detach();
    }

    // Reads the "Save as" until it has filled itself in, and takes the tab on
    // screen to its folder.
    fn follow_save_dialog(&mut self, hwnd: isize, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            for attempt in 0..20 {
                let state = cx.background_executor().spawn(async move { crate::save_dialog::read(hwnd) }).await;
                let done = this
                    .update_in(cx, |root, window, cx| match state {
                        Some(state) => root.show_save_state(hwnd, state, attempt >= 10, window, cx),
                        None => root.picking_bar.as_ref().is_none_or(|bar| bar.hwnd != hwnd),
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
            }
        })
        .detach();
    }

    // Returns whether there is nothing more to wait for. A dialog without
    // types, or on a folder that is not on the disk, never fills those in:
    // `late` stops waiting.
    fn show_save_state(
        &mut self,
        hwnd: isize,
        state: crate::save_dialog::SaveState,
        late: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pane = self.explorer_entity().read(cx).group.active_pane().clone();
        let Some(bar) = self.picking_bar.as_mut().filter(|bar| bar.hwnd == hwnd) else {
            return true;
        };
        let patterns = bar
            .types
            .get(bar.chosen)
            .and_then(|kind| kind.patterns.clone())
            .or_else(|| state.types.get(state.chosen).and_then(|label| file_dialog::parse_patterns(label)));
        let seek = !bar.picture_sought
            && !state.name.is_empty()
            && (state.folder.is_some() || late)
            && crate::save_preview::is_image(&state.name, patterns.as_deref());
        if seek {
            bar.picture_sought = true;
            find_picture(hwnd, state.name.clone(), state.folder.clone(), window, cx);
        }
        let complete = !state.name.is_empty() && state.folder.is_some() && !state.types.is_empty();
        if !bar.touched && !state.name.is_empty() {
            let shown = state.name.clone();
            bar.name.update(cx, |name, cx| {
                // Only on a change: setting it moves the cursor and reports
                // an edit nobody made.
                if name.value().as_ref() != shown.as_str() {
                    name.set_value(shown, window, cx);
                }
            });
        }
        if bar.types.is_empty() && !state.types.is_empty() {
            bar.types = state
                .types
                .into_iter()
                .map(|label| FileType { patterns: file_dialog::parse_patterns(&label), label })
                .collect();
            bar.chosen = state.chosen;
            file_dialog::set_patterns(bar.types.get(bar.chosen).and_then(|kind| kind.patterns.clone()));
        }
        if let Some(folder) = state.folder
            && !bar.placed
        {
            bar.placed = true;
            let name = bar.name.clone();
            pane.update(cx, |pane, cx| pane.change_dir(folder, window, cx));
            // The name is what a "Save as" is typed into.
            name.update(cx, |name, cx| name.focus(window, cx));
        }
        self.refilter_listings(cx);
        cx.notify();
        complete || late
    }

    // Save, or Enter in the Name box.
    fn commit_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.explorer_entity().read(cx).group.active_pane().clone();
        let cwd = pane.read(cx).cwd.clone();
        let Some(bar) = self.picking_bar.as_mut() else {
            return;
        };
        let text = bar.name.read(cx).value().to_string();
        let patterns = bar.types.get(bar.chosen).and_then(|kind| kind.patterns.clone());
        let warning = match resolve_save(&text, &cwd, patterns.as_deref()) {
            SaveTyped::Path(path) if Path::new(&path).exists() => {
                bar.replacing = Some(path);
                None
            }
            SaveTyped::Path(path) => {
                if file_dialog::save_as(path, false) {
                    window.remove_window();
                }
                None
            }
            SaveTyped::Folder(folder) => {
                bar.name.update(cx, |name, cx| name.set_value("", window, cx));
                pane.update(cx, |pane, cx| pane.change_dir(folder, window, cx));
                None
            }
            SaveTyped::Missing(folder) => Some(tf!("Não foi encontrado: {name}", name = folder)),
            SaveTyped::Invalid => Some(t!("O nome tem um caractere que o Windows não aceita.").to_string()),
            SaveTyped::NoFolder => Some(t!("Abra uma pasta do computador para salvar.").to_string()),
            SaveTyped::Nothing => None,
        };
        if let Some(warning) = warning {
            pane.update(cx, |pane, cx| {
                pane.set_status(StatusLevel::Warning, warning);
                cx.notify();
            });
        }
        cx.notify();
    }

    // "Replace" in the question. The file may be one found in a search, whose
    // folder is not the one on screen.
    fn confirm_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.picking_bar.as_mut().and_then(|bar| bar.replacing.take()) else {
            return;
        };
        if file_dialog::save_as(path, true) {
            window.remove_window();
        }
        cx.notify();
    }

    // Every listing shows files by the chosen type, as the dialog does.
    fn refilter_listings(&mut self, cx: &mut Context<Self>) {
        let tabs = self.explorer_entity().read(cx).group.all_tabs();
        for tab in tabs {
            tab.update(cx, |pane, cx| {
                pane.apply_filter();
                cx.notify();
            });
        }
    }

    // Open, or Enter in the Name box.
    fn commit_picking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picking_bar.as_ref().is_some_and(|bar| bar.save) {
            self.commit_save(window, cx);
            return;
        }
        let Some(bar) = self.picking_bar.as_ref() else {
            return;
        };
        let text = bar.name.read(cx).value().trim().to_string();
        let pane = self.explorer_entity().read(cx).group.active_pane().clone();
        if bar.folder {
            let cwd = pane.read(cx).cwd.clone();
            match resolve_folder(&text, &cwd) {
                Some(folder) => pane.update(cx, |pane, cx| pane.send_folder_to_dialog(folder, window, cx)),
                None => pane.update(cx, |pane, cx| {
                    let name = if text.is_empty() { cwd } else { text };
                    pane.set_status(StatusLevel::Warning, tf!("Não foi encontrado: {name}", name = name));
                    cx.notify();
                }),
            }
            cx.notify();
            return;
        }
        let (cwd, selected) = {
            let pane = pane.read(cx);
            (pane.cwd.clone(), pane.picked_files())
        };
        match resolve(&text, &cwd, &selected) {
            Typed::Send(paths) => pane.update(cx, |pane, cx| pane.send_to_dialog(paths, window, cx)),
            Typed::Folder(folder) => {
                if let Some(bar) = self.picking_bar.as_ref() {
                    bar.name.update(cx, |name, cx| name.set_value("", window, cx));
                }
                pane.update(cx, |pane, cx| pane.change_dir(folder, window, cx));
            }
            Typed::Patterns(patterns) => {
                file_dialog::set_patterns(file_dialog::parse_typed_patterns(&patterns));
                if let Some(bar) = self.picking_bar.as_mut() {
                    bar.typed = Some(patterns);
                }
                self.refilter_listings(cx);
            }
            Typed::Missing(name) => pane.update(cx, |pane, cx| {
                pane.set_status(StatusLevel::Warning, tf!("Não foi encontrado: {name}", name = name));
                cx.notify();
            }),
            Typed::Nothing => {}
        }
        cx.notify();
    }

    fn choose_file_type(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = self.picking_bar.as_mut() else {
            return;
        };
        bar.menu_open = false;
        if let Some(kind) = bar.types.get(index) {
            bar.chosen = index;
            bar.typed = None;
            file_dialog::set_patterns(kind.patterns.clone());
            if bar.save {
                let typed = bar.name.read(cx).value().to_string();
                let renamed = with_extension_of(&typed, kind.patterns.as_deref(), &bar.types);
                bar.name.update(cx, |name, cx| name.set_value(renamed, window, cx));
                bar.touched = true;
                // The program saves in the format its own list says.
                let hwnd = bar.hwnd;
                let taken =
                    cx.background_executor().spawn(async move { crate::save_dialog::choose_type(hwnd, index) });
                let pane = self.explorer_entity().read(cx).group.active_pane().clone();
                cx.spawn(async move |_, cx| {
                    if !taken.await {
                        pane.update(cx, |pane, cx| {
                            pane.set_status(
                                StatusLevel::Warning,
                                t!("O programa não aceitou o tipo. Esc devolve a janela do Windows."),
                            );
                            cx.notify();
                        })
                        .log_err();
                    }
                })
                .detach();
            }
        }
        self.refilter_listings(cx);
        cx.notify();
    }

    /// The bar, while a dialog waits on Prime Files.
    pub(crate) fn render_picking_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = self.picking_bar.as_ref()?;
        let type_label = match &bar.typed {
            Some(patterns) => patterns.clone(),
            None => bar
                .types
                .get(bar.chosen)
                .map(|kind| kind.label.clone())
                .unwrap_or_else(|| t!("Todos os arquivos").to_string()),
        };
        let menu = bar.menu_open.then(|| {
            let items: Vec<AnyElement> = if bar.types.is_empty() {
                vec![type_item(0, t!("Todos os arquivos").to_string(), true, cx)]
            } else {
                bar.types
                    .iter()
                    .enumerate()
                    .map(|(index, kind)| {
                        type_item(index, kind.label.clone(), bar.typed.is_none() && index == bar.chosen, cx)
                    })
                    .collect()
            };
            deferred(
                div()
                    .id("picking-type-menu")
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(36.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(rgb(theme::border()))
                    .bg(rgb(theme::bg()))
                    .shadow_lg()
                    .occlude()
                    .children(items),
            )
            .with_priority(2)
        });
        if let Some(path) = &bar.replacing {
            return Some(replace_question(path, cx));
        }
        let (save, folder) = (bar.save, bar.folder);
        let open_label = match (save, folder) {
            (true, _) => t!("Salvar"),
            (_, true) => t!("Selecionar pasta"),
            _ => t!("Abrir"),
        };
        let picture = bar.picture.as_ref().filter(|_| save).map(|picture| {
            let caption = match picture.source {
                crate::save_preview::Source::Exact => t!("Imagem que será salva"),
                crate::save_preview::Source::Likely => t!("Provável imagem (há outras com este nome)"),
                crate::save_preview::Source::Window => t!("Janela do programa (a imagem em si não está acessível)"),
            };
            let (shown, size) = (picture.image.clone(), picture.size);
            div()
                .id("picking-picture")
                .absolute()
                .left(px(16.0))
                .top(px(10.0))
                .size(px(PICTURE))
                .overflow_hidden()
                .rounded(px(6.0))
                .border_1()
                .border_color(rgb(theme::border()))
                .bg(rgb(theme::preview_backdrop()))
                // Small on the bar; the pointer on it shows it large.
                .tooltip(move |window, cx| {
                    let shown = shown.clone();
                    gpui_component::tooltip::Tooltip::element(move |_, _| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .py(px(4.0))
                            .child(
                                img(ImageSource::Render(shown.clone()))
                                    .w(px(300.0))
                                    .h(px(240.0))
                                    .object_fit(gpui::ObjectFit::ScaleDown),
                            )
                            .child(div().w(px(300.0)).text_xs().child(match size {
                                Some((width, height)) => format!("{caption} · {width} × {height}"),
                                None => caption.to_string(),
                            }))
                    })
                    .build(window, cx)
                })
                // Sized in pixels: a percentage of the box was taken from
                // the picture's own shape, and it ran past the box.
                .child(
                    img(ImageSource::Render(picture.image.clone()))
                        .w(px(PICTURE - 2.0))
                        .h(px(PICTURE - 2.0))
                        .object_fit(gpui::ObjectFit::Contain),
                )
        });
        let element = div()
            .id("picking-bar")
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    file_dialog::cancel();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .flex_shrink_0()
            .relative()
            .pl(px(if picture.is_some() { 16.0 + PICTURE + 14.0 } else { 16.0 }))
            .pr(px(16.0))
            .pt(px(10.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .border_t_1()
            .border_color(rgb(theme::border()))
            .bg(rgb(theme::toolbar_bg()))
            .children(picture)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .text_color(rgb(theme::fg_secondary()))
                            .child(format!("{}:", t!("Nome"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(32.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(rgb(theme::border()))
                            .bg(rgb(theme::bg()))
                            .text_sm()
                            .child(Input::new(&bar.name).appearance(false)),
                    )
                    .child(
                        div()
                            .relative()
                            .w(px(260.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("picking-type")
                                    .h(px(32.0))
                                    .px(px(10.0))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(rgb(theme::border()))
                                    .bg(rgb(theme::bg()))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                                    .on_click(cx.listener(|root, _, _, cx| {
                                        if let Some(bar) = root.picking_bar.as_mut() {
                                            bar.menu_open = !bar.menu_open;
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .text_sm()
                                            .text_color(rgb(theme::fg()))
                                            .child(type_label),
                                    )
                                    .child(Icon::new(IconName::ChevronDown).size_3().text_color(rgb(theme::muted()))),
                            )
                            .children(menu),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    // The whole computer, as Listary's bar under the dialog:
                    // the Ctrl+T box, where a file chosen is sent at once.
                    .child(
                        div()
                            .id("picking-search")
                            .flex_1()
                            .max_w(px(420.0))
                            .h(px(30.0))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(rgb(theme::border()))
                            .bg(rgb(theme::bg()))
                            .cursor_pointer()
                            .hover(|style| style.bg(rgb(theme::bg_hover())))
                            .on_click(cx.listener(|root, _, window, cx| {
                                root.explorer_entity().update(cx, |page, cx| {
                                    if page.palette.is_none() {
                                        page.toggle_palette(window, cx);
                                    }
                                });
                            }))
                            .child(Icon::new(IconName::Search).size_4().text_color(rgb(theme::muted())))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_sm()
                                    .text_color(rgb(theme::muted()))
                                    .child(t!("Buscar no computador…")),
                            )
                            .child(div().flex_shrink_0().text_xs().text_color(rgb(theme::muted())).child("Ctrl+T")),
                    )
                    .child(div().flex_1())
                    // What only the program's own window has: the options it
                    // adds there (an encoding, "as a copy").
                    .child(
                        bar_button("picking-windows", t!("Usar a janela do Windows").to_string(), false).on_click(
                            cx.listener(|_root, _, _, cx| {
                                file_dialog::cancel();
                                cx.notify();
                            }),
                        ),
                    )
                    .children((save || folder).then(|| {
                        bar_button("picking-folder", t!("Nova pasta").to_string(), false).on_click(cx.listener(
                            |root, _, window, cx| {
                                let pane = root.explorer_entity().read(cx).group.active_pane().clone();
                                pane.update(cx, |pane, cx| pane.create_new_folder(window, cx));
                            },
                        ))
                    }))
                    .child(
                        bar_button("picking-open", open_label.to_string(), true)
                            .on_click(cx.listener(|root, _, window, cx| root.commit_picking(window, cx))),
                    )
                    .child(bar_button("picking-cancel", t!("Cancelar").to_string(), false).on_click(cx.listener(
                        |_root, _, window, cx| {
                            file_dialog::dismiss();
                            window.remove_window();
                            cx.notify();
                        },
                    ))),
            );
        Some(element.into_any_element())
    }
}

fn replace_question(path: &String, cx: &mut Context<RootView>) -> AnyElement {
    div()
        .id("picking-replace")
        .flex_shrink_0()
        .p(px(16.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .border_t_1()
        .border_color(rgb(theme::border()))
        .bg(rgb(theme::toolbar_bg()))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_sm()
                .text_color(rgb(theme::fg()))
                .child(tf!("{name} já existe. Substituir?", name = names_text(std::slice::from_ref(path)))),
        )
        .child(
            bar_button("picking-replace-yes", t!("Substituir").to_string(), true)
                .on_click(cx.listener(|root, _, window, cx| root.confirm_replace(window, cx))),
        )
        .child(bar_button("picking-replace-no", t!("Voltar").to_string(), false).on_click(cx.listener(
            |root, _, window, cx| {
                if let Some(bar) = root.picking_bar.as_mut() {
                    bar.replacing = None;
                    bar.name.update(cx, |name, cx| name.focus(window, cx));
                }
                cx.notify();
            },
        )))
        .into_any_element()
}

fn type_item(index: usize, label: String, chosen: bool, cx: &mut Context<RootView>) -> AnyElement {
    div()
        .id(("picking-type-item", index))
        .px(px(10.0))
        .py(px(6.0))
        .text_sm()
        .text_color(rgb(theme::fg()))
        .cursor_pointer()
        .when(chosen, |item| item.bg(rgb(theme::accent_subtle())))
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .on_click(cx.listener(move |root, _, window, cx| root.choose_file_type(index, window, cx)))
        .child(label)
        .into_any_element()
}

fn bar_button(id: &'static str, label: String, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.0))
        .min_w(px(96.0))
        .px(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .text_sm()
        .cursor_pointer()
        .when(primary, |button| {
            button
                .bg(rgb(theme::accent()))
                .text_color(rgb(theme::accent_fg()))
                .hover(|style| style.bg(rgb(theme::accent_hover())))
        })
        .when(!primary, |button| {
            button
                .border_1()
                .border_color(rgb(theme::border()))
                .text_color(rgb(theme::fg()))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
        })
        .child(label)
}

// Looks for the picture being saved and puts it on the bar. More than once: a
// browser may start its download a moment after the dialog is up, and until
// then there is only its window to show.
fn find_picture(hwnd: isize, name: String, folder: Option<String>, window: &mut Window, cx: &mut Context<RootView>) {
    if !file_dialog::preview_enabled() {
        return;
    }
    let Some(program) = file_dialog::picking().map(|dialog| dialog.browser) else {
        return;
    };
    cx.spawn_in(window, async move |this, cx| {
        for wait in [0, 700, 1500] {
            cx.background_executor().timer(std::time::Duration::from_millis(wait)).await;
            let (program, name, folder) = (program.clone(), name.clone(), folder.clone());
            // A thread of its own: drawing a window waits on its program.
            let (sender, receiver) = async_channel::bounded(1);
            std::thread::spawn(move || {
                sender.send_blocking(crate::save_preview::find(hwnd, &program, &name, folder.as_deref())).ok();
            });
            let found = receiver.recv().await.ok().flatten();
            let done = this
                .update(cx, |root, cx| {
                    let Some(bar) = root.picking_bar.as_mut().filter(|bar| bar.hwnd == hwnd) else {
                        return true;
                    };
                    let Some(found) = found else {
                        return false;
                    };
                    let done = found.source != crate::save_preview::Source::Window;
                    if done || bar.picture.is_none() {
                        let size = found.size();
                        let Some(buffer) = image::RgbaImage::from_raw(found.width, found.height, found.pixels) else {
                            return true;
                        };
                        let image = std::sync::Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
                        bar.picture = Some(SavedPicture { image, size, source: found.source });
                        cx.notify();
                    }
                    done
                })
                .unwrap_or(true);
            if done {
                break;
            }
        }
    })
    .detach();
}

// The Name box's text for the selected files: one name, or several in quotes,
// as the Windows dialog writes them.
fn names_text(files: &[String]) -> String {
    let name = |path: &String| {
        Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone())
    };
    match files {
        [single] => name(single),
        many => many.iter().map(|path| format!("\"{}\"", name(path))).collect::<Vec<_>>().join(" "),
    }
}

// What Save was asked for, with the name as it is.
#[derive(Debug, PartialEq)]
enum SaveTyped {
    Path(String),
    Folder(String),
    Missing(String),
    Invalid,
    NoFolder,
    Nothing,
}

// The extension a type writes, from its first pattern, when that is one.
fn type_extension(patterns: &[String]) -> Option<&str> {
    let extension = patterns.first()?.strip_prefix('*')?;
    (extension.starts_with('.') && extension.len() > 1 && !extension.contains(['*', '?'])).then_some(extension)
}

// A trailing part that reads as an extension: that of "v1.2" does not.
fn has_extension(name: &str) -> bool {
    Path::new(name).extension().and_then(|extension| extension.to_str()).is_some_and(|extension| {
        extension.len() <= 8
            && extension.chars().all(|letter| letter.is_ascii_alphanumeric())
            && extension.chars().any(|letter| letter.is_ascii_alphabetic())
    })
}

// The name's extension exchanged for the type's, when the one it has belongs
// to the types offered: "nota.v2" keeps all of it.
fn with_extension_of(name: &str, patterns: Option<&[String]>, types: &[FileType]) -> String {
    let Some(patterns) = patterns.filter(|_| !name.is_empty()) else {
        return name.to_string();
    };
    let Some(extension) = type_extension(patterns) else {
        return name.to_string();
    };
    if file_dialog::matches_any(patterns, name) {
        return name.to_string();
    }
    let known = types
        .iter()
        .filter_map(|kind| kind.patterns.as_deref())
        .flatten()
        .filter_map(|pattern| pattern.strip_prefix('*'))
        .filter(|known| known.starts_with('.'))
        .filter_map(|known| {
            let stem = name.get(..name.len().checked_sub(known.len())?)?;
            name.get(stem.len()..)?.eq_ignore_ascii_case(known).then_some(stem)
        })
        .min_by_key(|stem| stem.len());
    format!("{}{extension}", known.unwrap_or(name))
}

// The name as Save takes it: a folder goes there; a name is saved in `cwd`,
// unless it is a whole path, and gets the type's extension when it has none
// (the dialog would add it, and the file to ask about is the one with it).
fn resolve_save(text: &str, cwd: &str, patterns: Option<&[String]>) -> SaveTyped {
    let text = text.trim().trim_matches('"').trim();
    if text.is_empty() {
        return SaveTyped::Nothing;
    }
    let path = if Path::new(text).is_absolute() {
        PathBuf::from(text)
    } else if Path::new(cwd).is_absolute() && Path::new(cwd).is_dir() {
        Path::new(cwd).join(text)
    } else {
        return SaveTyped::NoFolder;
    };
    // A ":" left in the name is not the drive's: it would write an alternate
    // stream, and the file would look lost.
    let invalid = |name: &str| name.contains(['<', '>', ':', '"', '|', '?', '*']);
    if path.file_name().and_then(|name| name.to_str()).is_some_and(invalid) || (text.contains(':') && !Path::new(text).is_absolute()) {
        return SaveTyped::Invalid;
    }
    if path.is_dir() {
        return SaveTyped::Folder(path.to_string_lossy().into_owned());
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|name| name.to_str())) else {
        return SaveTyped::Invalid;
    };
    if !parent.is_dir() {
        return SaveTyped::Missing(parent.to_string_lossy().into_owned());
    }
    let name = match patterns {
        Some(patterns) if !file_dialog::matches_any(patterns, name) && !has_extension(name) => {
            format!("{}{}", name.trim_end_matches('.'), type_extension(patterns).unwrap_or_default())
        }
        _ => name.to_string(),
    };
    SaveTyped::Path(parent.join(name).to_string_lossy().into_owned())
}

// The folder chosen: the one named, or with nothing named the one on screen.
fn resolve_folder(text: &str, cwd: &str) -> Option<String> {
    let text = text.trim_matches('"');
    // Joining a whole path gives that path.
    let path = if text.is_empty() { PathBuf::from(cwd) } else { Path::new(cwd).join(text) };
    (path.is_absolute() && path.is_dir()).then(|| path.to_string_lossy().into_owned())
}

// What the Name box asks for. Empty sends the selection; `*` or `?` filters;
// a folder goes there; names (quoted when several) are read against `cwd`
// unless they are whole paths.
fn resolve(text: &str, cwd: &str, selected: &[String]) -> Typed {
    if text.is_empty() {
        return if selected.is_empty() { Typed::Nothing } else { Typed::Send(selected.to_vec()) };
    }
    if text.contains('*') || text.contains('?') {
        return Typed::Patterns(text.to_string());
    }
    let names: Vec<String> = if text.contains('"') {
        text.split('"').map(str::trim).filter(|part| !part.is_empty()).map(str::to_string).collect()
    } else {
        vec![text.to_string()]
    };
    let mut paths = Vec::with_capacity(names.len());
    for name in &names {
        let path = if Path::new(name).is_absolute() { PathBuf::from(name) } else { Path::new(cwd).join(name) };
        if names.len() == 1 && path.is_dir() {
            return Typed::Folder(path.to_string_lossy().into_owned());
        }
        if !path.is_file() {
            return Typed::Missing(name.clone());
        }
        paths.push(path.to_string_lossy().into_owned());
    }
    Typed::Send(paths)
}

#[cfg(test)]
mod tests {
    use super::{FileType, SaveTyped, Typed, names_text, resolve, resolve_save, with_extension_of};

    #[test]
    fn a_name_is_saved_where_the_listing_is() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let at = |name: &str| SaveTyped::Path(dir.path().join(name).to_string_lossy().into_owned());
        let gif = vec!["*.gif".to_string()];
        let gif = Some(gif.as_slice());

        assert_eq!(resolve_save("", &cwd, gif), SaveTyped::Nothing);
        assert_eq!(resolve_save("a", &cwd, gif), at("a.gif"));
        assert_eq!(resolve_save("\"a.GIF\"", &cwd, gif), at("a.GIF"));
        assert_eq!(resolve_save("a.png", &cwd, gif), at("a.png"));
        assert_eq!(resolve_save("v1.2", &cwd, gif), at("v1.2.gif"));
        assert_eq!(resolve_save("a", &cwd, None), at("a"));
        assert_eq!(resolve_save("a?.gif", &cwd, gif), SaveTyped::Invalid);
        assert_eq!(resolve_save("a:b", &cwd, gif), SaveTyped::Invalid);
        assert_eq!(resolve_save("a", "computer://", gif), SaveTyped::NoFolder);
        assert!(matches!(resolve_save("sub", &cwd, gif), SaveTyped::Folder(_)));
        assert!(matches!(resolve_save("nao/a", &cwd, gif), SaveTyped::Missing(_)));
    }

    #[test]
    fn choosing_a_type_changes_the_extension() {
        let kind = |pattern: &str| FileType { label: String::new(), patterns: Some(vec![pattern.to_string()]) };
        let types = [kind("*.gif"), kind("*.png")];
        let png = types[1].patterns.as_deref();
        assert_eq!(with_extension_of("a.GIF", png, &types), "a.png");
        assert_eq!(with_extension_of("nota.v2", png, &types), "nota.v2.png");
        assert_eq!(with_extension_of("a.gif", None, &types), "a.gif");
        assert_eq!(with_extension_of("", png, &types), "");
    }

    #[test]
    fn a_folder_is_the_one_named_or_the_one_on_screen() {
        use super::resolve_folder;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let sub = dir.path().join("sub").to_string_lossy().into_owned();
        assert_eq!(resolve_folder("", &cwd), Some(cwd.clone()));
        assert_eq!(resolve_folder("sub", &cwd), Some(sub.clone()));
        assert_eq!(resolve_folder(&sub, &cwd), Some(sub));
        assert_eq!(resolve_folder("a.txt", &cwd), None);
        assert_eq!(resolve_folder("", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"), None);
    }

    #[test]
    fn the_name_box_reads_as_the_windows_dialog_does() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        std::fs::write(dir.path().join("a.png"), b"x").unwrap();
        std::fs::write(dir.path().join("b c.png"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let a = dir.path().join("a.png").to_string_lossy().into_owned();
        let b = dir.path().join("b c.png").to_string_lossy().into_owned();

        assert_eq!(resolve("", &cwd, &[]), Typed::Nothing);
        assert_eq!(resolve("", &cwd, std::slice::from_ref(&a)), Typed::Send(vec![a.clone()]));
        assert_eq!(resolve("a.png", &cwd, &[]), Typed::Send(vec![a.clone()]));
        assert_eq!(resolve(&a, "C:\\elsewhere", &[]), Typed::Send(vec![a.clone()]));
        assert_eq!(resolve("\"a.png\" \"b c.png\"", &cwd, &[]), Typed::Send(vec![a.clone(), b.clone()]));
        assert_eq!(
            resolve("sub", &cwd, &[]),
            Typed::Folder(dir.path().join("sub").to_string_lossy().into_owned())
        );
        assert_eq!(resolve("*.png", &cwd, &[]), Typed::Patterns("*.png".into()));
        assert_eq!(resolve("nada.txt", &cwd, &[]), Typed::Missing("nada.txt".into()));
        assert_eq!(names_text(&[a.clone()]), "a.png");
        assert_eq!(names_text(&[a, b]), "\"a.png\" \"b c.png\"");
    }
}
