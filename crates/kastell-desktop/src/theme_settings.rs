//! The Themes page of the settings: a gallery of the themes for light and
//! dark mode, import and export of theme files, and an editor for the
//! user's own themes.
//!
//! A click on a theme picks it for its mode and shows it at once. Built-in
//! themes are adjusted as a copy; the editor changes the copy live, so the
//! window itself is the preview. Colors the editor does not list can still
//! be set in the theme's JSON file and loaded again from here.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::theme::{Colorize, ThemeMode};
use gpui_kit::component::{ActiveTheme, Icon, Selectable, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, Hsla, IntoElement, ParentElement, PathPromptOptions,
    Render, Role, SharedString, Styled, Subscription, Task, TestSupportExt, Window, div, prelude::*, px,
};

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys as _;
use crate::account_settings::{settings_card, settings_page, settings_section};
use crate::i18n::{t, t_args};
use crate::page_scroll::{FocusArea, PageScroll};
use crate::settings_change::{SettingChange, ThemeSnapshot, announce, withdraw};
use crate::text_size::{SmallestText as _, sized};
use crate::theme;
use crate::themes::{self, EDITABLE, Preview, ThemeEntry, ThemeError, ThemeLibrary};
use crate::toast;

/// The theme being edited and its fields.
struct Editor {
    id: SharedString,
    name: Entity<InputState>,
    colors: Vec<(&'static str, Entity<ColorPickerState>)>,
    scroll: PageScroll<()>,
    _subscriptions: Vec<Subscription>,
}

/// How long the user has to pause before changing a color counts as done.
const PAUSE: Duration = Duration::from_millis(700);

/// A name or a color that is being changed. Every step is saved, but the user
/// hears about it once, at the end.
struct Editing {
    control: SharedString,
    before: ThemeSnapshot,
    _pause: Option<Task<()>>,
}

pub struct ThemesView {
    editor: Option<Editor>,
    editing: Option<Editing>,
    /// The theme whose delete button was pressed once; a second press
    /// removes it.
    confirm_remove: Option<SharedString>,
}

/// A theme error in the user's language.
pub fn error_text(error: &ThemeError, cx: &App) -> SharedString {
    match error {
        ThemeError::Io(details) => t_args(cx, "theme-error-io", &[("details", details)]),
        ThemeError::Json(details) => t_args(cx, "theme-error-json", &[("details", details)]),
        ThemeError::Empty => t(cx, "theme-error-empty"),
        ThemeError::NoName => t(cx, "theme-error-no-name"),
        ThemeError::Color { theme, key, value } => {
            t_args(cx, "theme-error-color", &[("theme", theme), ("key", key), ("value", value)])
        }
        ThemeError::BuiltIn => t(cx, "theme-error-built-in"),
        ThemeError::Unknown => t(cx, "theme-error-unknown"),
    }
}

/// The label of a color key: "sidebar.background" → "theme-color-sidebar-background".
fn color_label(key: &str, cx: &App) -> SharedString {
    t(cx, &format!("theme-color-{}", key.replace('.', "-")))
}

fn library_mut(cx: &mut App) -> &mut ThemeLibrary {
    themes::ensure_library(cx);
    cx.global_mut::<ThemeLibrary>()
}

impl ThemesView {
    pub fn new() -> Self {
        Self { editor: None, editing: None, confirm_remove: None }
    }

    /// The id of the theme in the editor, if one is open.
    pub fn editing(&self) -> Option<&SharedString> {
        self.editor.as_ref().map(|e| &e.id)
    }

    /// Picks a theme and shows it; if Kastell shows the other mode right
    /// now, says when the theme will show.
    pub fn pick(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let before = ThemeSnapshot::take(None, cx);
        self.pick_since(before, "theme-pick".into(), id, window, cx);
    }

