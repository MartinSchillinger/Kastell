//! Tells the user that a change in the settings is saved, and takes it back.
//!
//! The settings pages run their changes through [`track`], or report them
//! with [`announce`]. The main window then shows a notice with "Undo".
//! Choices made while working, such as column widths, are saved in the same
//! file but say nothing.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{App, Context, SharedString, Task, Window};
use kastell_core::Error;
use kastell_core::account::{Account, AccountId, SyncSettings};
use kastell_core::mcp::Access;
use kastell_core::receipt::ReceiptPolicy;
use kastell_core::service::Kastell;

use crate::account_settings::AccountSettingsView;
use crate::i18n::t;
use crate::settings_file::{self, Section, Setting, SettingsFile};
use crate::state::AppState;
use crate::theme::{self, AppearanceSetting};
use crate::theme_settings::error_text;
use crate::themes::{self, Picks, ThemeLibrary};
use crate::{autostart, toast};

/// A change of a setting that is saved.
pub struct SettingChange {
    /// Several changes of the same control in a row are undone together.
    /// `None` keeps each on its own.
    pub(crate) control: Option<SharedString>,
    /// What the notice says instead of "Settings saved".
    pub(crate) text: Option<SharedString>,
    pub(crate) undo: Option<Undo>,
}

impl SettingChange {
    /// A change that cannot be taken back.
    pub fn for_good() -> Self {
        Self { control: None, text: None, undo: None }
    }

    pub fn new(control: impl Into<Option<SharedString>>, undo: Undo) -> Self {
        Self { control: control.into(), text: None, undo: Some(undo) }
    }

    /// Says what happened in words of its own (a translation).
    #[must_use]
    pub fn saying(mut self, key: &str, cx: &App) -> Self {
        self.text = Some(t(cx, key));
        self
    }
}

/// What "Undo" came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undone {
    Done,
    /// It was changed again somewhere else, and stays as it is.
    ChangedElsewhere,
    /// The user has been told why.
    Failed,
    /// The same, but it can be tried again, for example because the server
    /// could not be reached.
    TryAgain,
}

/// Something that takes a change back with the core.
type CoreWork = dyn Fn(&mut Window, &mut App) -> Task<Undone>;

/// How to take a change back.
#[derive(Clone)]
pub enum Undo {
    Values(ValuesUndo),
    Theme(Box<ThemeUndo>),
    /// Switches the start with the system to this.
    Autostart(bool),
    /// How often an account is checked for news.
    Sync {
        account: AccountId,
        before: SyncSettings,
        after: SyncSettings,
    },
    /// What AI assistants may do with an account.
    Access {
        account: AccountId,
        before: Access,
        after: Access,
    },
    /// What happens when a message asks for a read receipt.
    Receipts {
        account: AccountId,
        before: ReceiptPolicy,
        after: ReceiptPolicy,
    },
    /// Anything else about an account, on its server or in the database.
    Core(Rc<CoreWork>),
}

impl Undo {
    /// Takes a change back with `work` of the core. It has to fail with
    /// [`Error::ChangedElsewhere`] if it would overwrite another change, and
    /// may run several times. Then `then` shows what is saved now.
    pub fn with_core<T, F>(
        work: impl Fn(Arc<Kastell>) -> F + 'static,
        then: impl Fn(T, &mut Window, &mut App) + 'static,
    ) -> Self
    where
        T: Send + 'static,
        F: Future<Output = kastell_core::Result<T>> + Send + 'static,
    {
        let then = Rc::new(then);
        Self::Core(Rc::new(move |window, cx| {
            let state = cx.global::<AppState>().clone();
            let task = state.run(work(state.core.clone()));
            let then = then.clone();
            window.spawn(cx, async move |cx| {
                let result = task.await;
                let undone = cx.update(|window, cx| match result {
                    Ok(value) => {
                        then(value, window, cx);
                        Undone::Done
                    }
                    Err(error) => not_undone(&error, cx),
                });
                undone.unwrap_or(Undone::Failed) // the window is gone, and the notice with it
            })
        }))
    }

    /// Whether it may take a while.
    pub(crate) fn is_slow(&self) -> bool {
        matches!(self, Self::Core(_))
    }

