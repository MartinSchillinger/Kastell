//! Starting with the system: the card in the settings, and the start itself
//! with a window or without. Stand-ins play the system and the tray, so
//! nothing on this computer changes.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::WindowExt;
use kastell_desktop::autostart::{self, Autostart, Problem, StartupEntry};
use kastell_desktop::closing::RunsInTray;
use kastell_desktop::main_window::SettingsPage;
use kastell_desktop::settings_file::SettingsFile;
use kastell_desktop::{MainWindowHandle, background};

use super::*;

#[derive(Default)]
struct FakeSystem {
    on: Mutex<bool>,
    problem: Mutex<Option<Problem>>,
}

impl StartupEntry for FakeSystem {
    fn is_on(&self) -> Result<bool, Problem> {
        Ok(*self.on.lock().unwrap())
    }

    fn switch(&self, on: bool) -> Result<(), Problem> {
        if let Some(problem) = self.problem.lock().unwrap().clone() {
            return Err(problem);
        }
        *self.on.lock().unwrap() = on;
        Ok(())
    }

    fn follow(&self) -> Result<(), Problem> {
        Ok(())
    }
}

fn open_page(cx: &mut TestAppContext) -> (WindowHandle<Root>, Arc<FakeSystem>) {
    let system = Arc::new(FakeSystem::default());
    let (window, main) = open_main_window(cx);
    // The answers come from the core's threads.
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(Autostart::new(system.clone())));
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_settings(SettingsPage::Window, window, cx));
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find("autostart-switch").disabled() != Some(true)
        })
        .unwrap()
    });
    (window, system)
}

fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.render_frame(cx);
    })
    .unwrap();
}

/// The switch asks the system, and the choice between window and tray is
/// there once it is on. It survives a restart.
#[gpui_kit::test]
fn the_settings_switch_the_start_with_the_system(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let (window, system) = open_page(cx);
    cx.update(|cx| cx.set_global(SettingsFile::open(path.clone())));
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(window.find("autostart-switch").label(), Some("Kastell beim Systemstart starten"));
        assert!(window.try_find("autostart-options").is_none(), "nothing to choose yet");
    })
    .unwrap();
    click(cx, window, "autostart-switch");
    wait_until(cx, |cx| cx.update(|cx| autostart::is_on(cx)));
    assert!(*system.on.lock().unwrap());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("autostart-window").selected(), Some(true), "the window opens unless one says no");
        let mut problems = accessibility_problems(window, "start with the system");
        problems.retain(|problem| problem.contains("autostart"));
        assert_eq!(problems, Vec::<String>::new());
    })
    .unwrap();
    click(cx, window, "autostart-tray");
    cx.update_window(window.into(), |_, window, _| {
        assert_eq!(window.find("autostart-tray").selected(), Some(true));
        assert_eq!(window.find("autostart-window").selected(), Some(false));
    })
    .unwrap();
    assert!(SettingsFile::open(path).load::<kastell_desktop::closing::WindowSettings>().start_in_tray);
    click(cx, window, "autostart-switch");
    wait_until(cx, |cx| !cx.update(|cx| autostart::is_on(cx)));
    assert!(!*system.on.lock().unwrap());
}

/// Whatever goes wrong, the user hears of it, and the switch shows what is.
#[gpui_kit::test]
fn says_when_the_start_with_the_system_could_not_be_changed(cx: &mut TestAppContext) {
    for problem in [Problem::NotInstalled, Problem::Failed("Permission denied".into())] {
        let (window, system) = open_page(cx);
        *system.problem.lock().unwrap() = Some(problem);
        click(cx, window, "autostart-switch");
        wait_until(cx, |cx| {
            cx.update_window(window.into(), |_, window, cx| !window.notifications(cx).is_empty()).unwrap()
        });
        assert!(!cx.update(|cx| autostart::is_on(cx)));
    }
}

