//! What closing the window does while Kastell has its tray icon: ask, keep
//! Kastell running in the tray, or quit. The answer can be remembered in the
//! dialog and changed in the settings ("Fenster und Benachrichtigungen").
//! Without a tray icon closing the window quits, as it always did.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{ActiveTheme, Disableable, Icon};
use gpui_kit::{
    AnyElement, App, AsyncApp, Context, FontWeight, Global, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*,
};

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys;
use crate::account_settings::{settings_card, settings_section};
use crate::i18n::{t, t_args};
use crate::list_settings::{QuickAction, QuickActions};
use crate::main_window::{MainWindow, folder_moves};
use crate::notifications::{self, Buttons, MAX_BUTTONS};
use crate::settings_change::{show_again, track};
use crate::settings_file::{self, Section, Setting};
use crate::state::AppState;
use crate::text_size::{SmallestText as _, sized};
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

/// The user's choices on the settings page.
#[derive(Debug, Clone)]
pub struct WindowSettings {
    pub close: CloseBehavior,
    /// The buttons on notifications, at most [`MAX_BUTTONS`].
    pub notification_actions: QuickActions,
    /// When the system starts Kastell, it stays in the tray at first.
    pub start_in_tray: bool,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            close: CloseBehavior::default(),
            notification_actions: notifications::default_actions(),
            start_in_tray: false,
        }
    }
}

impl Global for WindowSettings {}

impl Setting for WindowSettings {
    const SECTION: &'static str = "window";

    fn read(section: &Section) -> Self {
        let mut settings = Self {
            close: section.text("close").and_then(CloseBehavior::parse).unwrap_or_default(),
            start_in_tray: section.flag("start_in_tray").unwrap_or_default(),
            ..Self::default()
        };
        if let Some(chosen) = QuickActions::read(section, "notification_actions") {
            settings.notification_actions = QuickActions::new(chosen.iter().take(MAX_BUTTONS));
        }
        settings
    }