    /// Also takes back an `earlier` change of the same control. `None` if
    /// everything is as it was before both.
    pub(crate) fn with(self, earlier: Self) -> Option<Self> {
        match (self, earlier) {
            (Self::Values(own), Self::Values(earlier)) => own.with(&earlier).map(Self::Values),
            (Self::Theme(own), Self::Theme(earlier)) => own.with(*earlier).map(|undo| Self::Theme(Box::new(undo))),
            (Self::Autostart(own), Self::Autostart(earlier)) if own != earlier => None,
            (Self::Sync { account, before, after }, Self::Sync { before: first, after: between, .. })
                if before == between =>
            {
                (first != after).then_some(Self::Sync { account, before: first, after })
            }
            (Self::Access { account, before, after }, Self::Access { before: first, after: between, .. })
                if before == between =>
            {
                (first != after).then_some(Self::Access { account, before: first, after })
            }
            (Self::Receipts { account, before, after }, Self::Receipts { before: first, after: between, .. })
                if before == between =>
            {
                (first != after).then_some(Self::Receipts { account, before: first, after })
            }
            (own, _) => Some(own),
        }
    }

    pub(crate) fn run(self, window: &mut Window, cx: &mut App) -> Task<Undone> {
        match self {
            Self::Values(undo) => Task::ready(undo.run(window, cx)),
            Self::Theme(undo) => Task::ready(undo.run(window, cx)),
            Self::Autostart(on) => autostart::switch_back(on, cx),
            Self::Sync { account, before, after } => {
                let changed = cx.global::<AppState>().core.set_sync(account, before, after);
                Task::ready(account_put_back(changed, cx))
            }
            Self::Receipts { account, before, after } => {
                let changed = cx.global::<AppState>().core.set_receipts(account, before, after);
                Task::ready(account_put_back(changed, cx))
            }
            Self::Access { account, before, after } => {
                Task::ready(match cx.global::<AppState>().core.undo_mcp_access(account, before, after) {
                    Ok(()) => {
                        cx.defer(move |cx| {
                            with_account_settings(account, cx, |view, cx| view.show_mcp_access(before, cx));
                        });
                        Undone::Done
                    }
                    Err(error) => not_undone(&error, cx),
                })
            }
            Self::Core(undo) => undo(window, cx),
        }
    }
}

/// Does something with an account's settings if they were opened.
pub fn with_account_settings(
    account: AccountId,
    cx: &mut App,
    then: impl FnOnce(&mut AccountSettingsView, &mut Context<AccountSettingsView>),
) {
    crate::update_main_window(cx, |main, cx| {
        if let Some(view) = main.account_settings(account).cloned() {
            view.update(cx, then);
        }
    });
}

/// Shows an account as it is after "Undo".
fn account_put_back(changed: kastell_core::Result<Account>, cx: &mut App) -> Undone {
    match changed {
        Ok(account) => {
            cx.defer(move |cx| {
                crate::update_main_window(cx, |main, cx| main.account_changed(&account, cx));
            });
            Undone::Done
        }
        Err(error) => not_undone(&error, cx),
    }
}

fn not_undone(error: &Error, cx: &mut App) -> Undone {
    if matches!(error, Error::ChangedElsewhere) {
        return Undone::ChangedElsewhere;
    }
    toast::failed("setting-undo-failed", error, cx);
    Undone::TryAgain
}

/// Puts the values of a group of settings back.
#[derive(Clone)]
pub struct ValuesUndo {
    before: Section,
    after: Section,
    is_current: fn(&Section, &App) -> bool,
    put_back: fn(&Section, &mut App) -> bool,
    /// What has to follow a change of these settings.
    follow: fn(&mut Window, &mut App),
}

fn written<T: Setting>(cx: &App) -> Section {
    let mut section = Section::default();
    settings_file::get::<T>(cx).write(&mut section);
    section
}

fn is_current<T: Setting>(values: &Section, cx: &App) -> bool {
    written::<T>(cx).has(values)
        && !cx.try_global::<SettingsFile>().is_some_and(|file| file.differs(T::SECTION, values))
}

fn put_back<T: Setting>(values: &Section, cx: &mut App) -> bool {
    let mut section = written::<T>(cx);
    section.extend(values.clone());
    settings_file::update::<T>(cx, |setting| *setting = T::read(&section))
}

impl ValuesUndo {
    /// Takes the choices back to `before`; `None` if they are the same.
    fn since<T: Setting>(before: &Section, follow: fn(&mut Window, &mut App), cx: &App) -> Option<Self> {
        let (before, after) = before.changes_to(&written::<T>(cx))?;
        Some(Self { before, after, is_current: is_current::<T>, put_back: put_back::<T>, follow })
    }

