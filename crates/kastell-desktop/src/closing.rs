//! What closing the window does while Kastell has its tray icon: ask, keep
//! Kastell running in the tray, or quit. The answer can be remembered in the
//! dialog and changed in the settings ("Fenster und Benachrichtigungen").
//! Without a tray icon closing the window quits, as it always did.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{ActiveTheme, Icon};
use gpui_kit::{
    AnyElement, App, Context, FontWeight, Global, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*, px,
};

use crate::a11y::Pressable;
use crate::account_settings::{settings_card, settings_page};
use crate::i18n::t;
use crate::main_window::MainWindow;
use crate::notifications;
use crate::state::AppState;
use crate::toast;

/// What closing the window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CloseBehavior {
    /// Ask each time.
    #[default]
    Ask,
    /// Keep running in the tray, announcing new mail.
    Tray,
    /// Quit Kastell.
    Quit,
}

impl CloseBehavior {
    pub const ALL: [CloseBehavior; 3] = [CloseBehavior::Ask, CloseBehavior::Tray, CloseBehavior::Quit];

    pub fn as_str(self) -> &'static str {
        match self {
            CloseBehavior::Ask => "ask",
            CloseBehavior::Tray => "tray",
            CloseBehavior::Quit => "quit",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.as_str() == value.trim())
    }
}

/// The user's choice, and where it is saved. Tests run without a file.
#[derive(Debug, Clone, Default)]
pub struct WindowSettings {
    pub close: CloseBehavior,
    pub path: Option<PathBuf>,
}

impl Global for WindowSettings {}

impl WindowSettings {
    /// Reads the saved choice; a missing file or unknown lines keep the defaults.
    pub fn load(path: PathBuf) -> Self {
        let mut settings = std::fs::read_to_string(&path).map(|text| Self::parse(&text)).unwrap_or_default();
        settings.path = Some(path);
        settings
    }

    /// The file next to the database that keeps the choice.
    pub fn default_path() -> PathBuf {
        kastell_core::store::default_path().with_file_name("window")
    }

    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            if key.trim() == "close"
                && let Some(close) = CloseBehavior::parse(value)
            {
                settings.close = close;
            }
        }
        settings
    }

    pub fn to_text(&self) -> String {
        format!("close={}\n", self.close.as_str())
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Err(error) = std::fs::write(path, self.to_text()) {
            tracing::warn!(%error, "could not save the window settings");
        }
    }
}

/// Set while Kastell has its tray icon, so that it can run without its
/// window. Tests set it to try the dialog without a real tray.
pub struct RunsInTray;

impl Global for RunsInTray {}

pub fn runs_in_tray(cx: &App) -> bool {
    cx.has_global::<RunsInTray>()
}

/// What closing the window does now.
pub fn close_behavior(cx: &App) -> CloseBehavior {
    cx.try_global::<WindowSettings>().map(|s| s.close).unwrap_or_default()
}

/// Changes what closing the window does, and remembers it.
pub fn set_close_behavior(close: CloseBehavior, cx: &mut App) {
    let mut settings = cx.try_global::<WindowSettings>().cloned().unwrap_or_default();
    settings.close = close;
    settings.save();
    cx.set_global(settings);
}

/// The open question "close or keep running?".
#[derive(Debug, Clone, Copy, Default)]
pub struct ClosePrompt {
    /// "Remember my choice" is ticked.
    pub remember: bool,
}

/// The two ways out of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseChoice {
    Tray,
    Quit,
}

/// How long quitting waits for messages that are still being sent. What is
/// left then is sent at the next start.
const FINISH_SENDING: Duration = Duration::from_secs(15);

/// How long it waits for drafts on their way to the server. They are on
/// this device in any case.
const FINISH_DRAFTS: Duration = Duration::from_secs(5);

/// Set while Kastell finishes its work before it quits.
struct Finishing;

impl Global for Finishing {}

/// Whether something would be left undone if Kastell ended now.
fn must_finish(cx: &App) -> bool {
    let core = &cx.global::<AppState>().core;
    !cx.has_global::<Finishing>() && (core.outbox_busy() || core.drafts_busy())
}

/// Quits Kastell, after sending the messages it holds back for "Undo send"
/// and saving the draft that is being written.
pub fn quit(cx: &mut App) {
    finish(cx, |cx| cx.quit());
}

/// Starts Kastell again, for example after an update; like [`quit`].
pub fn restart(cx: &mut App) {
    finish(cx, |cx| cx.restart());
}

/// Finishes what must not be lost, then does `end`. Whoever quits a second
/// time meanwhile does not want to wait.
fn finish(cx: &mut App, end: impl FnOnce(&mut App) + 'static) {
    // Whoever quits may be the main window, in the middle of an update.
    cx.defer(move |cx| {
        crate::update_main_window(cx, |main, cx| main.leave_compose(cx));
        if !must_finish(cx) {
            end(cx);
            return;
        }
        cx.set_global(Finishing);
        toast::info(t(cx, "quit-finishing"), cx);
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let finished = state.run(async move {
            tokio::join!(core.finish_outbox(FINISH_SENDING), core.finish_drafts(FINISH_DRAFTS));
        });
        cx.spawn(async move |cx| {
            finished.await;
            cx.update(end);
        })
        .detach();
    });
}