/// Somebody may switch it off in the Task Manager. Kastell notices when the
/// user returns to it.
#[gpui_kit::test]
fn notices_a_change_made_in_the_system(cx: &mut TestAppContext) {
    let (window, system) = open_page(cx);
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    visual.deactivate_window();
    *system.on.lock().unwrap() = true;
    visual.update(|window, _| window.activate_window());
    wait_until(cx, |cx| cx.update(|cx| autostart::is_on(cx)));
}

/// Prepares a start of Kastell; `tray_after` attempts there is a tray.
fn launch(cx: &mut TestAppContext, by_system: bool, in_tray: bool, tray_after: usize) -> Rc<Cell<usize>> {
    launch_with_state(cx, AppState::in_memory(), by_system, in_tray, tray_after)
}

fn launch_with_state(
    cx: &mut TestAppContext,
    state: AppState,
    by_system: bool,
    in_tray: bool,
    tray_after: usize,
) -> Rc<Cell<usize>> {
    cx.executor().allow_parking();
    let attempts = Rc::new(Cell::new(0));
    let counted = attempts.clone();
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(I18n::new("de"));
        cx.set_global(state);
        cx.set_app_identity(kastell_desktop::IDENTIFIER, "Kastell");
        autostart::set_starts_in_tray(in_tray, cx);
        let start_tray = move |cx: &mut gpui_kit::App| {
            counted.set(counted.get() + 1);
            let has_tray = counted.get() > tray_after;
            if has_tray {
                cx.set_global(RunsInTray);
            }
            has_tray
        };
        kastell_desktop::launch_with(by_system, start_tray, cx);
    });
    cx.run_until_parked();
    attempts
}

fn windows(cx: &mut TestAppContext) -> usize {
    cx.update(|cx| cx.windows().len())
}

fn runs_in_background(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| background::is_running(cx))
}

#[gpui_kit::test]
fn a_start_by_the_system_can_stay_in_the_tray(cx: &mut TestAppContext) {
    launch(cx, true, true, 0);
    assert_eq!(windows(cx), 0);
    assert!(runs_in_background(cx), "new mail is announced");
}

#[gpui_kit::test]
fn a_start_by_the_system_can_open_the_window(cx: &mut TestAppContext) {
    launch(cx, true, false, 0);
    assert_eq!(windows(cx), 1);
}

/// Only the system's start is quiet: whoever starts Kastell wants to see it.
#[gpui_kit::test]
fn a_start_by_the_user_opens_the_window(cx: &mut TestAppContext) {
    launch(cx, false, true, 0);
    assert_eq!(windows(cx), 1);
}

/// Kastell may be up before the desktop's tray.
#[gpui_kit::test]
fn waits_for_a_late_tray(cx: &mut TestAppContext) {
    let attempts = launch(cx, true, true, 3);
    assert!(!runs_in_background(cx));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!((attempts.get(), windows(cx)), (4, 0));
    assert!(runs_in_background(cx));
}

/// Without a tray, Kastell would run unseen and could not be quit.
#[gpui_kit::test]
fn opens_the_window_where_there_is_no_tray(cx: &mut TestAppContext) {
    launch(cx, true, true, usize::MAX);
    assert_eq!(windows(cx), 0);
    for _ in 0..20 {
        cx.executor().advance_clock(Duration::from_secs(1));
    }
    cx.run_until_parked();
    assert_eq!(windows(cx), 1);
}

/// Kastell runs already when the system gets to it: no window jumps up. A
/// start by the user brings it.
#[gpui_kit::test]
fn a_late_start_by_the_system_changes_nothing(cx: &mut TestAppContext) {
    launch(cx, true, true, 0);
    let (sender, requests) = tokio::sync::mpsc::unbounded_channel();
    cx.update(|cx| kastell_desktop::serve_launches(requests, cx));
    sender.send(vec![autostart::FLAG.to_owned()]).unwrap();
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
    sender.send(Vec::new()).unwrap();
    cx.run_until_parked();
    assert_eq!(windows(cx), 1);
    assert!(!runs_in_background(cx), "the window takes over");
}

