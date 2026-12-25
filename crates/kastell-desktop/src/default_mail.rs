//! Kastell as the program the system opens for mail links (`mailto:`).
//!
//! What a program may do about that differs:
//! - Windows leaves the choice to the user. The setup registers Kastell (see
//!   `preinstall-section` in Cargo.toml), and Kastell opens the right page of
//!   the Windows settings.
//! - macOS asks the user itself when a program wants to be the default.
//! - Linux desktops let programs set it, through `xdg-mime`.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Disableable, Icon};
use gpui_kit::{
    AnyElement, App, Context, Global, IntoElement, ParentElement, Role, SharedString, Styled, TestSupportExt, div,
    prelude::*,
};

use crate::access_keys::AccessKeys as _;
use crate::account_settings::{settings_card, settings_section};
use crate::i18n::{t, t_args};
use crate::main_window::MainWindow;
use crate::state::AppState;
use crate::toast;

/// Whether mail links open in Kastell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Kastell,
    Other,
    /// The system does not say, or nobody has chosen yet.
    Unknown,
}

/// What came of the wish to be the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// It is done.
    Done,
    /// The system's settings are open, and the user chooses there.
    InSettings,
    /// GPUI has to ask the system (macOS), which then asks the user.
    AskSystem,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The system knows no installed Kastell it could start for a link.
    NotInstalled,
    /// Anything else, in the words of the system.
    Failed(String),
}

/// The system's side. Tests put their own in place, so that they never change
/// the computer they run on. The calls may block.
pub trait MailPrograms: Send + Sync {
    fn status(&self) -> Status;
    fn request(&self) -> Result<Request, Problem>;
}

/// What Kastell knows about it, for the settings page.
#[derive(Clone)]
pub struct DefaultMail {
    programs: Arc<dyn MailPrograms>,
    status: Status,
    asking: bool,
}

impl Global for DefaultMail {}

impl DefaultMail {
    pub fn new(programs: Arc<dyn MailPrograms>) -> Self {
        Self { programs, status: Status::Unknown, asking: false }
    }
}

/// Offers the settings page, for the system Kastell runs on.
pub fn init(cx: &mut App) {
    cx.set_global(DefaultMail::new(Arc::new(system::System)));
}

/// Whether there is something to set.
pub fn is_offered(cx: &App) -> bool {
    cx.has_global::<DefaultMail>()
}

/// What was last found out.
pub fn status(cx: &App) -> Status {
    cx.try_global::<DefaultMail>().map_or(Status::Unknown, |mail| mail.status)
}

fn blocking<T: Send + 'static, W: FnOnce(&dyn MailPrograms) -> T + Send + 'static>(
    cx: &App,
    work: W,
) -> impl Future<Output = T> + 'static + use<T, W> {
    let programs = cx.global::<DefaultMail>().programs.clone();
    let state = cx.global::<AppState>().clone();
    async move {
        let asked = state.run(async move { tokio::task::spawn_blocking(move || work(&*programs)).await });
        asked.await.expect("asking the system does not panic")
    }
}

/// Asks the system again, for example when the user returns from its settings.
pub fn refresh(cx: &mut App) {
    if !is_offered(cx) {
        return;
    }
    let status = blocking(cx, |programs| programs.status());
    cx.spawn(async move |cx| {
        let status = status.await;
        cx.update(|cx| set_status(status, cx));
    })
    .detach();
}

fn set_status(status: Status, cx: &mut App) {
    if cx.global::<DefaultMail>().status != status {
        cx.global_mut::<DefaultMail>().status = status;
        cx.refresh_windows();
    }
}

fn set_asking(asking: bool, cx: &mut App) {
    cx.global_mut::<DefaultMail>().asking = asking;
    cx.refresh_windows();
}