/// The window is about to close: returns whether it may. Asks first if the
/// user wants to be asked.
pub fn should_close(main: &mut MainWindow, window: &mut Window, cx: &mut Context<MainWindow>) -> bool {
    if !runs_in_tray(cx) {
        main.leave_compose(cx);
        // Without the window Kastell ends: let it finish first.
        if must_finish(cx) {
            quit(cx);
            return false;
        }
        return true;
    }
    match close_behavior(cx) {
        CloseBehavior::Tray => {
            main.leave_compose(cx);
            true
        }
        CloseBehavior::Quit => {
            quit(cx);
            false
        }
        CloseBehavior::Ask => {
            main.close_prompt = Some(ClosePrompt::default());
            window.activate_window();
            cx.notify();
            false
        }
    }
}

/// The user answered the dialog.
pub fn choose(main: &mut MainWindow, choice: CloseChoice, window: &mut Window, cx: &mut Context<MainWindow>) {
    let Some(prompt) = main.close_prompt.take() else { return };
    if prompt.remember {
        let behavior = match choice {
            CloseChoice::Tray => CloseBehavior::Tray,
            CloseChoice::Quit => CloseBehavior::Quit,
        };
        set_close_behavior(behavior, cx);
    }
    match choice {
        // The window goes; the tray and the background work stay
        // (see `start_tray`).
        CloseChoice::Tray => {
            main.leave_compose(cx);
            window.remove_window();
        }
        CloseChoice::Quit => quit(cx),
    }
}

/// The dialog, while it is open.
pub fn render_prompt(main: &MainWindow, cx: &mut Context<MainWindow>) -> Option<AnyElement> {
    let prompt = main.close_prompt?;
    let theme = cx.theme().clone();
    let title = t(cx, "close-title");
    Some(
        crate::modal::backdrop(cx)
            .child(
                div()
                    .id("close-dialog")
                    .role(Role::Dialog)
                    .test_support()
                    .aria_label(title.clone())
                    .w(px(440.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_6()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .shadow_lg()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, "close-text")))
                    .child(
                        Checkbox::new("close-remember")
                            .label(t(cx, "close-remember"))
                            .checked(prompt.remember)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(prompt) = &mut this.close_prompt {
                                    prompt.remember = *checked;
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(t(cx, "close-remember-hint")))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(Button::new("close-cancel").ghost().label(t(cx, "dialog-cancel")).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.close_prompt = None;
                                    cx.notify();
                                }),
                            ))
                            .child(Button::new("close-quit").label(t(cx, "close-quit")).on_click(
                                cx.listener(|this, _, window, cx| choose(this, CloseChoice::Quit, window, cx)),
                            ))
                            .child(Button::new("close-tray").primary().label(t(cx, "close-tray")).on_click(
                                cx.listener(|this, _, window, cx| choose(this, CloseChoice::Tray, window, cx)),
                            )),
                    ),
            )
            .into_any_element(),
    )
}

/// The settings page: what closing the window does, and a test notification.
pub fn render_page(cx: &mut Context<MainWindow>) -> AnyElement {
    let current = close_behavior(cx);
    let theme = cx.theme().clone();
    let has_tray = runs_in_tray(cx);
    let options = CloseBehavior::ALL.map(|behavior| {
        let (icon, key, hint) = match behavior {
            CloseBehavior::Ask => (IconName::Info, "close-ask", "close-ask-hint"),
            CloseBehavior::Tray => (IconName::Inbox, "close-tray", "close-tray-hint"),
            CloseBehavior::Quit => (IconName::Close, "close-quit", "close-quit-hint"),
        };
        let active = current == behavior;
        div()
            .id(SharedString::from(format!("close-option-{}", behavior.as_str())))
            .pressable(cx)
            .role(Role::RadioButton)
            .test_support()
            .aria_label(t(cx, key))
            .aria_selected(active)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded(theme.radius_lg)
            .border_1()
            .cursor_pointer()
            .when(active, |el| el.border_color(theme.primary).bg(theme.accent))
            .when(!active, |el| el.border_color(theme.border).hover(|el| el.bg(theme.secondary)))
            .child(Icon::new(icon).text_color(if active { theme.primary } else { theme.muted_foreground }))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(t(cx, key)))
            .child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, hint)))
            .on_click(cx.listener(move |_, _, _, cx| {
                set_close_behavior(behavior, cx);
                cx.notify();
            }))
    });
    let closing = settings_card(
        "close-settings",
        t(cx, "close-card"),
        Some(t(cx, if has_tray { "close-card-hint" } else { "close-no-tray" })),
        div().id("close-options").role(Role::RadioGroup).w_full().flex().gap_3().children(options),
        cx,
    );
    let test = settings_card(
        "notification-settings",
        t(cx, "notify-card"),
        Some(t(cx, "notify-card-hint")),
        Button::new("notify-test").label(t(cx, "notify-test")).on_click(|_, _, cx| notifications::show_test(cx)),
        cx,
    );
    let label = t(cx, "window-settings-title");
    settings_page(
        "window-settings-page",
        label.clone(),
        label,
        None,
        vec![closing.into_any_element(), test.into_any_element()],
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_round_trips_through_the_file_format() {
        for close in CloseBehavior::ALL {
            let settings = WindowSettings { close, path: None };
            assert_eq!(WindowSettings::parse(&settings.to_text()).close, close);
        }
    }

    #[test]
    fn asking_is_the_default() {
        assert_eq!(WindowSettings::parse("").close, CloseBehavior::Ask);
        assert_eq!(WindowSettings::parse("close=vielleicht\n").close, CloseBehavior::Ask);
    }
}
