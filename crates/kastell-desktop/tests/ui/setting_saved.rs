//! The notice that a change in the settings is saved, and taking it back.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::SharedString;
use gpui_kit::component::theme::{ThemeMode, try_parse_color};
use kastell_desktop::calendar_period::CalendarMode;
use kastell_desktop::calendar_settings::{CalendarSettings, calendar_settings, update_calendar_settings};
use kastell_desktop::closing::{WindowSettings, close_behavior, notification_actions};
use kastell_desktop::commands;
use kastell_desktop::language_settings::{LanguageChoice, LanguageSettings, language_choice, set_language};
use kastell_desktop::list_settings::{ListSettings, QuickAction, list_settings};
use kastell_desktop::logging::{self, LogSettings};
use kastell_desktop::notifications::Buttons;
use kastell_desktop::settings_file::{self, SettingsFile};
use kastell_desktop::shortcut_settings::ShortcutSettings;
use kastell_desktop::text_size::{TextSizeSetting, text_size};
use kastell_desktop::theme::{self, Appearance, AppearanceSetting, appearance};
use kastell_desktop::theme_settings::ThemesView;
use kastell_desktop::themes::{self, ThemeLibrary};

use super::contacts::offline_contacts;
use super::deleting::{delete, notice as deleted_notice, open_inbox, toasts, wait_for_notice};
use super::microsoft::microsoft;
use super::*;

const SAVED: &str = "Einstellungen gespeichert.";
const UNDONE: &str = "Änderung rückgängig gemacht.";
const CHANGED: &str = "Die Einstellung wurde inzwischen noch einmal geändert. Sie bleibt, wie sie ist.";
const UNDO_KEYS: &str = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };

type Shown = Option<(String, bool)>;

