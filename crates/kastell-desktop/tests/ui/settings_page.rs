//! The general settings on one page: the menu leads to a section and marks
//! the one being read.

use std::time::Duration;

use gpui_kit::{App, ScrollDelta, SharedString, point};
use kastell_desktop::default_mail::{self, DefaultMail, MailPrograms, Problem, Request, Status};
use kastell_desktop::main_window::SettingsPage;
use kastell_desktop::settings_file::SettingsFile;
use kastell_desktop::text_size::{TextSize, set_text_size};
use kastell_desktop::themes::ThemeLibrary;

use super::*;

/// The sections from top to bottom, with their entry in the menu.
const SECTIONS: [(SettingsPage, &str, &str); 7] = [
    (SettingsPage::Appearance, "appearance-page", "settings-nav-appearance"),
    (SettingsPage::Themes, "themes-page", "settings-nav-themes"),
    (SettingsPage::Language, "language-page", "settings-nav-language"),
    (SettingsPage::Window, "window-settings-page", "settings-nav-window"),
    (SettingsPage::Shortcuts, "shortcuts-page", "settings-nav-shortcuts"),
    (SettingsPage::DefaultMail, "default-mail-page", "settings-nav-default-mail"),
    (SettingsPage::About, "about-page", "settings-nav-about"),
];

struct System;

impl MailPrograms for System {
    fn status(&self) -> Status {
        Status::Other
    }

    fn request(&self) -> Result<Request, Problem> {
        Ok(Request::Done)
    }
}

struct Page {
    _themes: tempfile::TempDir,
    window: WindowHandle<Root>,
    main: Entity<MainWindow>,
}

impl Page {
    /// Opens the settings the way the gear does.
    fn open(cx: &mut TestAppContext, height: f32) -> Self {
        let (window, main) = open_main_window_sized(cx, AppState::in_memory(), size(px(1280.), px(height)));
        // The answers come from the core's threads.
        cx.executor().allow_parking();
        let themes = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            let file = SettingsFile::open(themes.path().join("settings.json"));
            cx.set_global(ThemeLibrary::load(themes.path().join("themes"), &file));
            cx.set_global(DefaultMail::new(std::sync::Arc::new(System)));
        });
        let page = Self { _themes: themes, window, main };
        page.in_window(cx, |window, cx| page.main.update(cx, |main, cx| main.open_settings(window, cx)));
        wait_until(cx, |cx| cx.update(|cx| default_mail::status(cx)) == Status::Other);
        page
    }

    fn in_window<T>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> T) -> T {
        let result = cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        });
        cx.run_until_parked();
        // What the frame found out shows in the next one.
        cx.update_window(self.window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
        cx.run_until_parked();
        result.unwrap()
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.in_window(cx, |window, cx| window.click(id, cx));
    }

    fn press(&self, cx: &mut TestAppContext, key: &str) {
        self.in_window(cx, |window, cx| window.press(key, cx));
    }

    fn scroll(&self, cx: &mut TestAppContext, by: f32) {
        let by = ScrollDelta::Pixels(point(px(0.), px(-by)));
        self.in_window(cx, |window, cx| window.scroll("general-settings", by, cx));
    }

    /// How far below the top of the page something is.
    fn top(&self, cx: &mut TestAppContext, id: &str) -> f32 {
        let id = SharedString::from(id.to_owned());
        self.in_window(cx, |window, _| {
            f32::from(window.find(id).bounds().top() - window.find("general-settings").bounds().top())
        })
    }

    /// The marked entries of the menu.
    fn marked(&self, cx: &mut TestAppContext) -> Vec<SettingsPage> {
        let marked = self.in_window(cx, |window, _| {
            let marked = SECTIONS.iter().filter(|(_, _, entry)| window.find(*entry).selected() == Some(true));
            marked.map(|(page, ..)| *page).collect::<Vec<_>>()
        });
        assert_eq!(cx.update(|cx| self.main.read(cx).settings_page()), marked.first().copied());
        marked
    }

    fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        self.in_window(cx, |window, _| window.try_find(id).is_some_and(|found| found.visible()))
    }
}