    /// Picks a theme as the last part of a change that began at `before`.
    fn pick_since(
        &mut self,
        before: ThemeSnapshot,
        control: SharedString,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.announce_edit(cx);
        match theme::pick_theme(id, window, cx) {
            Ok(picked) if picked.saved => {
                let entry = themes::library(cx).get(id).filter(|_| !picked.shown);
                let text = entry.map(|entry| {
                    let key = if entry.mode().is_dark() { "theme-shows-when-dark" } else { "theme-shows-when-light" };
                    t_args(cx, key, &[("name", entry.name())])
                });
                if let Some(undo) = before.undo(cx) {
                    announce(SettingChange { text, ..SettingChange::new(control, undo) }, cx);
                }
            }
            Ok(_) => withdraw(cx),
            Err(error) => Self::not_saved(&error, cx),
        }
        cx.notify();
    }

    fn not_saved(error: &ThemeError, cx: &mut App) {
        toast::error(error_text(error, cx), cx);
        withdraw(cx);
    }

    /// Notes what the theme looks like before the first step of a change.
    fn begin_edit(&mut self, control: SharedString, id: &str, cx: &mut Context<Self>) -> &mut Editing {
        if self.editing.as_ref().is_some_and(|editing| editing.control != control) {
            self.announce_edit(cx);
        }
        let before = || ThemeSnapshot::take(Some(id), cx);
        self.editing.get_or_insert_with(|| Editing { control, before: before(), _pause: None })
    }

    /// Ends a change of a name or a color. Returns it if there was one.
    pub fn finish(&mut self, cx: &mut Context<Self>) -> Option<SettingChange> {
        let Editing { control, before, .. } = self.editing.take()?;
        Some(SettingChange::new(control, before.undo(cx)?))
    }

    fn announce_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(change) = self.finish(cx) {
            announce(change, cx);
        }
    }