/// What Kastell has to say after a start in the tray waits for the window.
#[gpui_kit::test]
fn messages_wait_for_the_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, "damaged").unwrap();
    cx.executor().allow_parking();
    cx.update(|cx| {
        let settings = SettingsFile::open(path);
        kastell_desktop::init(cx, AppState::in_memory(), &settings);
        autostart::set_starts_in_tray(true, cx);
        let start_tray = |cx: &mut gpui_kit::App| {
            cx.set_global(RunsInTray);
            true
        };
        kastell_desktop::launch_with(true, start_tray, cx);
    });
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
    cx.update(|cx| kastell_desktop::with_main_window(cx, |_, _, _| {}));
    cx.run_until_parked();
    let handle = cx.update(|cx| cx.global::<MainWindowHandle>().0.clone()).unwrap().0;
    let shown = cx.update_window(handle, |_, window, cx| window.notifications(cx).len()).unwrap();
    assert_eq!(shown, 1);
}

/// Whoever never sees the window learns here that no mail comes in, and
/// only once.
#[gpui_kit::test]
fn says_without_a_window_that_an_account_cannot_sign_in(cx: &mut TestAppContext) {
    // Its password is missing.
    let account = offline_gmail_account();
    let state = AppState::in_memory_with_accounts(std::slice::from_ref(&account));
    launch_with_state(cx, state.clone(), true, true, 0);
    wait_until(cx, |cx| !cx.shown_system_notifications().is_empty());
    let mut events = state.sync.subscribe();
    state.sync.sync_now(account.id);
    wait_until(cx, |_| matches!(events.try_recv(), Ok(kastell_core::sync::SyncEvent::Finished { .. })));
    cx.run_until_parked();
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title, I18n::new("de").t("notify-background-failed"));
    assert!(shown[0].body.contains(&account.email.to_string()), "{}", shown[0].body);
}

/// The notice comes once the system confirms the change, and "Undo" asks the
/// system again.
#[gpui_kit::test]
fn the_start_with_the_system_can_be_undone(cx: &mut TestAppContext) {
    use super::setting_saved::{click, notice, says};
    let saved = says("Einstellungen gespeichert.", true);
    let (window, system) = open_page(cx);
    click(cx, window, "autostart-switch");
    wait_until(cx, |cx| notice(cx, window) == saved);
    click(cx, window, "undo-setting");
    wait_until(cx, |cx| notice(cx, window) == says("Änderung rückgängig gemacht.", false));
    assert!(!*system.on.lock().unwrap());

    click(cx, window, "autostart-switch");
    wait_until(cx, |cx| notice(cx, window) == saved);
    click(cx, window, "autostart-tray");
    assert_eq!(notice(cx, window), saved);
    click(cx, window, "undo-setting");
    assert!(!cx.update(|cx| autostart::starts_in_tray(cx)));

    // Somebody switched it off in the system meanwhile.
    click(cx, window, "autostart-switch");
    wait_until(cx, |cx| notice(cx, window) == saved);
    *system.on.lock().unwrap() = true;
    click(cx, window, "undo-setting");
    let errors = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| window.notifications(cx).len()).unwrap()
    };
    wait_until(cx, |cx| notice(cx, window).is_some() || errors(cx) > 0);
    let (text, _) = notice(cx, window).expect("an answer instead of an error");
    assert!(text.contains("noch einmal geändert"), "{text}");

    *system.problem.lock().unwrap() = Some(Problem::Failed("Permission denied".into()));
    click(cx, window, "autostart-switch");
    wait_until(cx, |cx| cx.update_window(window.into(), |_, window, cx| !window.notifications(cx).is_empty()).unwrap());
    assert_ne!(notice(cx, window), saved, "it did not work");
}