/// Every entry leads to its heading and is marked, the last ones too, which
/// cannot get to the top.
#[gpui_kit::test]
fn the_menu_leads_to_every_section(cx: &mut TestAppContext) {
    without_motion(cx);
    let page = Page::open(cx, 700.);
    assert_eq!(page.marked(cx), [SettingsPage::Appearance]);
    for (section, id, entry) in SECTIONS.into_iter().chain(SECTIONS.into_iter().rev()) {
        page.click(cx, entry);
        assert_eq!(page.marked(cx), [section]);
        let top = page.top(cx, id);
        let last = matches!(section, SettingsPage::DefaultMail | SettingsPage::About | SettingsPage::Shortcuts);
        assert!((0.0..60.).contains(&top) || (last && (0.0..600.).contains(&top)), "{id} is at {top}");
    }
}

/// The mark follows the wheel through all sections, and to the last one at
/// the very end.
#[gpui_kit::test]
fn the_mark_follows_the_page(cx: &mut TestAppContext) {
    without_motion(cx);
    let page = Page::open(cx, 900.);
    let mut seen = vec![SettingsPage::Appearance];
    for _ in 0..70 {
        page.scroll(cx, 80.);
        let marked = page.marked(cx);
        assert_eq!(marked.len(), 1);
        if seen.last() != marked.last() {
            seen.extend(marked);
        }
    }
    let order: Vec<_> = SECTIONS.iter().map(|(page, ..)| *page).collect();
    let mut expected = order.iter();
    assert!(seen.iter().all(|page| expected.any(|own| own == page)), "in the order of the page: {seen:?}");
    assert_eq!(seen.last(), Some(&SettingsPage::About));
    assert!(seen.len() >= 6, "{seen:?}");
    page.scroll(cx, -100_000.);
    assert_eq!(page.marked(cx), [SettingsPage::Appearance]);
    // A chosen entry stays marked until the user scrolls away from it.
    page.click(cx, "settings-nav-default-mail");
    assert_eq!(page.marked(cx), [SettingsPage::DefaultMail]);
    page.scroll(cx, 5_000.);
    page.scroll(cx, -5_000.);
    page.scroll(cx, -100_000.);
    assert_eq!(page.marked(cx), [SettingsPage::Appearance]);
}

/// The page glides to the section, and a turn of the wheel ends that.
#[gpui_kit::test]
fn a_click_shows_the_way(cx: &mut TestAppContext) {
    let page = Page::open(cx, 700.);
    let start = page.top(cx, "language-page");
    page.click(cx, "settings-nav-language");
    assert_eq!(page.marked(cx), [SettingsPage::Language], "at once");
    cx.executor().advance_clock(Duration::from_millis(110));
    let half = page.top(cx, "language-page");
    assert!(half < start - 100. && half > 100., "{start}, then {half}");
    cx.executor().advance_clock(Duration::from_millis(200));
    assert!((0.0..60.).contains(&page.top(cx, "language-page")));

    page.click(cx, "settings-nav-appearance");
    cx.executor().advance_clock(Duration::from_millis(110));
    page.scroll(cx, 20.);
    let stopped = page.top(cx, "language-page");
    cx.executor().advance_clock(Duration::from_millis(500));
    assert_eq!(page.top(cx, "language-page"), stopped);
}

/// Another text size or window keeps the section on screen.
#[gpui_kit::test]
fn the_section_stays_when_sizes_change(cx: &mut TestAppContext) {
    without_motion(cx);
    let page = Page::open(cx, 700.);
    for scrolled in [false, true] {
        page.click(cx, "settings-nav-window");
        if scrolled {
            page.scroll(cx, 40.);
        }
        let before = page.top(cx, "window-settings-page");
        for size in [TextSize::Large, TextSize::Small, TextSize::Medium] {
            page.in_window(cx, |window, cx| set_text_size(size, window, cx));
            let top = page.top(cx, "window-settings-page");
            assert!((top - before).abs() < 25., "{size:?}: from {before} to {top}");
            assert_eq!(page.marked(cx), [SettingsPage::Window]);
        }
        for width in [800., 1280.] {
            cx.simulate_window_resize(page.window.into(), size(px(width), px(700.)));
            let top = page.top(cx, "window-settings-page");
            assert!((top - before).abs() < 25., "{width} wide: from {before} to {top}");
            assert_eq!(page.marked(cx), [SettingsPage::Window]);
        }
    }
}