/// Makes Kastell the default, as far as the system lets it, and tells the
/// user what came of it or what is left to do.
pub fn make_default(cx: &mut App) {
    if !is_offered(cx) || cx.global::<DefaultMail>().asking {
        return;
    }
    set_asking(true, cx);
    let request = blocking(cx, |programs| programs.request());
    cx.spawn(async move |cx| {
        let mut outcome = request.await;
        if outcome == Ok(Request::AskSystem) {
            // Comes back once the user has answered the system's question.
            let answer = cx.update(|cx| cx.register_url_scheme("mailto"));
            outcome = answer.await.map(|()| Request::Done).map_err(|error| Problem::Failed(error.to_string()));
        }
        let status = cx.update(|cx| blocking(cx, |programs| programs.status())).await;
        cx.update(|cx| {
            set_asking(false, cx);
            set_status(status, cx);
            match outcome {
                Ok(Request::InSettings) => toast::info(t(cx, "default-mail-choose"), cx),
                Ok(_) if status == Status::Kastell => toast::success(t(cx, "default-mail-done"), cx),
                Ok(_) => toast::error(t(cx, "default-mail-unchanged"), cx),
                Err(Problem::NotInstalled) => toast::error(t(cx, "default-mail-not-installed"), cx),
                Err(Problem::Failed(reason)) => {
                    tracing::warn!(%reason, "Kastell did not become the default mail program");
                    toast::error(t_args(cx, "default-mail-failed", &[("details", &reason)]), cx);
                }
            }
        });
    })
    .detach();
}

/// The settings page: whether Kastell is the default, and the button for it.
pub fn render_page(cx: &mut Context<MainWindow>) -> AnyElement {
    let theme = cx.theme().clone();
    let asking = cx.try_global::<DefaultMail>().is_some_and(|mail| mail.asking);
    let status = status(cx);
    let line = match status {
        Status::Kastell => Some((IconName::CircleCheck, theme.success, "default-mail-is-kastell")),
        Status::Other => Some((IconName::Info, theme.muted_foreground, "default-mail-is-other")),
        Status::Unknown => None,
    };
    let line = line.map(|(icon, color, key)| {
        let text: SharedString = t(cx, key);
        div()
            .id("default-mail-status")
            .role(Role::Status)
            .test_support()
            .aria_label(text.clone())
            .flex()
            .items_center()
            .gap_2()
            .child(Icon::new(icon).text_color(color))
            .child(div().flex_1().min_w_0().child(text))
    });
    let button = (status != Status::Kastell).then(|| {
        let button = Button::new("default-mail-set")
            .primary()
            .label(t(cx, "default-mail-set"))
            .disabled(asking)
            .on_click(|_, _, cx| make_default(cx))
            .access_key(t(cx, "default-mail-set"));
        let hint = cfg!(windows)
            .then(|| div().text_sm().text_color(theme.muted_foreground).child(t(cx, "default-mail-windows-hint")));
        div().flex().flex_col().gap_2().child(div().flex().child(button)).children(hint)
    });
    let title = t(cx, "default-mail-title");
    let card = settings_card(
        "default-mail-settings",
        t(cx, "default-mail-card"),
        Some(t(cx, "default-mail-hint")),
        div().flex().flex_col().gap_4().children(line).children(button),
        cx,
    );
    settings_section("default-mail-page", title, None, vec![card.into_any_element()], cx)
}

/// The names under which the Windows setup registers Kastell.
#[cfg(any(windows, test))]
mod registered {
    /// The entry in `Software\RegisteredApplications`.
    pub const APP: &str = "Kastell";
    /// The class Windows starts for a mail link once Kastell is the default.
    pub const PROG_ID: &str = "Kastell.Url.mailto";
}

/// Reads the user's choice from what Windows keeps about it. Newer versions
/// of Windows keep two, and which one counts is up to them: where they differ,
/// nobody but Windows knows.
#[cfg(any(windows, test))]
fn windows_status(choices: &[Option<String>]) -> Status {
    let mut choices = choices.iter().flatten();
    let Some(first) = choices.next() else { return Status::Unknown };
    if choices.any(|choice| choice != first) {
        Status::Unknown
    } else if first == registered::PROG_ID {
        Status::Kastell
    } else {
        Status::Other
    }
}

#[cfg(windows)]
mod system {
    use windows_registry::CURRENT_USER;

    use super::{MailPrograms, Problem, Request, Status, registered, windows_status};

    pub struct System;

    const CHOICE: &str = r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\mailto";

    /// A missing entry is the normal case: nobody has chosen.
    fn text(key: &str, name: &str) -> Option<String> {
        CURRENT_USER.open(key).and_then(|key| key.get_string(name)).ok()
    }

    impl MailPrograms for System {
        fn status(&self) -> Status {
            let latest = text(&format!(r"{CHOICE}\UserChoiceLatest\ProgId"), "ProgId")
                .or_else(|| text(&format!(r"{CHOICE}\UserChoiceLatest"), "ProgId"));
            windows_status(&[latest, text(&format!(r"{CHOICE}\UserChoice"), "ProgId")])
        }