/// The notice lies above the page: "Undo" does not click what is below it.
#[gpui_kit::test]
fn undo_does_not_reach_what_lies_below_the_notice(cx: &mut TestAppContext) {
    use super::setting_saved::{click, notice, says};
    let (window, _system) = open_page(cx);
    let center = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find(id).bounds().center()
        })
        .unwrap()
    };
    click(cx, window, "autostart-switch");
    wait_until(cx, |cx| notice(cx, window).is_some());
    cx.update(|cx| autostart::set_starts_in_tray(true, cx));
    click(cx, window, "autostart-window");
    assert!(!cx.update(|cx| autostart::starts_in_tray(cx)));
    // The window ends where "Undo" comes to lie on that choice.
    let gap = px(720.) - center(cx, "undo-setting").y;
    let height = center(cx, "autostart-window").y + gap;
    let visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(size(px(1100.), height));
    let below = cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find("autostart-window").bounds().contains(&window.find("undo-setting").bounds().center())
    });
    assert!(below.unwrap());

    click(cx, window, "undo-setting");
    assert_eq!(notice(cx, window), says("Änderung rückgängig gemacht.", false));
    assert!(cx.update(|cx| autostart::starts_in_tray(cx)));
}

/// An error that comes up while Kastell runs only in the tray is not lost:
/// the window shows it, once. A confirmation would only be confusing by then.
#[gpui_kit::test]
fn errors_in_the_tray_wait_for_the_window(cx: &mut TestAppContext) {
    use kastell_desktop::toast;
    launch(cx, true, true, 0);
    cx.update(|cx| {
        toast::error("The message was not moved", cx);
        toast::error("The message was not moved", cx);
        toast::success("Saved", cx);
    });
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
    assert_eq!(shown_once_open(cx), 1);
}

/// Nobody waits for ever for work that crashed: it is an error like any other.
#[test]
fn a_crash_of_the_core_is_an_error() {
    let state = AppState::in_memory();
    let work = state.run_try(async {
        assert!(std::hint::black_box(false), "on purpose");
        Ok(())
    });
    assert!(matches!(futures_block_on(work), Err(kastell_core::Error::Crashed)));
}

/// If nobody can be given the error, the user hears about it anyway.
#[gpui_kit::test]
fn a_crash_of_the_core_is_shown(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let state = AppState::in_memory();
    launch_with_state(cx, state.clone(), true, true, 0);
    cx.update(|cx| state.report_crashes(cx));
    let work = state.run(async { assert!(std::hint::black_box(false), "on purpose") });
    cx.update(|cx| cx.spawn(async move |_| work.await).detach());
    std::thread::sleep(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(shown_once_open(cx), 1);
}

/// Without a dialog of the system, choosing a file must not look like
/// nothing happened. Closing the dialog is no error.
#[gpui_kit::test]
async fn a_file_dialog_that_does_not_open_is_an_error(cx: &mut TestAppContext) {
    use kastell_desktop::toast;
    launch(cx, true, true, 0);
    type Answer = gpui_kit::Result<Option<u8>>;
    let ask = async |answer: Result<Answer, String>| {
        let mut cx = cx.to_async();
        toast::chosen(std::future::ready(answer), &mut cx).await
    };
    assert_eq!(ask(Ok(Ok(Some(1)))).await, Some(1));
    assert_eq!(ask(Ok(Ok(None))).await, None);
    assert_eq!(ask(Ok(Err(std::io::Error::other("no portal").into()))).await, None);
    assert_eq!(ask(Err("closed".to_owned())).await, None);
    cx.run_until_parked();
    assert_eq!(shown_once_open(cx), 2);
}

/// Opens the window and counts the messages in it.
fn shown_once_open(cx: &mut TestAppContext) -> usize {
    use gpui_kit::component::WindowExt;
    cx.update(kastell_desktop::open_main_window);
    cx.run_until_parked();
    let window = cx.update(|cx| cx.windows()[0]);
    cx.update_window(window, |_, window, cx| window.notifications(cx).len()).unwrap()
}