/// The theme editor and the list of shortcuts take the page's place, and the
/// way back leads to where the user was.
#[gpui_kit::test]
fn long_parts_have_a_way_back(cx: &mut TestAppContext) {
    without_motion(cx);
    let page = Page::open(cx, 700.);
    let close = if cfg!(target_os = "macos") { "cmd-w" } else { "ctrl-w" };
    for (entry, open, detail, back) in [
        ("settings-nav-themes", "theme-edit-kastell-dark", "theme-editor", "theme-editor-done"),
        ("settings-nav-shortcuts", "shortcuts-open-list", "shortcut-list-page", "shortcuts-done"),
    ] {
        for by_key in [false, true] {
            page.click(cx, entry);
            page.scroll(cx, 30.);
            let marked = page.marked(cx);
            let before = page.top(cx, open);
            page.click(cx, open);
            assert!(page.shows(cx, detail), "{detail}");
            assert!(!page.shows(cx, "general-settings"));
            assert_eq!(page.marked(cx), marked);
            if by_key {
                page.press(cx, close)
            } else {
                page.click(cx, back)
            }
            assert!(!page.shows(cx, detail), "{detail}, by key: {by_key}");
            let after = page.top(cx, open);
            assert!((after - before).abs() < 2., "{detail}: from {before} to {after}, by key: {by_key}");
            assert_eq!(page.marked(cx), marked);
        }
        // The menu leads out of it, too.
        page.click(cx, entry);
        page.click(cx, open);
        page.click(cx, "settings-nav-language");
        assert!(page.shows(cx, "general-settings"));
        assert_eq!(page.marked(cx), [SettingsPage::Language]);
    }
    page.press(cx, close);
    assert!(
        cx.update(|cx| page.main.read(cx).settings_page()).is_none(),
        "from the page itself, it closes the settings"
    );
}

/// Every way into the settings ends at its section.
#[gpui_kit::test]
fn ways_into_the_settings_find_their_section(cx: &mut TestAppContext) {
    let page = Page::open(cx, 700.);
    for (section, id, _) in SECTIONS.into_iter().rev() {
        page.click(cx, "nav-mail");
        page.in_window(cx, |window, cx| page.main.update(cx, |main, cx| main.show_settings(section, window, cx)));
        assert_eq!(page.marked(cx), [section]);
        assert!((0.0..600.).contains(&page.top(cx, id)), "{id} is there without a way to it");
    }
    page.click(cx, "nav-mail");
    page.click(cx, "nav-settings");
    assert_eq!(page.marked(cx), [SettingsPage::Appearance], "the gear opens the top");
}

/// With the keyboard alone: Enter on an entry goes on in its section, Tab
/// reaches the controls, and each one scrolls into view.
#[gpui_kit::test]
fn the_keyboard_reaches_everything(cx: &mut TestAppContext) {
    without_motion(cx);
    let page = Page::open(cx, 700.);
    page.click(cx, "settings-nav-window");
    page.press(cx, "tab");
    page.press(cx, "space");
    let settings = cx.update(|cx| kastell_desktop::closing::close_behavior(cx));
    assert_eq!(settings.as_str(), "ask", "the first control of the section has the keyboard");

    page.click(cx, "settings-nav-language");
    let before = page.top(cx, "language-page");
    for _ in 0..9 {
        page.press(cx, "tab");
    }
    let after = page.top(cx, "language-page");
    assert!(after < before, "it scrolled along: {before}, {after}");
    page.press(cx, "pagedown");
    assert!(page.top(cx, "language-page") < after - 300.);
    page.press(cx, "pageup");
    assert!((page.top(cx, "language-page") - after).abs() < 2.);

    page.click(cx, "settings-nav-language");
    page.press(cx, "end");
    assert_eq!(page.marked(cx), [SettingsPage::About]);
    page.press(cx, "home");
    assert_eq!(page.marked(cx), [SettingsPage::Appearance]);
}

/// In a low window the menu scrolls along with its mark.
#[gpui_kit::test]
fn the_marked_entry_stays_in_sight(cx: &mut TestAppContext) {
    without_motion(cx);
    let page = Page::open(cx, 300.);
    assert!(!page.shows(cx, "settings-nav-about"));
    page.scroll(cx, 100_000.);
    assert_eq!(page.marked(cx), [SettingsPage::About]);
    assert!(page.shows(cx, "settings-nav-about"));
    page.scroll(cx, -100_000.);
    assert!(page.shows(cx, "settings-nav-appearance"));
}
