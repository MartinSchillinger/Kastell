//! Starting Kastell together with the system, when the user signs in to the
//! computer.
//!
//! Whether that happens is up to an entry that belongs to the system: in the
//! registry on Windows, a launch agent on macOS, a desktop entry in the
//! `autostart` folder on Linux. Users can switch it off there too, so Kastell
//! keeps no copy of it and asks each time. Whether the window opens then is
//! Kastell's own setting ([`WindowSettings`]), which is read at the start; the
//! entry only passes [`FLAG`].

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{ActiveTheme, Disableable, Icon};
use gpui_kit::{
    AnyElement, App, Context, Global, IntoElement, ParentElement, Role, SharedString, Styled, Task, TestSupportExt,
    div, prelude::*,
};

use crate::access_keys::AccessKeys as _;
use crate::account_settings::settings_card;
use crate::closing::{self, WindowSettings, option_tile};
use crate::i18n::{t, t_args};
use crate::main_window::MainWindow;
use crate::settings_change::{SettingChange, Undo, Undone, announce, show_again, track};
use crate::settings_file;
use crate::state::AppState;
use crate::toast;

#[cfg(any(test, not(any(windows, target_os = "macos"))))]
mod linux;
#[cfg(any(test, target_os = "macos"))]
mod macos;
#[cfg(any(test, windows))]
mod windows;

/// The argument that says the system started Kastell, not the user.
pub const FLAG: &str = "--autostart";

/// Whether these are the arguments of a start by the system.
pub fn is_by_system(args: &[String]) -> bool {
    args.iter().any(|arg| arg == FLAG)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Kastell runs from a place it will not be found at next time.
    NotInstalled,
    /// Anything else, in the words of the system.
    Failed(String),
}

impl From<std::io::Error> for Problem {
    fn from(error: std::io::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

/// The system's entry. Tests put their own in place, so that they never
/// change the computer they run on. The calls may block.
pub trait StartupEntry: Send + Sync {
    /// Whether the system starts Kastell.
    fn is_on(&self) -> Result<bool, Problem>;

    fn switch(&self, on: bool) -> Result<(), Problem>;

    /// Lets an entry start this copy of Kastell if the one it names is gone
    /// or older. An entry that is switched off stays off.
    fn follow(&self) -> Result<(), Problem>;
}

/// What Kastell knows about the entry, for the settings page.
#[derive(Clone)]
pub struct Autostart {
    entry: Arc<dyn StartupEntry>,
    /// `None` until the system has answered.
    on: Option<Result<bool, Problem>>,
    switching: bool,
}

impl Global for Autostart {}

impl Autostart {
    pub fn new(entry: Arc<dyn StartupEntry>) -> Self {
        Self { entry, on: None, switching: false }
    }
}

/// Offers the setting, for the system Kastell runs on, and brings an entry
/// up to date after Kastell was moved or replaced.
pub fn init(cx: &mut App) {
    cx.set_global(Autostart::new(Arc::new(system::System)));
    // A developer's build should not take the place of the installed Kastell.
    if cfg!(debug_assertions) {
        return;
    }
    let followed = blocking(cx, |entry| entry.follow());
    cx.spawn(async move |_| {
        if let Err(problem) = followed.await {
            // The settings then show that Kastell does not start by itself.
            tracing::warn!(?problem, "could not bring the entry for the system start up to date");
        }
    })
    .detach();
}

/// Whether there is something to set.
pub fn is_offered(cx: &App) -> bool {
    cx.has_global::<Autostart>()
}

/// Whether the system starts Kastell, as last found out.
pub fn is_on(cx: &App) -> bool {
    matches!(cx.try_global::<Autostart>().and_then(|autostart| autostart.on.as_ref()), Some(Ok(true)))
}

/// Whether Kastell stays in the tray when the system starts it.
pub fn starts_in_tray(cx: &App) -> bool {
    settings_file::get::<WindowSettings>(cx).start_in_tray
}

/// Returns whether it is saved.
pub fn set_starts_in_tray(in_tray: bool, cx: &mut App) -> bool {
    settings_file::update::<WindowSettings>(cx, |settings| settings.start_in_tray = in_tray)
}

fn choose_tray(in_tray: bool, cx: &mut App) {
    let control = SharedString::from("autostart-options");
    track::<WindowSettings>(control, show_again, cx, |cx| set_starts_in_tray(in_tray, cx));
}

fn blocking<T: Send + 'static, W: FnOnce(&dyn StartupEntry) -> T + Send + 'static>(
    cx: &App,
    work: W,
) -> impl Future<Output = T> + 'static + use<T, W> {
    let entry = cx.global::<Autostart>().entry.clone();
    let state = cx.global::<AppState>().clone();
    async move {
        let asked = state.run(async move { tokio::task::spawn_blocking(move || work(&*entry)).await });
        asked.await.expect("asking the system does not panic")
    }
}

/// Asks the system again, for example when the user returns from its settings.
pub fn refresh(cx: &mut App) {
    if !is_offered(cx) || cx.global::<Autostart>().switching {
        return;
    }
    let on = blocking(cx, |entry| entry.is_on());
    cx.spawn(async move |cx| {
        let on = on.await;
        cx.update(|cx| {
            // Whoever switched meanwhile gets a newer answer.
            if !cx.global::<Autostart>().switching {
                set_on(on, cx);
            }
        });
    })
    .detach();
}

fn set_on(on: Result<bool, Problem>, cx: &mut App) {
    let on = Some(on);
    if cx.global::<Autostart>().on != on {
        cx.global_mut::<Autostart>().on = on;
        cx.refresh_windows();
    }
}

/// What switching came to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Switched {
    Done,
    /// The system had it that way already.
    Already,
    /// The page shows what the system says, and an error if there is one.
    Failed,
}