        fn request(&self) -> Result<Request, Problem> {
            // Without the setup's entries the settings do not list Kastell.
            if text(r"Software\RegisteredApplications", registered::APP).is_none() {
                return Err(Problem::NotInstalled);
            }
            // Windows 11 shows Kastell's own page, Windows 10 the list of
            // default programs, where mail comes first.
            let page = format!("ms-settings:defaultapps?registeredAppUser={}", registered::APP);
            open::that_detached(page).map_err(|error| Problem::Failed(error.to_string()))?;
            Ok(Request::InSettings)
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSBundle, NSString, NSURL};

    use super::{MailPrograms, Problem, Request, Status};
    use crate::update::InstallKind;

    pub struct System;

    impl MailPrograms for System {
        fn status(&self) -> Status {
            let Some(link) = NSURL::URLWithString(&NSString::from_str("mailto:")) else { return Status::Unknown };
            let program = NSWorkspace::sharedWorkspace()
                .URLForApplicationToOpenURL(&link)
                .and_then(|app| NSBundle::bundleWithURL(&app))
                .and_then(|bundle| bundle.bundleIdentifier());
            match program {
                Some(id) if id.to_string() == crate::IDENTIFIER => Status::Kastell,
                Some(_) => Status::Other,
                None => Status::Unknown,
            }
        }

        fn request(&self) -> Result<Request, Problem> {
            // Links must not depend on a disk image that is still open.
            match InstallKind::detect() {
                InstallKind::SelfUpdate => Ok(Request::AskSystem),
                InstallKind::Manual => Err(Problem::NotInstalled),
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use std::io::Read;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::linux::Desktop;
    use super::{MailPrograms, Problem, Request, Status};

    pub struct System;

    /// `xdg-mime` asks the desktop in some cases, which may not answer.
    const LIMIT: Duration = Duration::from_secs(10);

    fn desktop() -> Option<Desktop> {
        let data_home = dirs::data_dir()?;
        let system = std::env::var("XDG_DATA_DIRS").ok().filter(|dirs| !dirs.is_empty());
        let system = system.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        Some(Desktop {
            data_home,
            data_dirs: std::env::split_paths(&system).collect(),
            appimage: std::env::var_os("APPIMAGE").map(PathBuf::from),
            run,
        })
    }

    impl MailPrograms for System {
        fn status(&self) -> Status {
            desktop().map_or(Status::Unknown, |desktop| desktop.status())
        }

        fn request(&self) -> Result<Request, Problem> {
            desktop().ok_or(Problem::NotInstalled)?.make_default()
        }
    }

    /// Runs a small program that prints next to nothing.
    fn run(program: &str, args: &[&str]) -> Result<String, String> {
        run_within(LIMIT, program, args)
    }

    fn run_within(limit: Duration, program: &str, args: &[&str]) -> Result<String, String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("{program}: {error}"))?;
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
                outcome => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(match outcome {
                        Err(error) => format!("{program}: {error}"),
                        Ok(_) => format!("{program}: no answer"),
                    });
                }
            }
        };
        if !status.success() {
            return Err(format!("{program}: {status}"));
        }
        let mut text = String::new();
        if let Some(mut stdout) = child.stdout.take() {
            stdout.read_to_string(&mut text).map_err(|error| format!("{program}: {error}"))?;
        }
        Ok(text)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn does_not_wait_forever() {
            assert_eq!(run_within(LIMIT, "echo", &["kastell.desktop"]).unwrap(), "kastell.desktop\n");
            assert!(run_within(LIMIT, "false", &[]).is_err());
            assert!(run_within(LIMIT, "kastell-has-no-such-program", &[]).is_err());
            let error = run_within(Duration::from_millis(50), "sleep", &["60"]).unwrap_err();
            assert!(error.ends_with("no answer"), "{error}");
        }
    }
}

/// Desktops that follow the freedesktop.org standards.
#[cfg(any(test, not(any(windows, target_os = "macos"))))]
pub(crate) mod linux {
    use std::path::{Path, PathBuf};

    use super::{Problem, Request, Status};

    const SCHEME: &str = "x-scheme-handler/mailto";
    /// The desktop entry of the .deb and .rpm packages.
    const PACKAGE_ENTRY: &str = "kastell.desktop";
    /// The one Kastell writes for an AppImage, which brings none along. It has
    /// a name of its own, so that it never hides that of a package.
    const APPIMAGE_ENTRY: &str = "kastell-appimage.desktop";
    const ICON: &[u8] = include_bytes!("../icons/256x256.png");

