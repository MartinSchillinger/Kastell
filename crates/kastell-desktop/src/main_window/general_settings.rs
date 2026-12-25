//! The general settings: all of them on one page, one section below the
//! other. The menu leads to a section and marks the one being read.
//!
//! Two parts are too long for that page and take its place while they are
//! open: the editor for a theme and the list of all keyboard shortcuts.

use super::settings::SettingsPart;
use super::*;
use crate::page_scroll::{PageEvent, part_sections};
use crate::shortcut_settings::ShortcutsDone;

impl SettingsPage {
    /// The sections of the general page from top to bottom.
    pub(super) fn general(cx: &App) -> Vec<SettingsPart> {
        let part = |page, id, icon, name| SettingsPart { page, id, icon, name };
        let default_mail = crate::default_mail::is_offered(cx).then(|| {
            part(SettingsPage::DefaultMail, "settings-nav-default-mail", IconName::MailCheck, "default-mail-title")
        });
        let before = [
            part(SettingsPage::Appearance, "settings-nav-appearance", IconName::Palette, "appearance-label"),
            part(SettingsPage::Themes, "settings-nav-themes", IconName::SwatchBook, "themes-title"),
            part(SettingsPage::Language, "settings-nav-language", IconName::Languages, "language-title"),
            part(SettingsPage::Window, "settings-nav-window", IconName::Bell, "window-settings-title"),
            part(SettingsPage::Shortcuts, "settings-nav-shortcuts", IconName::Keyboard, "shortcuts-title"),
        ];
        let about = part(SettingsPage::About, "settings-nav-about", IconName::Info, "about-title");
        before.into_iter().chain(default_mail).chain([about]).collect()
    }

    pub(super) fn is_general(self) -> bool {
        !matches!(self, SettingsPage::Account(..))
    }
}

impl MainWindow {
    /// Brings a section of the general page into view.
    pub(super) fn show_general_section(&mut self, page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings_detail(cx);
        if self.themes.is_none() {
            let themes = cx.new(|_| ThemesView::new());
            let editing = cx.observe_in(&themes, window, |this, themes, window, cx| {
                let editing = themes.read(cx).editing().is_some();
                if std::mem::replace(&mut this.edits_theme, editing) && !editing {
                    this.focus_settings_section(SettingsPage::Themes, window, cx);
                }
                cx.notify();
            });
            self.themes = Some((themes, editing));
        }
        // From elsewhere the page opens where it was asked for; on the page
        // the user sees the way.
        let on_page = self.settings_page.is_some_and(SettingsPage::is_general);
        self.general_scroll.go_to(page, on_page, cx);
    }

    /// The keyboard goes on in a section, at its first control.
    pub(super) fn focus_settings_section(&self, page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) {
        match (self.settings_page, page) {
            (Some(SettingsPage::Account(shown, _)), SettingsPage::Account(id, section)) if shown == id => {
                if let Some(view) = self.account_settings(id).cloned() {
                    view.update(cx, |view, cx| view.focus_section(section, window, cx));
                }
            }
            (Some(shown), page) if shown.is_general() && page.is_general() => {
                let handle = self.general_scroll.focus_handle(page, cx);
                window.focus(&handle, cx);
            }
            _ => {}
        }
    }