/// Switches it on or off and says so once the system confirms it. What the
/// page shows afterwards is what the system says, whether that worked or not.
pub fn switch(on: bool, cx: &mut App) {
    let switched = ask_for(on, cx);
    cx.spawn(async move |cx| {
        if switched.await == Switched::Done {
            let change = SettingChange::new(SharedString::from("autostart"), Undo::Autostart(!on));
            cx.update(|cx| announce(change, cx));
        }
    })
    .detach();
}

/// Takes a change back: switches it to `on`, unless somebody did already.
pub(crate) fn switch_back(on: bool, cx: &mut App) -> Task<Undone> {
    let switched = ask_for(on, cx);
    cx.spawn(async move |_| match switched.await {
        Switched::Done => Undone::Done,
        Switched::Already => Undone::ChangedElsewhere,
        Switched::Failed => Undone::Failed,
    })
}

fn ask_for(on: bool, cx: &mut App) -> Task<Switched> {
    if !is_offered(cx) || cx.global::<Autostart>().switching {
        return Task::ready(Switched::Failed);
    }
    cx.global_mut::<Autostart>().switching = true;
    cx.refresh_windows();
    let switched = blocking(cx, move |entry| (entry.is_on(), entry.switch(on), entry.is_on()));
    cx.spawn(async move |cx| {
        let (before, switched, now) = switched.await;
        let result = match (&before, &switched, &now) {
            (Ok(before), Ok(()), _) if *before == on => Switched::Already,
            (_, Ok(()), Ok(now)) if *now == on => Switched::Done,
            _ => Switched::Failed,
        };
        cx.update(|cx| {
            cx.global_mut::<Autostart>().switching = false;
            cx.refresh_windows();
            if let Err(problem) = switched {
                let text = match &problem {
                    Problem::NotInstalled => t(cx, "autostart-not-installed"),
                    Problem::Failed(details) => t_args(cx, "autostart-failed", &[("details", details)]),
                };
                toast::error(text, cx);
            }
            set_on(now, cx);
        });
        result
    })
}

/// The card on the settings page "Fenster und Benachrichtigungen".
pub fn render_card(cx: &mut Context<MainWindow>) -> Option<AnyElement> {
    let autostart = cx.try_global::<Autostart>()?.clone();
    let theme = cx.theme().clone();
    let on = is_on(cx);
    let label = t(cx, "autostart-switch");
    let switch_box = Checkbox::new("autostart-switch")
        .label(label.clone())
        .checked(on)
        .disabled(autostart.switching || autostart.on.is_none())
        .on_click(cx.listener(|_, on: &bool, _, cx| switch(*on, cx)))
        .access_key(label)
        .available(!autostart.switching && autostart.on.is_some());
    let unknown = match &autostart.on {
        Some(Err(Problem::Failed(details))) => Some(t_args(cx, "autostart-unknown", &[("details", details)])),
        _ => None,
    };
    let unknown = unknown.map(|text: SharedString| {
        div()
            .id("autostart-unknown")
            .role(Role::Status)
            .test_support()
            .aria_label(text.clone())
            .flex()
            .items_center()
            .gap_2()
            .child(Icon::new(IconName::Info).text_color(theme.danger))
            .child(div().flex_1().min_w_0().text_sm().child(text))
    });
    let hint = |text: SharedString| div().text_sm().text_color(theme.muted_foreground).child(text);
    let in_tray = starts_in_tray(cx);
    let choices = on.then(|| {
        let window = option_tile(
            "autostart-window",
            IconName::AppWindow,
            t(cx, "autostart-window"),
            t(cx, "autostart-window-hint"),
            !in_tray,
            |cx| choose_tray(false, cx),
            cx,
        );
        let tray = option_tile(
            "autostart-tray",
            IconName::Inbox,
            t(cx, "autostart-tray"),
            t(cx, "autostart-tray-hint"),
            in_tray,
            |cx| choose_tray(true, cx),
            cx,
        );
        div()
            .id("autostart-options")
            .role(Role::RadioGroup)
            .test_support()
            .aria_label(t(cx, "autostart-options"))
            .w_full()
            .flex()
            .gap_3()
            .child(window)
            .child(tray)
    });
    let no_tray = (on && in_tray && !closing::runs_in_tray(cx)).then(|| hint(t(cx, "autostart-no-tray")));
    // macOS lets users forbid it in a place programs cannot look at.
    let macos = (on && cfg!(target_os = "macos")).then(|| hint(t(cx, "autostart-macos-hint")));
    let content =
        div().flex().flex_col().gap_4().child(switch_box).children(unknown).children(choices).children(no_tray);
    let card = settings_card(
        "autostart-settings",
        t(cx, "autostart-card"),
        Some(t(cx, "autostart-hint")),
        content.children(macos),
        cx,
    );
    Some(card.into_any_element())
}