    fn with(mut self, earlier: &Self) -> Option<Self> {
        // Something else changed it between the two.
        if !earlier.after.agrees_with(&self.before) {
            return Some(self);
        }
        let mut after = earlier.after.clone();
        after.extend(self.after);
        self.before.extend(earlier.before.clone());
        (self.before, self.after) = self.before.changes_to(&after)?;
        Some(self)
    }

    fn run(&self, window: &mut Window, cx: &mut App) -> Undone {
        if !(self.is_current)(&self.after, cx) {
            return Undone::ChangedElsewhere;
        }
        let saved = (self.put_back)(&self.before, cx);
        (self.follow)(window, cx);
        if saved { Undone::Done } else { Undone::Failed }
    }
}

/// The themes and the light or dark mode at one moment.
#[derive(Clone)]
pub struct ThemeSnapshot {
    pub(crate) picks: Picks,
    appearance: Section,
}

impl ThemeSnapshot {
    /// With `edited`, also what the theme with this id looks like.
    pub fn take(edited: Option<&str>, cx: &App) -> Self {
        Self { picks: themes::library(cx).picks(edited), appearance: written::<AppearanceSetting>(cx) }
    }

    /// The same, with the theme with this id not there yet.
    #[must_use]
    pub fn without(mut self, id: SharedString) -> Self {
        self.picks = self.picks.without(id);
        self
    }

    /// Takes everything back to this moment; `None` if nothing changed.
    pub fn undo(self, cx: &App) -> Option<Undo> {
        let after = themes::library(cx).picks(self.picks.edited());
        let appearance = ValuesUndo::since::<AppearanceSetting>(&self.appearance, theme::refresh, cx);
        (self.picks != after || appearance.is_some())
            .then(|| Undo::Theme(Box::new(ThemeUndo { before: self.picks, after, appearance })))
    }
}

/// Puts back which themes are picked, the edited one, and the mode that
/// moved along.
#[derive(Clone)]
pub struct ThemeUndo {
    before: Picks,
    after: Picks,
    appearance: Option<ValuesUndo>,
}

impl ThemeUndo {
    fn with(mut self, earlier: Self) -> Option<Self> {
        if earlier.after != self.before {
            return Some(self);
        }
        self.before = earlier.before;
        self.appearance = match (self.appearance, earlier.appearance) {
            (Some(own), Some(earlier)) => own.with(&earlier),
            (own, earlier) => own.or(earlier),
        };
        (self.before != self.after || self.appearance.is_some()).then_some(self)
    }

    fn run(&self, window: &mut Window, cx: &mut App) -> Undone {
        if self.appearance.as_ref().is_some_and(|undo| !(undo.is_current)(&undo.after, cx)) {
            return Undone::ChangedElsewhere;
        }
        let undone = match cx.global_mut::<ThemeLibrary>().put_back(&self.before, &self.after) {
            Ok(true) => self.appearance.as_ref().map_or(Undone::Done, |undo| undo.run(window, cx)),
            Ok(false) => Undone::ChangedElsewhere,
            Err(error) => {
                toast::error(error_text(&error, cx), cx);
                Undone::Failed
            }
        };
        theme::refresh(window, cx);
        undone
    }
}

/// Runs a `change` of the choices `T`, which returns whether it was saved,
/// and tells the user so. Nothing is said about choosing what was chosen
/// already. After "Undo", `follow` makes Kastell use the old choices again.
pub fn track<T: Setting>(
    control: impl Into<Option<SharedString>>,
    follow: fn(&mut Window, &mut App),
    cx: &mut App,
    change: impl FnOnce(&mut App) -> bool,
) {
    let before = written::<T>(cx);
    if !change(cx) {
        withdraw(cx);
    } else if let Some(undo) = ValuesUndo::since::<T>(&before, follow, cx) {
        announce(SettingChange::new(control, Undo::Values(undo)), cx);
    }
}

/// For [`track`]: all there is to do is to show the choices.
pub fn show_again(_: &mut Window, cx: &mut App) {
    cx.refresh_windows();
}

/// Tells the user that a change is saved.
pub fn announce(change: SettingChange, cx: &mut App) {
    // The main window may be in the middle of an update.
    cx.defer(move |cx| crate::update_main_window(cx, |main, cx| main.show_setting_saved(change, cx)));
}

/// A change was not saved: "Undo" would take back the one before it.
pub fn withdraw(cx: &mut App) {
    cx.defer(|cx| crate::update_main_window(cx, |main, cx| main.forget_setting_saved(cx)));
}