    /// Opens the settings with the list of all commands and their shortcuts.
    pub fn show_shortcut_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings(SettingsPage::Shortcuts, window, cx);
        self.open_shortcut_list(window, cx);
    }

    fn open_shortcut_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let list = cx.new(ShortcutsView::new);
        let done = cx.subscribe_in(&list, window, |this, _, _: &ShortcutsDone, window, cx| {
            this.close_settings_detail(cx);
            this.focus_settings_section(SettingsPage::Shortcuts, window, cx);
        });
        self.shortcuts = Some((list, done));
        cx.notify();
    }

    /// Goes back from the theme editor or the list of shortcuts to the page,
    /// which is where the user left it. Says whether one was open.
    pub(super) fn close_settings_detail(&mut self, cx: &mut Context<Self>) -> bool {
        let list = self.shortcuts.take().is_some();
        let themes = self.themes.as_ref().map(|(view, _)| view).filter(|view| view.read(cx).editing().is_some());
        if let Some(themes) = themes.cloned() {
            themes.update(cx, |view, cx| view.close_editor(cx));
            return true;
        }
        if list {
            cx.notify();
        }
        list
    }

    pub(super) fn render_general_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some((list, _)) = &self.shortcuts {
            return list.clone().into_any_element();
        }
        if let Some((themes, _)) = self.themes.as_ref().filter(|(view, _)| view.read(cx).editing().is_some()) {
            return themes.clone().into_any_element();
        }
        let mut sections = Vec::new();
        for SettingsPart { page, .. } in SettingsPage::general(cx) {
            let section = match page {
                SettingsPage::Appearance => Self::render_appearance_page(cx),
                SettingsPage::Themes => {
                    let Some((themes, _)) = &self.themes else { continue };
                    themes.clone().into_any_element()
                }
                SettingsPage::Language => crate::language_settings::render_page(cx),
                SettingsPage::Window => crate::closing::render_page(cx),
                SettingsPage::Shortcuts => Self::render_shortcuts_section(cx),
                SettingsPage::DefaultMail => crate::default_mail::render_page(cx),
                SettingsPage::About => self.render_about_page(cx),
                SettingsPage::Account(..) => continue,
            };
            sections.push((page, part_sections(sections.is_empty(), section, cx)));
        }
        let this = cx.weak_entity();
        let read = move |event, _: &mut Window, cx: &mut App| {
            if let PageEvent::Read(page) = event {
                this.update(cx, |this, cx| this.settings_section_read(page, cx)).ok(); // the window is gone
            }
        };
        self.general_scroll.render("general-settings", t(cx, "settings-general"), None, sections, read, cx)
    }

    /// The user scrolled to another section.
    pub(super) fn settings_section_read(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        let same_page = match (self.settings_page, page) {
            (Some(SettingsPage::Account(shown, _)), SettingsPage::Account(id, _)) => shown == id,
            (Some(shown), page) => shown.is_general() && page.is_general(),
            (None, _) => false,
        };
        // By now something else may be shown.
        if same_page && self.settings_page != Some(page) {
            self.settings_page = Some(page);
            self.menu_follows.set(true);
            cx.notify();
        }
    }

    fn render_shortcuts_section(cx: &mut Context<Self>) -> AnyElement {
        let button = Button::new("shortcuts-open-list")
            .icon(Icon::new(IconName::Keyboard))
            .label(t(cx, "shortcuts-change"))
            .on_click(cx.listener(|this, _, window, cx| this.open_shortcut_list(window, cx)))
            .access_key(t(cx, "shortcuts-change"));
        let card = settings_card(
            "shortcuts-settings",
            t(cx, "shortcuts-card"),
            Some(t(cx, "shortcuts-hint")),
            div().flex().child(button),
            cx,
        );
        settings_section("shortcuts-page", t(cx, "shortcuts-title"), None, vec![card.into_any_element()], cx)
    }

    /// Keeps the marked entry of the settings menu in sight while the mark
    /// follows the page.
    pub(super) fn menu_mark_keeper(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (follows, scroll) = (self.menu_follows.clone(), self.account_moves.settings_scroll.clone());
        let view = cx.entity_id();
        gpui_kit::canvas(
            move |entry, _, cx| {
                if !follows.replace(false) {
                    return;
                }
                let menu = scroll.bounds();
                let mut offset = scroll.offset();
                if entry.top() < menu.top() {
                    offset.y += menu.top() - entry.top();
                } else if entry.bottom() > menu.bottom() {
                    offset.y -= entry.bottom() - menu.bottom();
                } else {
                    return;
                }
                scroll.set_offset(offset);
                cx.defer(move |cx| cx.notify(view));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}