    pub struct Desktop {
        pub data_home: PathBuf,
        pub data_dirs: Vec<PathBuf>,
        /// The AppImage Kastell runs from.
        pub appimage: Option<PathBuf>,
        /// Runs a program and returns what it prints.
        pub run: fn(&str, &[&str]) -> Result<String, String>,
    }

    impl Desktop {
        fn entry(&self) -> &'static str {
            if self.appimage.is_some() { APPIMAGE_ENTRY } else { PACKAGE_ENTRY }
        }

        fn appimage_entry_path(&self) -> PathBuf {
            self.data_home.join("applications").join(APPIMAGE_ENTRY)
        }

        /// Whether the desktop finds an entry that starts this Kastell.
        fn is_installed(&self) -> bool {
            match &self.appimage {
                Some(appimage) => {
                    // After the file was moved, the entry is of no use.
                    let written = std::fs::read_to_string(self.appimage_entry_path());
                    written.is_ok_and(|text| text == appimage_entry(appimage))
                }
                None => std::iter::once(&self.data_home)
                    .chain(&self.data_dirs)
                    .any(|dir| dir.join("applications").join(PACKAGE_ENTRY).is_file()),
            }
        }

        pub fn status(&self) -> Status {
            match (self.run)("xdg-mime", &["query", "default", SCHEME]) {
                Ok(entry) if entry.trim().is_empty() => Status::Unknown,
                Ok(entry) if entry.trim() == self.entry() && self.is_installed() => Status::Kastell,
                Ok(_) => Status::Other,
                Err(error) => {
                    // The page then says nothing about it, and the button
                    // shows what is wrong.
                    tracing::info!(%error, "could not ask for the default mail program");
                    Status::Unknown
                }
            }
        }

        pub fn make_default(&self) -> Result<Request, Problem> {
            if let Some(appimage) = &self.appimage {
                self.install_appimage(appimage).map_err(|error| Problem::Failed(error.to_string()))?;
            }
            if !self.is_installed() {
                return Err(Problem::NotInstalled);
            }
            (self.run)("xdg-mime", &["default", self.entry(), SCHEME]).map_err(Problem::Failed)?;
            Ok(Request::Done)
        }