    fn write(&self, section: &mut Section) {
        section.set("close", self.close.as_str());
        self.notification_actions.write(section, "notification_actions");
        section.set("start_in_tray", self.start_in_tray);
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
    settings_file::get::<WindowSettings>(cx).close
}

/// Changes what closing the window does, and remembers it. Returns whether
/// it is saved.
pub fn set_close_behavior(close: CloseBehavior, cx: &mut App) -> bool {
    settings_file::update::<WindowSettings>(cx, |settings| settings.close = close)
}

/// The quick actions notifications have as buttons.
pub fn notification_actions(cx: &App) -> QuickActions {
    settings_file::get::<WindowSettings>(cx).notification_actions
}

/// Adds a button to notifications, unless they are full, or takes it away.
/// Returns whether the choice is saved.
pub fn toggle_notification_action(action: QuickAction, cx: &mut App) -> bool {
    let actions = notification_actions(cx);
    if !actions.contains(action) && actions.len() >= MAX_BUTTONS {
        return true;
    }
    settings_file::update::<WindowSettings>(cx, |settings| settings.notification_actions.toggle(action))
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

/// How long it waits for the buttons pressed on notifications. After that
/// the messages may still be as they were.
const FINISH_BUTTONS: Duration = Duration::from_secs(5);

/// How long it waits for messages that are being moved or deleted. After
/// that they may still be where they were.
const FINISH_MOVING: Duration = Duration::from_secs(5);

/// How long it waits for folders that are being moved. After that they may
/// still be where they were.
const FINISH_FOLDERS: Duration = Duration::from_secs(5);

/// How long the system gets to take back notifications.
const FINISH_WITHDRAWING: Duration = Duration::from_secs(1);

/// Set while Kastell finishes its work before it quits.
struct Finishing;

impl Global for Finishing {}

/// Whether Kastell is finishing its work and quits on its own.
pub fn is_finishing(cx: &App) -> bool {
    cx.has_global::<Finishing>()
}

/// Whether something would be left undone if Kastell ended now.
fn must_finish(cx: &App) -> bool {
    let core = &cx.global::<AppState>().core;
    let busy = core.outbox().is_busy() || core.drafts_busy() || core.mail_changes_busy();
    !cx.has_global::<Finishing>() && (busy || notifications::is_working(cx) || folder_moves::is_working(cx))
}

/// Quits Kastell, after sending the messages it holds back for "Undo send",
/// saving the draft that is being written, moving and deleting what the user
/// moved and deleted, folders included, and carrying out the buttons pressed
/// on notifications.
pub fn quit(cx: &mut App) {
    finish(cx, |cx| cx.quit());
}

/// Starts Kastell again, for example after an update; like [`quit`].
pub fn restart(cx: &mut App) {
    restart_from(crate::update::restart_path(), cx);
}

/// [`restart`] with the program to start, or without one the running program.
fn restart_from(program: Option<PathBuf>, cx: &mut App) {
    if let Some(program) = program {
        cx.set_restart_path(program);
    }
    finish(cx, |cx| cx.restart());
}

/// Finishes what must not be lost, then does `end`. Whoever quits a second
/// time meanwhile does not want to wait.
fn finish(cx: &mut App, end: impl FnOnce(&mut App) + 'static) {
    // Whoever quits may be the main window, in the middle of an update.
    cx.defer(move |cx| {
        crate::update_main_window(cx, |main, cx| main.leave_compose(cx));
        // Their buttons would do nothing once Kastell is gone.
        let withdrawn = notifications::withdraw(cx);
        if !must_finish(cx) {
            let Some(withdrawn) = withdrawn else {
                end(cx);
                return;
            };
            cx.spawn(async move |cx| {
                within(FINISH_WITHDRAWING, withdrawn, cx).await;
                cx.update(end);
            })
            .detach();
            return;
        }
        cx.set_global(Finishing);
        toast::info(t(cx, "quit-finishing"), cx);
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        core.begin_quitting();
        let finished = state.run(async move {
            tokio::join!(
                core.outbox().finish(FINISH_SENDING),
                core.finish_drafts(FINISH_DRAFTS),
                core.finish_mail_changes(FINISH_MOVING)
            );
        });
        cx.spawn(async move |cx| {
            finished.await;
            within(FINISH_BUTTONS, notifications::finished(cx), cx).await;
            within(FINISH_FOLDERS, folder_moves::finished(cx), cx).await;
            cx.update(end);
        })
        .detach();
    });
}

/// Waits for `work`, but no longer than `limit`.
async fn within(limit: Duration, work: impl Future<Output = ()>, cx: &AsyncApp) {
    let timer = cx.background_executor().timer(limit);
    tokio::select! {
        () = work => {}
        () = timer => tracing::warn!("quitting without waiting any longer"),
    }
}

/// The window is about to close: returns whether it may. Asks first if the
/// user wants to be asked.
pub fn should_close(main: &mut MainWindow, window: &mut Window, cx: &mut Context<MainWindow>) -> bool {
    if main.asks_before_closing(window, cx) {
        return false;
    }
    if !runs_in_tray(cx) {
        main.leave_compose(cx);
        // Without the window Kastell ends: let it finish first.
        if must_finish(cx) {
            quit(cx);
            return false;
        }
        if let Some(withdrawn) = notifications::withdraw(cx) {
            withdrawn.detach();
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
                    .w(sized(440.))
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
                            }))
                            .access_key(t(cx, "close-remember")),
                    )
                    .child(
                        div().text_smallest(cx).text_color(theme.muted_foreground).child(t(cx, "close-remember-hint")),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("close-cancel")
                                    .ghost()
                                    .label(t(cx, "dialog-cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_prompt = None;
                                        cx.notify();
                                    }))
                                    .access_key(t(cx, "dialog-cancel")),
                            )
                            .child(
                                Button::new("close-quit")
                                    .label(t(cx, "close-quit"))
                                    .on_click(
                                        cx.listener(|this, _, window, cx| choose(this, CloseChoice::Quit, window, cx)),
                                    )
                                    .access_key(t(cx, "close-quit")),
                            )
                            .child(
                                Button::new("close-tray")
                                    .primary()
                                    .label(t(cx, "close-tray"))
                                    .on_click(
                                        cx.listener(|this, _, window, cx| choose(this, CloseChoice::Tray, window, cx)),
                                    )
                                    .access_key(t(cx, "close-tray")),
                            ),
                    ),
            )
            .into_any_element(),
    )
}

fn choose_close(behavior: CloseBehavior, cx: &mut App) {
    let control = SharedString::from("close");
    track::<WindowSettings>(control, show_again, cx, |cx| set_close_behavior(behavior, cx));
}

/// The card that chooses the buttons on notifications, where there can be any.
fn render_notification_actions(cx: &mut Context<MainWindow>) -> Option<AnyElement> {
    let hint = match notifications::buttons(cx) {
        Buttons::Shown => t_args(cx, "notify-actions-hint", &[("count", &MAX_BUTTONS.to_string())]),
        Buttons::NotOnThisDesktop => t(cx, "notify-actions-not-here"),
        Buttons::NotYet => return None,
    };
    let chosen = notification_actions(cx);
    let full = chosen.len() >= MAX_BUTTONS;
    let boxes = QuickAction::ALL.map(|action| {
        let checked = chosen.contains(action);
        let id = SharedString::from(format!("notify-action-{}", action.as_str()));
        Checkbox::new(id.clone())
            .label(t(cx, notifications::label_key(action)))
            .checked(checked)
            .disabled(full && !checked)
            .on_click(cx.listener(move |_, _, _, cx| {
                track::<WindowSettings>(id.clone(), show_again, cx, |cx| toggle_notification_action(action, cx));
                cx.notify();
            }))
            .access_key(t(cx, notifications::label_key(action)))
            .minor()
            .available(checked || !full)
    });
    let content = div().flex().flex_col().gap_2().children(boxes);
    Some(
        settings_card("notification-actions", t(cx, "notify-actions-card"), Some(hint), content, cx).into_any_element(),
    )
}