pub fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(SharedString::from(id.to_owned()), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn press(cx: &mut TestAppContext, window: WindowHandle<Root>, keys: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(keys, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

/// What the notice says, and whether it has a button.
pub fn notice(cx: &mut TestAppContext, window: WindowHandle<Root>) -> Shown {
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let text = window.try_find("setting-notice")?.label().unwrap_or_default().to_owned();
        Some((text, window.try_find("undo-setting").is_some()))
    })
    .unwrap()
}

pub fn says(text: &str, button: bool) -> Shown {
    Some((text.to_owned(), button))
}

/// The settings in a window tall enough for every page, with a folder of
/// their own.
struct Settings {
    dir: tempfile::TempDir,
    window: WindowHandle<Root>,
    main: Entity<MainWindow>,
}

impl Settings {
    fn open(cx: &mut TestAppContext, page: &str) -> Self {
        Self::open_with(cx, page, AppState::in_memory())
    }

    fn open_with(cx: &mut TestAppContext, page: &str, state: AppState) -> Self {
        without_motion(cx);
        let dir = tempfile::tempdir().unwrap();
        let (window, main) = open_main_window_sized(cx, state, size(px(1280.), px(3000.)));
        cx.update(|cx| {
            let file = SettingsFile::open(dir.path().join("settings.json"));
            cx.set_global(ThemeLibrary::load(dir.path().join("themes"), &file));
            cx.set_global(file);
        });
        let settings = Self { dir, window, main };
        settings.click(cx, "nav-settings");
        settings.click(cx, page);
        settings
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("settings.json")
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        click(cx, self.window, id);
    }

    fn undo(&self, cx: &mut TestAppContext) {
        self.click(cx, "undo-setting");
    }

    fn notice(&self, cx: &mut TestAppContext) -> Shown {
        notice(cx, self.window)
    }

    fn set_appearance(&self, cx: &mut TestAppContext, appearance: Appearance) {
        let set = |_, window: &mut Window, cx: &mut _| theme::set_appearance(appearance, window, cx);
        assert!(cx.update_window(self.window.into(), set).unwrap());
    }

    fn themes(&self, cx: &mut TestAppContext) -> Entity<ThemesView> {
        cx.update(|cx| self.main.read(cx).themes_view().unwrap().clone())
    }

    /// What one step of dragging in the color picker does.
    fn color(&self, cx: &mut TestAppContext, key: &str, color: &str) {
        let themes = self.themes(cx);
        cx.update_window(self.window.into(), |_, window, cx| {
            themes.update(cx, |view, cx| {
                let id = view.editing().unwrap().clone();
                view.set_color(&id, key, try_parse_color(color).unwrap(), window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
    }

    /// Opens the editor with a copy of Monokai, whose notice is gone.
    fn edit_copy(cx: &mut TestAppContext) -> Self {
        let settings = Self::open(cx, "settings-nav-themes");
        settings.set_appearance(cx, Appearance::Dark);
        settings.click(cx, "theme-edit-monokai");
        assert_eq!(settings.notice(cx), says(SAVED, true));
        cx.executor().advance_clock(Duration::from_secs(11));
        assert_eq!(settings.notice(cx), None);
        settings
    }
}

fn theme_file(settings: &Settings, id: &str) -> Option<String> {
    std::fs::read_to_string(settings.dir.path().join(format!("themes/{id}.json"))).ok()
}

/// What Kastell uses and what is on disk, for every setting that applies at
/// once.
fn everything(cx: &mut TestAppContext, settings: &Settings) -> [String; 2] {
    let file = SettingsFile::open(settings.path());
    let saved = (
        file.load::<AppearanceSetting>().appearance,
        file.load::<TextSizeSetting>().size,
        file.load::<ListSettings>().quick_actions,
        file.load::<CalendarSettings>().tinted_editor,
        file.load::<WindowSettings>().close,
        file.load::<WindowSettings>().notification_actions,
        file.load::<LogSettings>().verbose,
        file.load::<LanguageSettings>().choice,
        file.load::<ShortcutSettings>(),
    );
    cx.update(|cx| {
        let used = (
            appearance(cx),
            text_size(cx),
            list_settings(cx).quick_actions,
            calendar_settings(cx).tinted_editor,
            close_behavior(cx),
            notification_actions(cx),
            logging::verbose(cx),
            language_choice(cx),
            settings_file::get::<ShortcutSettings>(cx),
        );
        [format!("{used:?}"), format!("{saved:?}")]
    })
}

/// Every setting that applies at once says that it is saved, and "Undo"
/// brings back what was there, in Kastell and on disk.
#[gpui_kit::test]
fn every_setting_says_that_it_is_saved_and_can_be_undone(cx: &mut TestAppContext) {
    let settings = Settings::open(cx, "settings-nav-appearance");
    cx.update(|cx| {
        cx.set_global(Buttons::Shown);
        assert!(set_language(LanguageChoice::parse("de"), cx));
    });
    for (page, control) in [
        ("appearance", "appearance-option-dark"),
        ("appearance", "text-size-large"),
        ("appearance", "quick-action-option-reply"),
        ("appearance", "event-dialog-tinted"),
        ("window", "close-option-quit"),
        ("window", "notify-action-archive"),
        ("about", "log-verbose"),
    ] {
        settings.click(cx, &format!("settings-nav-{page}"));
        let before = everything(cx, &settings);
        settings.click(cx, control);
        let after = everything(cx, &settings);
        assert!(before[0] != after[0] && before[1] != after[1], "{control} changes something: {after:?}");
        assert_eq!(settings.notice(cx), says(SAVED, true), "{control}");
        settings.undo(cx);
        assert_eq!(everything(cx, &settings), before, "{control}");
        assert_eq!(settings.notice(cx), says(UNDONE, false), "{control}");
    }
    // It goes away by itself.
    cx.executor().advance_clock(Duration::from_secs(6));
    assert_eq!(settings.notice(cx), None);
    settings.click(cx, "log-verbose");
    cx.executor().advance_clock(Duration::from_secs(9));
    assert_eq!(settings.notice(cx), says(SAVED, true));
    cx.executor().advance_clock(Duration::from_secs(2));
    assert_eq!(settings.notice(cx), None);
}

/// The notice speaks the new language, and after "Undo" the old one again.
#[gpui_kit::test]
fn the_language_can_be_undone(cx: &mut TestAppContext) {
    let settings = Settings::open(cx, "settings-nav-language");
    cx.update(|cx| set_language(LanguageChoice::parse("de"), cx));
    settings.click(cx, "language-option-en");
    assert_eq!(settings.notice(cx), says("Settings saved.", true));
    settings.undo(cx);
    assert_eq!(settings.notice(cx), says(UNDONE, false));
    assert_eq!(cx.update(|cx| cx.global::<I18n>().language().to_owned()), "de");
    assert_eq!(SettingsFile::open(settings.path()).load::<LanguageSettings>().choice.as_str(), "de");
}

/// Nothing is confirmed that did not happen: a choice that is chosen already,
/// and one that could not be saved.
#[gpui_kit::test]
fn says_nothing_about_what_is_not_saved(cx: &mut TestAppContext) {
    let settings = Settings::open(cx, "settings-nav-appearance");
    settings.click(cx, "appearance-option-system");
    settings.click(cx, "text-size-medium");
    settings.click(cx, "settings-nav-themes");
    settings.click(cx, "theme-kastell-dark");
    assert_eq!(settings.notice(cx), None);

    settings.click(cx, "settings-nav-appearance");
    settings.click(cx, "text-size-large");
    assert_eq!(settings.notice(cx), says(SAVED, true));
    // A folder is in the way of the file.
    std::fs::remove_file(settings.path()).unwrap();
    std::fs::create_dir(settings.path()).unwrap();
    settings.click(cx, "event-dialog-tinted");
    assert_eq!(toasts(cx, settings.window), 1, "only the error");
    assert_eq!(settings.notice(cx), None, "undoing would take back the change before");
    settings.click(cx, "settings-nav-themes");
    settings.click(cx, "theme-monokai");
    assert_eq!(toasts(cx, settings.window), 2);
    assert_eq!(settings.notice(cx), None);
}

/// "Undo" takes back the last change only. Trying several choices of one
/// control in a row is one change.
#[gpui_kit::test]
fn undo_takes_back_the_last_change(cx: &mut TestAppContext) {
    let settings = Settings::open(cx, "settings-nav-appearance");
    settings.click(cx, "text-size-large");
    settings.click(cx, "appearance-option-dark");
    settings.click(cx, "appearance-option-light");
    settings.undo(cx);
    cx.update(|cx| {
        assert_eq!(appearance(cx), Appearance::System);
        assert_eq!(text_size(cx).as_str(), "large");
    });
    // Back where it was: there is nothing to undo.
    settings.click(cx, "quick-action-option-reply");
    settings.click(cx, "quick-action-option-reply");
    assert_eq!(settings.notice(cx), says(SAVED, false));
    // Two boxes of one card are two changes.
    settings.click(cx, "quick-action-option-reply");
    settings.click(cx, "quick-action-option-archive");
    settings.undo(cx);
    cx.update(|cx| {
        let actions = list_settings(cx).quick_actions;
        assert!(actions.contains(QuickAction::Reply) && !actions.contains(QuickAction::Archive));
    });
}

/// What was changed again meanwhile stays, in this window or by another
/// Kastell. Other choices in the same group are none of its business.
#[gpui_kit::test]
fn undo_leaves_newer_changes_alone(cx: &mut TestAppContext) {
    let settings = Settings::open(cx, "settings-nav-appearance");
    settings.click(cx, "appearance-option-dark");
    settings.set_appearance(cx, Appearance::Light);
    settings.undo(cx);
    assert_eq!(settings.notice(cx), says(CHANGED, false));
    assert_eq!(cx.update(|cx| appearance(cx)), Appearance::Light);

    settings.click(cx, "text-size-large");
    let text = std::fs::read_to_string(settings.path()).unwrap().replace("large", "small");
    std::fs::write(settings.path(), text).unwrap();
    settings.undo(cx);
    assert_eq!(settings.notice(cx), says(CHANGED, false));
    assert_eq!(SettingsFile::open(settings.path()).load::<TextSizeSetting>().size.as_str(), "small");

    settings.click(cx, "event-dialog-tinted");
    cx.update(|cx| update_calendar_settings(cx, |settings| settings.mode = CalendarMode::Year));
    settings.undo(cx);
    assert_eq!(settings.notice(cx), says(UNDONE, false));
    let saved = SettingsFile::open(settings.path()).load::<CalendarSettings>();
    assert_eq!((saved.mode, saved.tinted_editor), (CalendarMode::Year, false));
}

/// Choices made while working say nothing.
#[gpui_kit::test]
fn choices_outside_the_settings_are_silent(cx: &mut TestAppContext) {
    let settings = Settings::open(cx, "settings-nav-appearance");
    settings.set_appearance(cx, Appearance::Dark);
    cx.update(|cx| update_calendar_settings(cx, |settings| settings.mode = CalendarMode::Year));
    assert_eq!(settings.notice(cx), None);
}

/// Ctrl+Z takes back what was last, but in a text field it belongs to the
/// text.
#[gpui_kit::test]
fn undo_works_by_key(cx: &mut TestAppContext) {
    let settings = Settings::edit_copy(cx);
    settings.click(cx, "theme-mode-light");
    assert_eq!(settings.notice(cx), says(SAVED, true));
    settings.click(cx, "theme-name");
    press(cx, settings.window, UNDO_KEYS);
    assert_eq!(settings.notice(cx), says(SAVED, true));

    settings.click(cx, "settings-nav-appearance");
    settings.click(cx, "text-size-large");
    press(cx, settings.window, UNDO_KEYS);
    assert_eq!(settings.notice(cx), says(UNDONE, false));
    assert_eq!(cx.update(|cx| text_size(cx).as_str()), "medium");
    let problems = cx
        .update_window(settings.window.into(), |_, window, cx| {
            window.click("text-size-large", cx);
            window.render_frame(cx);
            content_accessibility_problems(window, "saved")
        })
        .unwrap();
    assert_eq!(problems, Vec::<String>::new());
}

/// "Undo" in the notice has an access key like every other button.
#[gpui_kit::test]
fn undo_works_by_access_key(cx: &mut TestAppContext) {
    let settings = Settings::open(cx, "settings-nav-appearance");
    settings.click(cx, "text-size-large");
    assert_eq!(settings.notice(cx), says(SAVED, true));
    super::access_keys::alt(cx, settings.window);
    assert_eq!(super::shortcuts::label(cx, settings.window, "access-key-R").as_deref(), Some("R: Rückgängig"));
    super::access_keys::type_keys(cx, settings.window, "r");
    assert_eq!(settings.notice(cx), says(UNDONE, false));
    assert_eq!(cx.update(|cx| text_size(cx).as_str()), "medium");
}

/// A notice about deleted mail stays while a setting is changed, and Ctrl+Z
/// takes back one after the other, the last one first.
#[gpui_kit::test]
fn deleted_mail_can_still_be_brought_back(cx: &mut TestAppContext) {
    let (state, account, _mailbox, _server) = microsoft(&["first", "second"]);
    let (window, _main) = open_inbox(cx, &state, &account, 2);
    delete(cx, window, "first");
    wait_for_notice(cx, window, "E-Mail gelöscht.", true);
    click(cx, window, "nav-settings");
    click(cx, window, "appearance-option-dark");
    assert_eq!(notice(cx, window), says(SAVED, true));
    assert_eq!(deleted_notice(cx, window), says("E-Mail gelöscht.", true));
    press(cx, window, UNDO_KEYS);
    assert_eq!(cx.update(|cx| appearance(cx)), Appearance::System);
    assert_eq!(deleted_notice(cx, window), says("E-Mail gelöscht.", true));
    press(cx, window, UNDO_KEYS);
    wait_for_notice(cx, window, "E-Mail wiederhergestellt.", false);
}

/// A picked theme goes back together with the mode that moved along.
#[gpui_kit::test]
fn picking_a_theme_can_be_undone(cx: &mut TestAppContext) {
    let settings = Settings::open(cx, "settings-nav-themes");
    settings.set_appearance(cx, Appearance::Dark);
    let picked = |cx: &mut TestAppContext, mode| cx.update(|cx| themes::library(cx).active(mode).id.to_string());
    settings.click(cx, "theme-github-light");
    assert_eq!(cx.update(|cx| appearance(cx)), Appearance::Light);
    assert_eq!(settings.notice(cx), says(SAVED, true));
    settings.undo(cx);
    assert_eq!(settings.notice(cx), says(UNDONE, false));
    assert_eq!(cx.update(|cx| appearance(cx)), Appearance::Dark);
    assert_eq!(picked(cx, ThemeMode::Light), themes::DEFAULT_LIGHT);
    let reopened = ThemeLibrary::load(settings.dir.path().join("themes"), &SettingsFile::open(settings.path()));
    assert_eq!(reopened.active(ThemeMode::Light).id, themes::DEFAULT_LIGHT);

    // The system decides about the mode: the notice says when it will show.
    settings.set_appearance(cx, Appearance::System);
    settings.click(cx, "theme-monokai");
    let text = "Monokai ist jetzt das Theme für den dunklen Modus. Es erscheint, sobald Kastell dunkel ist.";
    assert_eq!(settings.notice(cx), says(text, true));
    assert_eq!(toasts(cx, settings.window), 0, "one message is enough");
    settings.undo(cx);
    assert_eq!(picked(cx, ThemeMode::Dark), themes::DEFAULT_DARK);
}

/// Customizing makes a copy; undoing takes it away again, but not once it
/// was edited.
#[gpui_kit::test]
fn a_copied_theme_can_be_undone(cx: &mut TestAppContext) {
    let settings = Settings::open(cx, "settings-nav-themes");
    settings.set_appearance(cx, Appearance::Dark);
    settings.click(cx, "theme-edit-monokai");
    assert!(theme_file(&settings, "monokai-angepasst").is_some());
    settings.undo(cx);
    assert_eq!(settings.notice(cx), says(UNDONE, false));
    assert_eq!(theme_file(&settings, "monokai-angepasst"), None);
    assert_eq!(settings.themes(cx).read_with(cx, |view, _| view.editing().cloned()), None);
    assert_eq!(cx.update(|cx| themes::library(cx).active(ThemeMode::Dark).id.to_string()), themes::DEFAULT_DARK);

    settings.click(cx, "theme-edit-monokai");
    let edited = theme_file(&settings, "monokai-angepasst").unwrap().replace("#272822", "#000000");
    std::fs::write(settings.dir.path().join("themes/monokai-angepasst.json"), &edited).unwrap();
    settings.undo(cx);
    assert_eq!(settings.notice(cx), says(CHANGED, false));
    assert_eq!(theme_file(&settings, "monokai-angepasst"), Some(edited));

    // Deleting asks first, and is for good.
    settings.click(cx, "theme-editor-done");
    settings.click(cx, "theme-remove-monokai-angepasst");
    settings.click(cx, "theme-remove-monokai-angepasst");
    assert_eq!(settings.notice(cx), says(SAVED, false));
}

/// Dragging a color saves every step, but is one change.
#[gpui_kit::test]
fn dragging_a_color_is_one_change(cx: &mut TestAppContext) {
    let settings = Settings::edit_copy(cx);
    let before = theme_file(&settings, "monokai-angepasst");
    for color in ["#101010", "#202020", "#303030"] {
        settings.color(cx, "background", color);
        cx.executor().advance_clock(Duration::from_millis(300));
        assert_eq!(settings.notice(cx), None, "still dragging");
    }
    cx.executor().advance_clock(Duration::from_secs(1));
    assert_eq!(settings.notice(cx), says(SAVED, true));
    // Once more, and undone before the pause is over.
    settings.color(cx, "background", "#404040");
    settings.undo(cx);
    assert_eq!(settings.notice(cx), says(UNDONE, false));
    assert_eq!(theme_file(&settings, "monokai-angepasst"), before);
    assert!(settings.themes(cx).read_with(cx, |view, _| view.editing().is_some()), "the editor stays open");
    cx.update(|cx| {
        use gpui_kit::component::ActiveTheme;
        assert_eq!(cx.theme().background, try_parse_color("#272822").unwrap());
    });

    // Another color is another change.
    settings.color(cx, "background", "#101010");
    settings.color(cx, "foreground", "#eeeeee");
    cx.executor().advance_clock(Duration::from_secs(1));
    settings.undo(cx);
    let after = theme_file(&settings, "monokai-angepasst").unwrap();
    assert!(after.contains("#101010") && !after.contains("#eeeeee"), "{after}");
}

/// A theme becomes a light one, and a dark one again.
#[gpui_kit::test]
fn the_mode_of_a_theme_can_be_undone(cx: &mut TestAppContext) {
    let settings = Settings::edit_copy(cx);
    settings.click(cx, "theme-mode-light");
    assert_eq!(settings.notice(cx), says(SAVED, true));
    cx.update(|cx| assert_eq!(themes::library(cx).active(ThemeMode::Light).id, "monokai-angepasst"));
    settings.undo(cx);
    cx.update(|cx| {
        assert_eq!(appearance(cx), Appearance::Dark);
        assert_eq!(themes::library(cx).active(ThemeMode::Light).id, themes::DEFAULT_LIGHT);
        assert_eq!(themes::library(cx).active(ThemeMode::Dark).id, "monokai-angepasst");
    });
}

/// A name is saved while it is typed, so that quitting loses nothing. The
/// notice waits until the field is left.
#[gpui_kit::test]
fn the_name_of_a_theme_can_be_undone(cx: &mut TestAppContext) {
    let settings = Settings::edit_copy(cx);
    let name = |cx: &mut TestAppContext| {
        cx.update(|cx| themes::library(cx).get("monokai-angepasst").unwrap().name().to_string())
    };
    for leave in ["enter", "theme-mode-dark"] {
        settings.click(cx, "theme-name");
        cx.update_window(settings.window.into(), |_, window, cx| {
            window.press("end", cx);
            window.input(" Nacht", cx);
        })
        .unwrap();
        assert_eq!(settings.notice(cx).filter(|(text, _)| text == SAVED), None);
        assert!(theme_file(&settings, "monokai-angepasst").unwrap().contains("(angepasst) Nacht"));
        if leave == "enter" {
            press(cx, settings.window, leave)
        } else {
            settings.click(cx, leave)
        }
        assert_eq!(settings.notice(cx), says(SAVED, true), "{leave}");
        settings.undo(cx);
        assert_eq!(settings.notice(cx), says(UNDONE, false), "{leave}");
        assert_eq!(name(cx), "Monokai (angepasst)");
    }
}

/// A combination goes back to the command it was taken from.
#[gpui_kit::test]
fn shortcuts_can_be_undone(cx: &mut TestAppContext) {
    let settings = Settings::open_with(cx, "settings-nav-shortcuts", offline_contacts().0);
    settings.click(cx, "shortcuts-open-list");
    let keys = |cx: &mut TestAppContext, id: &str| {
        let command = commands::find(id).unwrap();
        let used = cx.update(|cx| settings_file::get::<ShortcutSettings>(cx).keys(command));
        assert_eq!(SettingsFile::open(settings.path()).load::<ShortcutSettings>().keys(command), used);
        used
    };
    let primary = |key: &str| format!("{}-{key}", if cfg!(target_os = "macos") { "cmd" } else { "ctrl" });
    let contacts = keys(cx, "show-contacts");
    settings.click(cx, "shortcut-add-show-calendar");
    press(cx, settings.window, &primary("2"));
    assert_eq!(settings.notice(cx), None, "it asks first");
    settings.click(cx, "shortcut-question-yes");
    assert!(keys(cx, "show-contacts").is_empty());
    assert_eq!(settings.notice(cx), says(SAVED, true));
    settings.undo(cx);
    assert_eq!(settings.notice(cx), says(UNDONE, false));
    assert_eq!(keys(cx, "show-contacts"), contacts);

    // Two combinations are two changes, and resetting all is one.
    settings.click(cx, "shortcut-add-show-calendar");
    press(cx, settings.window, "f7");
    settings.click(cx, "shortcut-add-show-calendar");
    press(cx, settings.window, "f8");
    settings.undo(cx);
    let calendar = keys(cx, "show-calendar");
    assert_eq!(calendar.len(), 2);
    settings.click(cx, "shortcut-add-show-contacts");
    press(cx, settings.window, "f9");
    settings.click(cx, "shortcuts-reset-all");
    settings.click(cx, "shortcut-question-yes");
    assert_eq!(keys(cx, "show-calendar").len(), 1);
    settings.undo(cx);
    assert_eq!(keys(cx, "show-calendar"), calendar);
    assert_eq!(keys(cx, "show-contacts").len(), 2);

    // The keys work again as well.
    press(cx, settings.window, "f7");
    assert_eq!(cx.update(|cx| settings.main.read(cx).settings_page()), None);
}