/// Lets go of the mark Linux puts behind the path of a program whose file
/// was replaced while it runs, as every update of a package does.
#[cfg(any(test, not(any(windows, target_os = "macos"))))]
fn without_deleted_mark(exe: std::path::PathBuf) -> std::path::PathBuf {
    match exe.to_str().and_then(|path| path.strip_suffix(" (deleted)")) {
        Some(path) if !exe.exists() => path.into(),
        _ => exe,
    }
}

#[cfg(windows)]
mod system {
    pub use super::windows::System;
}

#[cfg(target_os = "macos")]
mod system {
    use super::{Problem, StartupEntry};
    use crate::update::InstallKind;

    pub struct System;

    fn agent() -> Result<super::macos::Agent, Problem> {
        let home = dirs::home_dir().ok_or_else(|| Problem::Failed("no home folder".into()))?;
        Ok(super::macos::Agent { folder: home.join("Library/LaunchAgents"), program: std::env::current_exe()? })
    }

    /// Whether Kastell runs from a place it stays at, and not from a disk
    /// image.
    fn is_installed() -> bool {
        InstallKind::detect() == InstallKind::SelfUpdate
    }

    impl StartupEntry for System {
        fn is_on(&self) -> Result<bool, Problem> {
            agent()?.is_on()
        }

        fn switch(&self, on: bool) -> Result<(), Problem> {
            if on && !is_installed() {
                return Err(Problem::NotInstalled);
            }
            agent()?.switch(on)
        }

        fn follow(&self) -> Result<(), Problem> {
            if is_installed() { agent()?.follow() } else { Ok(()) }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::linux::{Entry, Program};
    use super::{Problem, StartupEntry, without_deleted_mark};

    pub struct System;

    fn entry() -> Result<Entry, Problem> {
        let config = dirs::config_dir().ok_or_else(|| Problem::Failed("no folder for settings".into()))?;
        let exe = std::env::current_exe()?;
        // Programs started from another AppImage inherit its variables.
        let mounted = std::env::var_os("APPDIR")
            .and_then(|dir| std::fs::canonicalize(dir).ok())
            .is_some_and(|dir| exe.starts_with(dir));
        let appimage = std::env::var_os("APPIMAGE").filter(|_| mounted);
        let program = match appimage {
            Some(file) => Program { path: file.into(), is_appimage: true },
            None => Program { path: without_deleted_mark(exe), is_appimage: false },
        };
        Ok(Entry { folder: config.join("autostart"), program, version: crate::update::current_version() })
    }

    impl StartupEntry for System {
        fn is_on(&self) -> Result<bool, Problem> {
            entry()?.is_on()
        }

        fn switch(&self, on: bool) -> Result<(), Problem> {
            entry()?.switch(on)
        }

        fn follow(&self) -> Result<(), Problem> {
            entry()?.follow()
        }
    }
}

/// Reads a small text file; `None` if there is none.
#[cfg(any(test, not(windows)))]
fn read(path: &std::path::Path) -> Result<Option<String>, Problem> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Removes a file; it is fine if there is none.
#[cfg(any(test, not(windows)))]
fn remove(path: &std::path::Path) -> Result<(), Problem> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_by_the_system_is_recognized() {
        let args = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        assert!(is_by_system(&args(&["--autostart"])));
        assert!(!is_by_system(&args(&[])));
        assert!(!is_by_system(&args(&["mailto:ada@example.org?subject=--autostart"])));
    }

    #[test]
    fn a_replaced_program_keeps_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("kastell");
        assert_eq!(without_deleted_mark(dir.path().join("kastell (deleted)")), program);
        assert_eq!(without_deleted_mark(program.clone()), program);
        // Somebody may really call it that.
        let odd = dir.path().join("kastell (deleted)");
        std::fs::write(&odd, "").unwrap();
        assert_eq!(without_deleted_mark(odd.clone()), odd);
    }
}