/// One of several choices side by side, as a tile with an icon and a hint.
pub fn option_tile(
    id: impl Into<SharedString>,
    icon: IconName,
    label: SharedString,
    hint: SharedString,
    active: bool,
    choose: impl Fn(&mut Context<MainWindow>) + 'static,
    cx: &mut Context<MainWindow>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let name = label.clone();
    div()
        .id(id.into())
        .pressable(cx)
        .role(Role::RadioButton)
        .test_support()
        .aria_label(label.clone())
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
        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
        .child(div().text_sm().text_color(theme.muted_foreground).child(hint))
        .on_click(cx.listener(move |_, _, _, cx| {
            choose(cx);
            cx.notify();
        }))
        .access_key(name)
        .minor()
        .into_any_element()
}

/// The settings page: starting with the system, what closing the window
/// does, the buttons on notifications, and a test notification.
pub fn render_page(cx: &mut Context<MainWindow>) -> AnyElement {
    let current = close_behavior(cx);
    let mut cards: Vec<AnyElement> = crate::autostart::render_card(cx).into_iter().collect();
    let has_tray = runs_in_tray(cx);
    let options = CloseBehavior::ALL.map(|behavior| {
        let (icon, key, hint) = match behavior {
            CloseBehavior::Ask => (IconName::Info, "close-ask", "close-ask-hint"),
            CloseBehavior::Tray => (IconName::Inbox, "close-tray", "close-tray-hint"),
            CloseBehavior::Quit => (IconName::Close, "close-quit", "close-quit-hint"),
        };
        let id = format!("close-option-{}", behavior.as_str());
        let active = current == behavior;
        option_tile(id, icon, t(cx, key), t(cx, hint), active, move |cx| choose_close(behavior, cx), cx)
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
        Button::new("notify-test")
            .label(t(cx, "notify-test"))
            .on_click(|_, _, cx| notifications::show_test(cx))
            .access_key(t(cx, "notify-test")),
        cx,
    );
    cards.extend([closing.into_any_element(), test.into_any_element()]);
    cards.extend(render_notification_actions(cx));
    settings_section("window-settings-page", t(cx, "window-settings-title"), None, cards, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> WindowSettings {
        WindowSettings::read(&Section::from_lines(text))
    }

    fn saved(settings: &WindowSettings) -> WindowSettings {
        let mut section = Section::default();
        settings.write(&mut section);
        WindowSettings::read(&section)
    }

    /// After an update an AppImage has to start the new file: the running
    /// program is in a mounted copy of the old one.
    #[gpui_kit::test]
    async fn restarts_the_given_program(cx: &mut gpui_kit::TestAppContext) {
        let state = AppState::in_memory();
        cx.update(|cx| cx.set_global(state));
        for program in [Some(PathBuf::from("/home/ada/Apps/kastell.AppImage")), None] {
            let restarted = cx.expect_restart();
            cx.update(|cx| restart_from(program.clone(), cx));
            cx.run_until_parked();
            assert_eq!(restarted.await.unwrap().0, program);
        }
    }

    #[test]
    fn the_choice_survives_a_restart() {
        for close in CloseBehavior::ALL {
            let settings = WindowSettings { close, ..Default::default() };
            assert_eq!(saved(&settings).close, close);
        }
        assert!(!read("close=tray\n").start_in_tray, "saved before there was a choice");
        assert!(saved(&WindowSettings { start_in_tray: true, ..Default::default() }).start_in_tray);
    }

    #[test]
    fn notification_buttons_survive_a_restart_and_stay_few() {
        let buttons = |settings: WindowSettings| settings.notification_actions.iter().collect::<Vec<_>>();
        // Saved before there were buttons.
        assert_eq!(buttons(read("close=tray\n")), [QuickAction::Read, QuickAction::Archive, QuickAction::Delete]);
        assert_eq!(buttons(read("notification_actions=\n")), []);
        assert_eq!(
            buttons(read("notification_actions=delete,unknown,reply\n")),
            [QuickAction::Reply, QuickAction::Delete]
        );
        assert_eq!(buttons(read("notification_actions=reply,read,flag,pin,delete\n")).len(), MAX_BUTTONS);
        let settings =
            WindowSettings { notification_actions: QuickActions::new([QuickAction::Junk]), ..Default::default() };
        assert_eq!(buttons(saved(&settings)), [QuickAction::Junk]);
    }

    #[test]
    fn asking_is_the_default() {
        assert_eq!(read("").close, CloseBehavior::Ask);
        assert_eq!(read("close=vielleicht\n").close, CloseBehavior::Ask);
    }
}