        fn install_appimage(&self, appimage: &Path) -> std::io::Result<()> {
            let icons = self.data_home.join("icons/hicolor/256x256/apps");
            std::fs::create_dir_all(&icons)?;
            std::fs::write(icons.join("kastell-appimage.png"), ICON)?;
            let entry = self.appimage_entry_path();
            let applications = self.data_home.join("applications");
            std::fs::create_dir_all(&applications)?;
            std::fs::write(entry, appimage_entry(appimage))?;
            // Some desktops list programs from this cache. Without the tool
            // there is no cache either.
            if let Err(error) = (self.run)("update-desktop-database", &[&applications.to_string_lossy()]) {
                tracing::info!(%error, "the desktop's list of programs was not refreshed");
            }
            Ok(())
        }
    }

    /// The desktop entry for an AppImage. Once the file is gone, desktops
    /// ignore the entry because of `TryExec`.
    fn appimage_entry(appimage: &Path) -> String {
        let path = appimage.to_string_lossy();
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Kastell\n\
             Exec={} %U\n\
             TryExec={}\n\
             Icon=kastell-appimage\n\
             StartupWMClass={}\n\
             Categories=Network;Email;\n\
             MimeType={SCHEME};\n\
             Terminal=false\n",
            escape(&quote(&path)),
            escape(&path),
            crate::APP_ID,
        )
    }

    /// One argument of an `Exec` line.
    pub(crate) fn quote(argument: &str) -> String {
        let mut quoted = String::from('"');
        for c in argument.chars() {
            match c {
                '"' | '`' | '$' | '\\' => quoted.extend(['\\', c]),
                '%' => quoted.push_str("%%"),
                _ => quoted.push(c),
            }
        }
        quoted.push('"');
        quoted
    }

    /// Any value of a desktop entry.
    pub(crate) fn escape(value: &str) -> String {
        value.replace('\\', r"\\").replace('\n', r"\n").replace('\r', r"\r").replace('\t', r"\t")
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn desktop(dir: &Path, run: fn(&str, &[&str]) -> Result<String, String>) -> Desktop {
            Desktop { data_home: dir.join("home"), data_dirs: vec![dir.join("system")], appimage: None, run }
        }

        fn install_package(dir: &Path) {
            let applications = dir.join("system/applications");
            std::fs::create_dir_all(&applications).unwrap();
            std::fs::write(applications.join(PACKAGE_ENTRY), "[Desktop Entry]\n").unwrap();
        }

        #[test]
        fn an_installed_package_becomes_the_default() {
            let dir = tempfile::tempdir().unwrap();
            let desktop = desktop(dir.path(), |program, args| {
                assert_eq!((program, args), ("xdg-mime", &["default", "kastell.desktop", SCHEME][..]));
                Ok(String::new())
            });
            assert_eq!(desktop.make_default(), Err(Problem::NotInstalled), "links would lead nowhere");
            install_package(dir.path());
            assert_eq!(desktop.make_default(), Ok(Request::Done));
        }

        #[test]
        fn says_which_program_is_the_default() {
            let dir = tempfile::tempdir().unwrap();
            install_package(dir.path());
            let status = |run| desktop(dir.path(), run).status();
            assert_eq!(status(|_, _| Ok("kastell.desktop\n".into())), Status::Kastell);
            assert_eq!(status(|_, _| Ok("thunderbird.desktop\n".into())), Status::Other);
            assert_eq!(status(|_, _| Ok("\n".into())), Status::Unknown);
            assert_eq!(status(|_, _| Err("xdg-mime: not found".into())), Status::Unknown);
        }

        #[test]
        fn a_failure_keeps_its_reason() {
            let dir = tempfile::tempdir().unwrap();
            install_package(dir.path());
            let desktop = desktop(dir.path(), |_, _| Err("xdg-mime: not found".into()));
            assert_eq!(desktop.make_default(), Err(Problem::Failed("xdg-mime: not found".into())));
        }

        #[test]
        fn an_appimage_brings_its_own_entry() {
            let dir = tempfile::tempdir().unwrap();
            // The entry of a package belongs to another copy.
            install_package(dir.path());
            let mut desktop = desktop(dir.path(), |_, _| Ok("kastell-appimage.desktop\n".into()));
            desktop.appimage = Some("/home/ada/My Apps/Kastell.AppImage".into());
            assert_eq!(desktop.status(), Status::Other, "nothing is written yet");
            assert_eq!(desktop.make_default(), Ok(Request::Done));
            assert_eq!(desktop.status(), Status::Kastell);
            let entry = std::fs::read_to_string(desktop.appimage_entry_path()).unwrap();
            assert!(entry.contains("\nExec=\"/home/ada/My Apps/Kastell.AppImage\" %U\n"), "{entry}");
            assert!(entry.contains("\nTryExec=/home/ada/My Apps/Kastell.AppImage\n"), "{entry}");
            assert!(entry.contains("\nMimeType=x-scheme-handler/mailto;\n"), "{entry}");
            assert!(dir.path().join("home/icons/hicolor/256x256/apps/kastell-appimage.png").is_file());

            desktop.appimage = Some("/home/ada/Kastell.AppImage".into());
            assert_eq!(desktop.status(), Status::Other, "the entry still leads to the old place");
            assert_eq!(desktop.make_default(), Ok(Request::Done));
            assert_eq!(desktop.status(), Status::Kastell);
        }

        #[test]
        fn special_characters_in_paths_are_no_commands() {
            assert_eq!(escape(&quote(r#"/a "b" $c `d` 100%"#)), r#""/a \\"b\\" \\$c \\`d\\` 100%%""#);
            assert_eq!(escape("/a\nExec=evil"), r"/a\nExec=evil");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_knows_the_choice_only_if_it_is_clear() {
        let kastell = || Some(registered::PROG_ID.to_owned());
        let other = || Some("ChromeHTML".to_owned());
        assert_eq!(windows_status(&[None, None]), Status::Unknown);
        assert_eq!(windows_status(&[None, kastell()]), Status::Kastell);
        assert_eq!(windows_status(&[kastell(), kastell()]), Status::Kastell);
        assert_eq!(windows_status(&[None, other()]), Status::Other);
        assert_eq!(windows_status(&[kastell(), other()]), Status::Unknown);
    }

    /// The setup writes the entries, and this module looks for them.
    #[test]
    fn the_windows_setup_uses_the_same_names() {
        let manifest = include_str!("../Cargo.toml");
        assert!(manifest.contains(&format!("!define MAILPROGID \"{}\"", registered::PROG_ID)));
        assert!(manifest.contains(&format!("product-name = \"{}\"", registered::APP)));
        assert!(manifest.contains(r#"WriteRegStr SHCTX "Software\RegisteredApplications" "${PRODUCTNAME}""#));
    }
}