    /// Shows what "Undo" put back.
    pub fn show_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = None;
        if let Some(id) = self.editor.take().map(|editor| editor.id) {
            // A copy that was undone is gone, and its editor with it.
            self.open_editor(id, window, cx);
        }
        cx.notify();
    }

    /// Opens the editor for a user theme, or for a new copy of a built-in
    /// one. The theme is picked, so every change shows right away.
    pub fn customize(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = themes::library(cx).get(id).cloned() else { return };
        if !entry.built_in {
            self.pick(id, window, cx);
            self.open_editor(entry.id, window, cx);
            return;
        }
        let before = ThemeSnapshot::take(None, cx);
        let name = t_args(cx, "theme-copy-name", &[("name", entry.name())]);
        match library_mut(cx).duplicate(id, &name) {
            Ok(id) => {
                self.pick_since(before.without(id.clone()), format!("theme-copy-{id}").into(), &id, window, cx);
                self.open_editor(id, window, cx);
            }
            Err(error) => Self::not_saved(&error, cx),
        }
    }

    fn open_editor(&mut self, id: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = themes::library(cx).get(&id).cloned() else { return };
        let resolved = themes::resolve(&entry.config);
        let name = cx.new(|cx| InputState::new(window, cx).default_value(entry.name().clone()));
        let mut subscriptions = Vec::new();
        let theme_id = id.clone();
        subscriptions.push(cx.subscribe_in(&name, window, move |this, input, event: &InputEvent, _, cx| {
            match event {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    // An empty name is not saved; the last one stays until
                    // the user types a new one.
                    if text.trim().is_empty() {
                        return;
                    }
                    this.begin_edit(format!("theme-name-{theme_id}").into(), &theme_id, cx);
                    if let Err(error) = library_mut(cx).rename(&theme_id, &text) {
                        Self::not_saved(&error, cx);
                    }
                }
                InputEvent::PressEnter { .. } | InputEvent::Blur => this.announce_edit(cx),
                InputEvent::Focus => {}
            }
        }));
        let mut colors = Vec::new();
        for (_, keys) in EDITABLE {
            for key in *keys {
                let Some(value) = themes::color_of(&resolved, key) else { continue };
                let state = cx.new(|cx| ColorPickerState::new(window, cx).default_value(value));
                let theme_id = id.clone();
                subscriptions.push(cx.subscribe_in(
                    &state,
                    window,
                    move |this, _, event: &ColorPickerEvent, window, cx| {
                        if let ColorPickerEvent::Change(Some(color)) = event {
                            this.set_color(&theme_id, key, *color, window, cx);
                        }
                    },
                ));
                colors.push((*key, state));
            }
        }
        self.editor = Some(Editor { id, name, colors, scroll: PageScroll::default(), _subscriptions: subscriptions });
        self.confirm_remove = None;
        cx.notify();
    }

    /// Gives a color of a user theme a new value, saves it and shows it.
    pub fn set_color(&mut self, id: &str, key: &str, color: Hsla, window: &mut Window, cx: &mut Context<Self>) {
        let pause = cx.background_executor().timer(PAUSE);
        let pause = cx.spawn(async move |this, cx| {
            pause.await;
            this.update(cx, Self::announce_edit).ok(); // the settings are gone; the color is saved
        });
        self.begin_edit(format!("theme-color-{id}-{key}").into(), id, cx)._pause = Some(pause);
        match library_mut(cx).set_color(id, key, &color.to_hex()) {
            Ok(()) => theme::refresh(window, cx),
            Err(error) => {
                self.editing = None;
                Self::not_saved(&error, cx);
            }
        }
        cx.notify();
    }

    /// Leaves the editor; everything is saved already.
    pub fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.announce_edit(cx);
        self.editor = None;
        cx.notify();
    }

    /// Makes the edited theme a light or a dark one and shows it.
    pub fn set_mode(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.editing().cloned() else { return };
        self.announce_edit(cx);
        let before = ThemeSnapshot::take(Some(&id), cx);
        if let Err(error) = library_mut(cx).set_mode(&id, mode) {
            Self::not_saved(&error, cx);
            return;
        }
        self.pick_since(before, format!("theme-mode-{id}").into(), &id, window, cx);
        // The colors the theme leaves out now come from the other mode.
        self.open_editor(id, window, cx);
    }

    /// Loads the edited theme again from its file.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.editing().cloned() else { return };
        self.announce_edit(cx);
        match library_mut(cx).reload(&id) {
            Ok(()) => {
                theme::refresh(window, cx);
                toast::success(t(cx, "theme-reloaded"), cx);
                self.open_editor(id, window, cx);
            }
            Err(error) => toast::error(error_text(&error, cx), cx),
        }
    }

    /// Imports the themes of a file; tests call this without a dialog.
    pub fn import_from(&mut self, path: &Path, cx: &mut Context<Self>) {
        match library_mut(cx).import_file(path) {
            Ok(ids) => {
                let names: Vec<String> =
                    ids.iter().filter_map(|id| themes::library(cx).get(id).map(|t| t.name().to_string())).collect();
                let text = t_args(cx, "theme-imported", &[("names", &names.join(", "))]);
                toast::success(text, cx);
            }
            Err(error) => toast::error(error_text(&error, cx), cx),
        }
        cx.notify();
    }

    fn import(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t(cx, "theme-import")),
        });
        cx.spawn(async move |this, cx| {
            if let Some(paths) = toast::chosen(paths, cx).await {
                this.update(cx, |this, cx| {
                    for path in paths {
                        this.import_from(&path, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Writes a theme to a file; tests call this without a dialog.
    pub fn export_to(&mut self, id: &str, path: &Path, cx: &mut Context<Self>) {
        match themes::library(cx).export_file(id, path) {
            Ok(()) => {
                let text = t_args(cx, "theme-exported", &[("path", &path.display().to_string())]);
                toast::success(text, cx);
            }
            Err(error) => toast::error(error_text(&error, cx), cx),
        }
    }

    fn export(&mut self, id: SharedString, cx: &mut Context<Self>) {
        let folder = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
        let chosen = cx.prompt_for_new_path(&folder, Some(&format!("{id}.json")));
        cx.spawn(async move |this, cx| {
            if let Some(path) = toast::chosen(chosen, cx).await {
                this.update(cx, |this, cx| this.export_to(&id, &path, cx)).ok();
            }
        })
        .detach();
    }

    /// Removes a user theme; the first press only asks to press again.
    pub fn remove(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm_remove.as_deref() != Some(id) {
            self.confirm_remove = Some(id.to_owned().into());
            cx.notify();
            return;
        }
        self.confirm_remove = None;
        match library_mut(cx).remove(id) {
            Ok(()) => {
                if self.editing().is_some_and(|e| e == id) {
                    self.editor = None;
                }
                self.editing = None;
                theme::refresh(window, cx);
                announce(SettingChange::for_good(), cx);
            }
            Err(error) => Self::not_saved(&error, cx),
        }
        cx.notify();
    }

    fn open_path(path: PathBuf, cx: &mut App) {
        let opened = if path.extension().is_some() {
            open::that_detached(&path)
        } else {
            std::fs::create_dir_all(&path).and_then(|()| open::that_detached(&path))
        };
        if let Err(error) = opened {
            let text = t_args(cx, "theme-open-failed", &[("details", &error.to_string())]);
            toast::error(text, cx);
        }
    }

    fn preview(preview: &Preview) -> impl IntoElement {
        let row = |selected: bool, avatar, flag: bool| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .h(px(14.))
                .px_1()
                .rounded(px(3.))
                .when(selected, |el| el.bg(preview.selected).border_l_2().border_color(preview.primary))
                .child(div().flex_none().size(px(7.)).rounded_full().bg(avatar))
                .child(div().flex_none().h(px(3.)).w(px(32.)).rounded(px(2.)).bg(preview.foreground))
                .child(div().flex_1().h(px(3.)).rounded(px(2.)).bg(preview.muted))
                .when(flag, |el| el.child(div().flex_none().size(px(5.)).rounded_full().bg(preview.flag)))
        };
        div()
            .h(sized(78.))
            .w_full()
            .flex()
            .overflow_hidden()
            .rounded(px(6.))
            .border_1()
            .border_color(preview.border)
            .bg(preview.background)
            .child(
                div()
                    .w(px(30.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .pt_2()
                    .bg(preview.sidebar)
                    .border_r_1()
                    .border_color(preview.border)
                    .child(div().size(px(9.)).rounded(px(2.)).bg(preview.primary))
                    .child(div().h(px(3.)).w(px(16.)).rounded(px(2.)).bg(preview.muted))
                    .child(div().h(px(3.)).w(px(16.)).rounded(px(2.)).bg(preview.muted)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .p_1p5()
                    .child(row(true, preview.avatars[0], false))
                    .child(row(false, preview.avatars[1], true))
                    .child(row(false, preview.avatars[2], false))
                    .child(div().mt_1().h(px(8.)).w(px(28.)).rounded(px(4.)).bg(preview.primary)),
            )
    }

    fn tile(&self, entry: &ThemeEntry, active: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let id = entry.id.clone();
        let name = entry.name().clone();
        let edit_label = t(cx, if entry.built_in { "theme-customize" } else { "theme-edit" });
        let export_label = t(cx, "theme-export");
        let confirming = self.confirm_remove.as_ref() == Some(&id);
        let remove_label = t(cx, if confirming { "theme-remove-confirm" } else { "theme-remove" });
        let pick_id = id.clone();
        let edit_id = id.clone();
        let export_id = id.clone();
        let remove_id = id.clone();
        let mut actions = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new(SharedString::from(format!("theme-edit-{id}")))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(if entry.built_in { IconName::Copy } else { IconName::Pencil }))
                    .accessibility_label(edit_label.clone())
                    .tooltip(edit_label)
                    .on_click(cx.listener(move |this, _, window, cx| this.customize(&edit_id, window, cx))),
            )
            .child(
                Button::new(SharedString::from(format!("theme-export-{id}")))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::FileDown))
                    .accessibility_label(export_label.clone())
                    .tooltip(export_label)
                    .on_click(cx.listener(move |this, _, _, cx| this.export(export_id.clone(), cx))),
            );
        if !entry.built_in {
            let button = Button::new(SharedString::from(format!("theme-remove-{id}")))
                .ghost()
                .xsmall()
                .accessibility_label(remove_label.clone())
                .on_click(cx.listener(move |this, _, window, cx| this.remove(&remove_id, window, cx)));
            actions = actions.child(if confirming {
                button.danger().label(remove_label)
            } else {
                button.icon(Icon::new(IconName::Trash)).tooltip(remove_label)
            });
        }
        let subtitle = if entry.built_in { t(cx, "theme-built-in") } else { t(cx, "theme-own") };
        let tile = div()
            .w(sized(204.))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(if active { theme.primary } else { theme.border })
            .when(active, |el| el.bg(theme.accent))
            .child(
                div()
                    .id(SharedString::from(format!("theme-{id}")))
                    .pressable(cx)
                    .role(Role::RadioButton)
                    .test_support()
                    .aria_label(name.clone())
                    .aria_selected(active)
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .child(Self::preview(&entry.preview))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name))
                            .when(active, |el| el.child(Icon::new(IconName::Check).small().text_color(theme.primary))),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.pick(&pick_id, window, cx)))
                    .access_key(entry.name().clone())
                    .minor(),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_smallest(cx).text_color(theme.muted_foreground).child(subtitle))
                    .child(actions),
            );
        FocusArea::new(SharedString::from(format!("theme-tile-{id}")), tile).into_any_element()
    }

    fn gallery(&self, mode: ThemeMode, cx: &mut Context<Self>) -> AnyElement {
        let library = themes::library(cx).clone();
        let active = library.active(mode).id.clone();
        let tiles: Vec<AnyElement> = library
            .themes()
            .iter()
            .filter(|entry| entry.mode().is_dark() == mode.is_dark())
            .map(|entry| self.tile(entry, entry.id == active, cx))
            .collect();
        let (id, title, hint) = if mode.is_dark() {
            ("themes-dark", "theme-dark-card", "theme-dark-hint")
        } else {
            ("themes-light", "theme-light-card", "theme-light-hint")
        };
        let label = t(cx, title);
        let grid = div()
            .id(id)
            .role(Role::RadioGroup)
            .test_support()
            .aria_label(label.clone())
            .flex()
            .flex_wrap()
            .gap_3()
            .children(tiles);
        let card_id = if mode.is_dark() { "theme-dark-settings" } else { "theme-light-settings" };
        settings_card(card_id, label, Some(t(cx, hint)), grid, cx).into_any_element()
    }

    fn files_card(cx: &mut Context<Self>) -> AnyElement {
        let content = div()
            .flex()
            .gap_2()
            .child(
                Button::new("theme-import")
                    .icon(Icon::new(IconName::FileUp))
                    .label(t(cx, "theme-import"))
                    .on_click(cx.listener(|this, _, _, cx| this.import(cx)))
                    .access_key(t(cx, "theme-import")),
            )
            .child(
                Button::new("theme-open-folder")
                    .icon(Icon::new(IconName::FolderOpen))
                    .label(t(cx, "theme-open-folder"))
                    .on_click(|_, _, cx| {
                        let dir = ThemeLibrary::default_dir();
                        Self::open_path(dir, cx);
                    })
                    .access_key(t(cx, "theme-open-folder")),
            );
        settings_card("theme-files", t(cx, "theme-files-card"), Some(t(cx, "theme-files-hint")), content, cx)
            .into_any_element()
    }

    fn render_gallery(&self, cx: &mut Context<Self>) -> AnyElement {
        let cards = vec![self.gallery(ThemeMode::Dark, cx), self.gallery(ThemeMode::Light, cx), Self::files_card(cx)];
        settings_section("themes-page", t(cx, "themes-title"), Some(t(cx, "themes-hint")), cards, cx)
    }

    fn render_editor(&self, editor: &Editor, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(entry) = themes::library(cx).get(&editor.id).cloned() else {
            return self.render_gallery(cx);
        };
        let back = div().flex().child(
            Button::new("theme-editor-done")
                .icon(Icon::new(IconName::ArrowLeft))
                .label(t(cx, "theme-editor-done"))
                .on_click(cx.listener(|this, _, _, cx| this.close_editor(cx)))
                .access_key(t(cx, "theme-editor-done")),
        );
        let mode_button = |mode: ThemeMode, key: &str, cx: &mut Context<Self>| {
            let selected = entry.mode().is_dark() == mode.is_dark();
            Button::new(SharedString::from(format!("theme-mode-{}", if mode.is_dark() { "dark" } else { "light" })))
                .ghost()
                .small()
                .icon(Icon::new(if mode.is_dark() { IconName::Moon } else { IconName::Sun }))
                .label(t(cx, key))
                .selected(selected)
                .aria_selected(selected)
                .on_click(cx.listener(move |this, _, window, cx| this.set_mode(mode, window, cx)))
                .access_key(t(cx, key))
                .minor()
        };
        let name_label = t(cx, "theme-name");
        let general = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().text_color(theme.muted_foreground).child(name_label.clone()))
                    .child(
                        Input::new(&editor.name)
                            .id("theme-name")
                            .aria_label(name_label)
                            .access_field(t(cx, "theme-name")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, "theme-mode")))
                    .child(
                        div()
                            .id("theme-mode")
                            .role(Role::RadioGroup)
                            .test_support()
                            .aria_label(t(cx, "theme-mode"))
                            .flex()
                            .p_0p5()
                            .rounded(theme.radius)
                            .bg(theme.secondary)
                            .child(mode_button(ThemeMode::Light, "appearance-light", cx))
                            .child(mode_button(ThemeMode::Dark, "appearance-dark", cx)),
                    ),
            );
        let mut cards = vec![
            back.into_any_element(),
            settings_card("theme-editor-general", t(cx, "theme-editor-general"), None, general, cx).into_any_element(),
        ];
        for (group, keys) in EDITABLE {
            let rows: Vec<AnyElement> = editor
                .colors
                .iter()
                .filter(|(key, _)| keys.contains(key))
                .map(|(key, state)| {
                    let label = color_label(key, cx);
                    let hex = state.read(cx).value().map(|c| c.to_hex()).unwrap_or_default();
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_color(theme.muted_foreground)
                                        .child(hex),
                                )
                                .child(
                                    ColorPicker::new(state)
                                        .small()
                                        .accessibility_label(label.clone())
                                        .access_key(label)
                                        .minor(),
                                ),
                        )
                        .into_any_element()
                })
                .collect();
            let id: &'static str = match *group {
                "theme-group-base" => "theme-colors-base",
                "theme-group-sidebar" => "theme-colors-sidebar",
                "theme-group-list" => "theme-colors-list",
                "theme-group-status" => "theme-colors-status",
                _ => "theme-colors-avatars",
            };
            cards.push(
                settings_card(id, t(cx, group), None, div().flex().flex_col().gap_2().children(rows), cx)
                    .into_any_element(),
            );
        }
        let path = themes::library(cx).path(&editor.id);
        let file_hint = match &path {
            Some(path) => t_args(cx, "theme-file-hint", &[("path", &path.display().to_string())]),
            None => t(cx, "theme-file-hint-memory"),
        };
        let export_id = editor.id.clone();
        let file = div()
            .flex()
            .gap_2()
            .when_some(path, |el, path| {
                el.child(
                    Button::new("theme-open-file")
                        .icon(Icon::new(IconName::FileBraces))
                        .label(t(cx, "theme-open-file"))
                        .on_click(move |_, _, cx| Self::open_path(path.clone(), cx))
                        .access_key(t(cx, "theme-open-file")),
                )
                .child(
                    Button::new("theme-reload")
                        .icon(Icon::new(IconName::RefreshCw))
                        .label(t(cx, "theme-reload"))
                        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)))
                        .access_key(t(cx, "theme-reload")),
                )
            })
            .child(
                Button::new("theme-editor-export")
                    .icon(Icon::new(IconName::FileDown))
                    .label(t(cx, "theme-export"))
                    .on_click(cx.listener(move |this, _, _, cx| this.export(export_id.clone(), cx)))
                    .access_key(t(cx, "theme-export")),
            );
        cards.push(
            settings_card("theme-editor-file", t(cx, "theme-file-card"), Some(file_hint), file, cx).into_any_element(),
        );
        let title = t_args(cx, "theme-editor-title", &[("name", entry.name())]);
        settings_page(&editor.scroll, "theme-editor", title.clone(), title, Some(t(cx, "theme-editor-hint")), cards, cx)
    }
}

impl Default for ThemesView {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for ThemesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.editor {
            Some(editor) => self.render_editor(editor, cx),
            None => self.render_gallery(cx),
        }
    }
}
