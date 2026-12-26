//! The main window: accounts and mailboxes on the left, content on the right.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::command::{Command, CommandState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Icon, Sizable};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::Disableable;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, ClickEvent, Context, Div, DragMoveEvent, Entity, ExternalPaths,
    FocusHandle, Focusable, FontWeight, IntoElement, MouseButton, ParentElement, Pixels, PlatformInput, Rems, Render,
    Role, ScrollHandle, SharedString, Stateful, Styled, Subscription, Task, TestSupportExt, Window, div, img,
    prelude::*,
};
use kastell_core::account::{Account, AccountId, Server};
use kastell_core::compose::Draft;
use kastell_core::mailto::MailtoLink;
use kastell_core::mcp::{Action, Request};
use kastell_core::model::{Mailbox, MailboxPlace, MailboxRole, SentMessage, keyword};
use kastell_core::service::KeptDraft;
use kastell_core::sync::{SyncEvent, SyncPart};

use crate::a11y::Pressable;
use crate::access_keys::{self, AccessKeys as _, AccessTarget};
use crate::account_settings::{AccountPage, AccountSettingsView, SettingsEvent, settings_card, settings_section};
use crate::add_account::{AddAccountEvent, AddAccountView};
use crate::background;
use crate::calendar_view::{CalendarMode, CalendarView};
use crate::commands;
use crate::compose_view::{ComposeEvent, ComposeMode, ComposeView, UNDO_SECS};
use crate::contacts_view::{ContactsEvent, ContactsView};
use crate::file_picker::{FilePickerEvent, FilePickerView, PickFor};
use crate::files_view::FilesView;
use crate::folder_name::folder_name;
use crate::global_search::GlobalSearchView;
use crate::i18n::{t, t_args};
use crate::layout::{self, Pane};
use crate::logging;
use crate::mail_view::{DraggedThreads, MailView, MailViewEvent, ReplyKind};
use crate::notifications;
use crate::page_scroll::PageScroll;
use crate::share_folder::{ShareFolderEvent, ShareFolderView};
use crate::shortcut_settings::ShortcutsView;
use crate::sidebar_settings::{sidebar_settings, update_sidebar_settings};
use crate::state::AppState;
use crate::text_size::{SmallestText as _, sized, sized_px};
use crate::theme;
use crate::theme_settings::ThemesView;
use crate::toast;
use crate::tray;
use crate::update::{self, Available, InstallKind};

mod account_moves;
mod all_inboxes;
mod current_place;
mod delete_question;
mod deleting;
pub mod folder_moves;
mod front;
mod general_settings;
mod global_search;
mod hidden_folders;
mod move_dialog;
mod palette;
mod setting_saved;
mod settings;
mod shortcuts_dialog;
mod sidebar;
mod snooze_dialog;
mod snoozing;
mod sync;
mod unsaved_settings;
pub use front::{LeaveChoice, Unsaved};

pub(crate) use sync::{account_problem, sign_in_problem};

/// How often the window looks for requests from AI assistants.
pub const MCP_POLL: Duration = Duration::from_secs(2);

/// How often the storage of an account is checked: its quota, and
/// whether the server still encrypts stored mail as Kastell set it up.
const STORAGE_CHECK_EVERY: Duration = Duration::from_secs(30 * 60);

/// From this share of the storage limit on, the sidebar shows how full the
/// account is.
const STORAGE_SIDEBAR_FROM: f64 = 0.8;

/// What Kastell last found out about an account's storage.
#[derive(Default)]
struct StorageCheck {
    checked: Option<std::time::Instant>,
    /// The fullest storage limit, if the server sets one.
    quota: Option<kastell_core::model::Quota>,
    /// The day (since 1970) the user was last warned that space runs out.
    warned_full: Option<u64>,
    /// Whether the user was told that encryption at rest was turned off.
    warned_encryption: bool,
}

fn today() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400)
}

/// A newer version of Kastell, as the bar at the top shows it.
#[derive(Debug, Clone)]
pub enum UpdateStatus {
    Available { update: Available, kind: InstallKind },
    Installing { version: String },
    Failed { update: Available, kind: InstallKind, error: SharedString },
}

/// A page of the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    /// Light, dark or like the system.
    Appearance,
    /// The color themes for light and dark mode.
    Themes,
    /// The language of Kastell itself.
    Language,
    /// What closing the window does, and a test notification.
    Window,
    /// The keyboard shortcuts.
    Shortcuts,
    /// Whether mail links open in Kastell.
    DefaultMail,
    /// The version, and a button to look for updates.
    About,
    Account(AccountId, AccountPage),
}

/// A search for updates the user started from the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    Idle,
    Checking,
    UpToDate,
    Failed(SharedString),
}

/// The part of the app the navigation bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Mail,
    Contacts,
    Calendar,
    /// The file storage on the server, for accounts that have one.
    Files,
}

/// An account with its mailboxes as shown in the sidebar.
#[derive(Debug, Clone)]
pub struct AccountEntry {
    pub account: Account,
    pub mailboxes: Vec<Mailbox>,
}

/// The bar shown after sending, while the server still holds the message.
pub struct Toast {
    pub undo: Option<(Account, SentMessage, Draft)>,
    pub message: SharedString,
    _timer: Task<()>,
}

pub struct MainWindow {
    accounts: Vec<AccountEntry>,
    selected: Option<(AccountId, String)>,
    /// The folder in `selected` was opened among the favorites.
    opened_by_favorite: bool,
    /// The sidebar folder under the pointer, which shows its star.
    hovered_folder: Option<SharedString>,
    /// Folders that are dragged or on their way to another place.
    folder_moves: folder_moves::FolderMoves,
    /// The account that is dragged to another place.
    account_moves: account_moves::AccountMoves,
    mail_view: Option<(Entity<MailView>, Subscription)>,
    add_account: Option<(Entity<AddAccountView>, Subscription)>,
    folder_dialog: Option<FolderDialog>,
    /// The dialog that shares a folder with other users.
    share_folder: Option<(Entity<ShareFolderView>, Subscription)>,
    file_picker: Option<(Entity<FilePickerView>, Subscription)>,
    compose: Option<(Entity<ComposeView>, Subscription)>,
    /// Compose panes that were left while they still had work to do.
    busy_compose: Vec<(Entity<ComposeView>, Subscription)>,
    /// Drafts whose latest text is only on this device.
    kept_drafts: Vec<KeptDraft>,
    /// The settings of accounts that were opened. They keep what was typed
    /// and not saved.
    account_settings: HashMap<AccountId, (Entity<AccountSettingsView>, Subscription)>,
    unsaved_notice: Option<unsaved_settings::UnsavedNotice>,
    settings_page: Option<SettingsPage>,
    /// The accounts whose pages the settings menu shows. All are folded
    /// away at first.
    unfolded_accounts: BTreeSet<AccountId>,
    /// The accounts whose hidden folders the sidebar shows for now.
    revealed_folders: BTreeSet<AccountId>,
    /// The themes page, kept while the settings are open so the editor
    /// stays where the user left it.
    themes: Option<(Entity<ThemesView>, Subscription)>,
    /// Whether the theme editor was open when last looked at.
    edits_theme: bool,
    /// Where the general settings are scrolled to.
    general_scroll: PageScroll<SettingsPage>,
    /// The marked entry of the settings menu has to come into sight.
    menu_follows: Rc<Cell<bool>>,
    /// The list of shortcuts, while it is open.
    shortcuts: Option<(Entity<ShortcutsView>, Subscription)>,
    section: Section,
    contacts: Option<(Entity<ContactsView>, Subscription)>,
    files: Option<Entity<FilesView>>,
    /// Accounts whose server keeps files for them.
    file_accounts: std::collections::HashSet<AccountId>,
    calendar: Option<Entity<CalendarView>>,
    toast: Option<Toast>,
    /// What was deleted a moment ago and can still be brought back.
    deleted: Option<deleting::DeletedNotice>,
    /// What was snoozed a moment ago.
    snoozed_notice: Option<snoozing::SnoozedNotice>,
    /// The change in the settings that was saved a moment ago.
    setting_notice: Option<setting_saved::SettingNotice>,
    /// How many notices with "Undo" there were, to tell which is the last.
    notices: u64,
    /// How many conversations are snoozed in all accounts.
    snoozed_count: usize,
    mcp_requests: Vec<Request>,
    /// Whether reading them failed last time.
    mcp_requests_failed: bool,
    /// Where the message in the request of an assistant is scrolled to.
    mcp_scroll: ScrollHandle,
    _mcp_poll: Task<()>,
    update: Option<UpdateStatus>,
    /// The version the user put off with "Later"; not shown again.
    update_dismissed: Option<String>,
    _update_checks: Option<Task<()>>,
    update_check: UpdateCheck,
    _manual_check: Option<Task<()>>,
    storage: HashMap<AccountId, StorageCheck>,
    _sync_events: Task<()>,
    _unreadable: Task<()>,
    _appearance: Subscription,
    _activation: Subscription,
    _moved: Subscription,
    /// The window this view fills, to tell whether it is in front.
    window: AnyWindowHandle,
    /// Where keyboard shortcuts arrive when no field has the focus.
    focus_handle: FocusHandle,
    palette: Option<(Entity<CommandState>, FocusHandle)>,
    /// The dialog that searches everything.
    global_search: Option<(Entity<GlobalSearchView>, Subscription)>,
    /// The dialog that asks for the folder to move conversations to.
    move_dialog: Option<move_dialog::MoveDialog>,
    /// The dialog that asks until when to snooze conversations.
    snooze_dialog: Option<snooze_dialog::SnoozeDialog>,
    delete_question: Option<delete_question::DeleteQuestion>,
    /// The overview of all shortcuts.
    shortcuts_dialog: Option<shortcuts_dialog::ShortcutsDialog>,
    /// The question what to do with something unsaved.
    leave_question: Option<front::LeaveQuestion>,
    _focus_lost: Subscription,
    /// The question whether to quit or keep running in the tray.
    pub close_prompt: Option<crate::closing::ClosePrompt>,
}

impl Focusable for MainWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MainWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = theme::follow_system(window, cx);
        let mut events = cx.global::<AppState>().sync.subscribe();
        let sync_events = cx.spawn(async move |this, cx| {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "sync events were missed");
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                };
                if this.update(cx, |this, cx| this.on_sync_event(event, cx)).is_err() {
                    return;
                }
            }
        });
        // The MCP server is a separate program; it leaves its requests in
        // the shared database.
        let mcp_poll = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.refresh_mcp_requests(cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(MCP_POLL).await;
            }
        });
        let update_checks = cx.global::<AppState>().updates.clone().map(|source| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(update::FIRST_CHECK_DELAY).await;
                loop {
                    let Ok(state) = this.update(cx, |_, cx| cx.global::<AppState>().clone()) else { return };
                    let found = fetch_update(&state, source.clone()).await;
                    let alive = match found {
                        Ok(Some(found)) => {
                            this.update(cx, |this, cx| this.update_found(found, InstallKind::detect(), cx))
                        }
                        Ok(None) => Ok(()),
                        Err(error) => {
                            tracing::info!(%error, "update check failed");
                            Ok(())
                        }
                    };
                    if alive.is_err() {
                        return;
                    }
                    cx.background_executor().timer(update::CHECK_INTERVAL).await;
                }
            })
        });
        // The window takes over from Kastell's background work, and is where
        // tray, notifications and later starts come to.
        background::stop(cx);
        cx.set_global(crate::MainWindowHandle(Some((window.window_handle(), cx.entity().downgrade()))));
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| crate::closing::should_close(this, window, cx)).unwrap_or(true)
        });
        cx.on_system_notification_response(move |response, cx| {
            notifications::respond(&response, cx);
        });
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        // A closed pane or editor takes the focus with it: give it back to
        // the nearest part still shown, so the keyboard keeps working.
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            let target = window.focus_lost_restore_target(cx).unwrap_or_else(|| this.focus_handle.clone());
            window.focus(&target, cx);
        });
        // The user returns, perhaps from the system's settings.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            access_keys::activation_changed(window, cx);
            if window.is_window_active() {
                this.ask_system(cx);
            }
        });
        let moved = cx.observe_window_bounds(window, |_, window, cx| access_keys::window_moved(window, cx));
        let mut this = Self {
            focus_handle,
            _focus_lost: focus_lost,
            close_prompt: None,
            palette: None,
            global_search: None,
            move_dialog: None,
            snooze_dialog: None,
            delete_question: None,
            shortcuts_dialog: None,
            leave_question: None,
            shortcuts: None,
            window: window.window_handle(),
            accounts: Vec::new(),
            selected: None,
            opened_by_favorite: false,
            hovered_folder: None,
            folder_moves: Default::default(),
            account_moves: Default::default(),
            mail_view: None,
            add_account: None,
            folder_dialog: None,
            share_folder: None,
            file_picker: None,
            compose: None,
            busy_compose: Vec::new(),
            kept_drafts: Vec::new(),
            account_settings: HashMap::new(),
            unsaved_notice: None,
            settings_page: None,
            unfolded_accounts: BTreeSet::new(),
            revealed_folders: BTreeSet::new(),
            themes: None,
            edits_theme: false,
            general_scroll: PageScroll::default(),
            menu_follows: Rc::default(),
            section: Section::Mail,
            contacts: None,
            calendar: None,
            files: None,
            file_accounts: Default::default(),
            toast: None,
            deleted: None,
            snoozed_notice: None,
            setting_notice: None,
            notices: 0,
            snoozed_count: 0,
            mcp_requests: Vec::new(),
            mcp_requests_failed: false,
            mcp_scroll: ScrollHandle::new(),
            _mcp_poll: mcp_poll,
            update: None,
            update_dismissed: None,
            _update_checks: update_checks,
            update_check: UpdateCheck::Idle,
            _manual_check: None,
            storage: Default::default(),
            _sync_events: sync_events,
            _unreadable: crate::unreadable::watch(cx),
            _appearance: appearance,
            _activation: activation,
            _moved: moved,
        };
        this.load_cached(cx);
        // Start in the inbox of the first account, like the mockup, or in
        // all inboxes if the user last had them open; with only calendar and contact accounts, in the calendar.
        if this.has_all_inboxes() && crate::sidebar_settings::sidebar_settings(cx).all_inboxes {
            this.open_all_inboxes(window, cx);
        } else if let Some(first) = this.first_mail_account() {
            this.switch_account(first, window, cx);
        } else if !this.accounts.is_empty() {
            this.show_calendar(cx);
        }
        for entry in &this.accounts {
            this.watch(&entry.account, cx);
        }
        // From the last run, or while Kastell had no window.
        crate::undelivered::show(cx);
        this.announce_returned(cx);
        this.refresh_kept_drafts(cx);
        // Kastell ends without asking, for example with the system.
        cx.on_app_quit(|this, cx| {
            if let Some((view, _)) = &this.compose
                && let Err(error) = view.read(cx).keep(cx)
            {
                tracing::error!(%error, "could not save the draft");
            }
            async {}
        })
        .detach();
        this
    }

    /// A click on a notification: show the account's inbox and the
    /// conversation it announced.
    pub fn open_notification(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((account, thread)) = notifications::parse_tag(tag) else { return };
        let Some(entry) = self.accounts.iter().find(|e| e.account.id.to_string() == account) else { return };
        let id = entry.account.id;
        let Some(inbox) = entry.mailboxes.iter().find(|m| m.role == Some(MailboxRole::Inbox)).map(|m| m.id.clone())
        else {
            return;
        };
        self.set_settings_page(None, cx);
        self.leave_compose(cx);
        self.select_mailbox(id, inbox, window, cx);
        if !thread.is_empty()
            && let Some((view, _)) = &self.mail_view
        {
            let thread = thread.to_owned();
            view.update(cx, |view, cx| view.select_thread(thread, cx));
        }
    }

    /// "Reply" on a notification: show the conversation and answer the
    /// message it announced.
    pub fn answer_notification(
        &mut self,
        tag: &str,
        email_id: String,
        kind: ReplyKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_notification(tag, window, cx);
        if let Some((_, thread)) = notifications::parse_tag(tag)
            && let Some((view, _)) = &self.mail_view
        {
            let thread = thread.to_owned();
            view.update(cx, |view, cx| view.answer_message(thread, email_id, kind, cx));
        }
    }

    /// Another start of Kastell: come to the front, and write the message a
    /// `mailto:` link asks for.
    pub fn handle_launch(&mut self, args: &[String], window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        if let Some(link) = MailtoLink::from_args(args.iter().cloned()) {
            self.compose(ComposeMode::Mailto(link), window, cx);
        }
    }

    pub fn accounts(&self) -> &[AccountEntry] {
        &self.accounts
    }

    pub fn mail_view(&self) -> Option<&Entity<MailView>> {
        self.mail_view.as_ref().map(|(view, _)| view)
    }

    pub fn compose_view(&self) -> Option<&Entity<ComposeView>> {
        self.compose.as_ref().map(|(view, _)| view)
    }

    /// The settings of the account whose page is shown.
    pub fn settings_view(&self) -> Option<&Entity<AccountSettingsView>> {
        match self.settings_page {
            Some(SettingsPage::Account(id, _)) => self.account_settings(id),
            _ => None,
        }
    }

    /// The settings of an account, once they were opened.
    pub fn account_settings(&self, id: AccountId) -> Option<&Entity<AccountSettingsView>> {
        self.account_settings.get(&id).map(|(view, _)| view)
    }

    /// The themes and their editor, once the settings were opened.
    pub fn themes_view(&self) -> Option<&Entity<ThemesView>> {
        self.themes.as_ref().map(|(view, _)| view)
    }

    /// The list of shortcuts, while it is open.
    pub fn shortcuts_view(&self) -> Option<&Entity<ShortcutsView>> {
        self.shortcuts.as_ref().map(|(view, _)| view)
    }

    /// The settings page shown, if the settings are open.
    pub fn settings_page(&self) -> Option<SettingsPage> {
        self.settings_page
    }

    pub fn toast(&self) -> Option<&Toast> {
        self.toast.as_ref()
    }

    /// The account new messages are sent from: the selected one, else the first.
    pub fn current_account(&self) -> Option<Account> {
        let selected = self.selected.as_ref().map(|(id, _)| *id);
        self.accounts
            .iter()
            .find(|e| Some(e.account.id) == selected)
            .or_else(|| self.accounts.first())
            .map(|e| e.account.clone())
    }

    /// The first account with mail, for where mail starts when the
    /// current account has none.
    fn first_mail_account(&self) -> Option<AccountId> {
        self.accounts.iter().find(|e| e.account.has_mail()).map(|e| e.account.id)
    }

    fn account(&self, id: AccountId) -> Option<Account> {
        self.accounts.iter().find(|e| e.account.id == id).map(|e| e.account.clone())
    }

    /// Opens the compose pane in place of the message list.
    pub fn compose(&mut self, mode: ComposeMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(account) = self
            .current_account()
            .filter(Account::has_mail)
            .or_else(|| self.first_mail_account().and_then(|id| self.account(id)))
        else {
            return;
        };
        self.compose_from(account, mode, window, cx);
    }

    /// Opens the compose pane for a message from an account.
    fn compose_from(&mut self, mut account: Account, mode: ComposeMode, window: &mut Window, cx: &mut Context<Self>) {
        // A message that is being written is kept as a draft.
        self.leave_compose(cx);
        // Mail from someone else's shared folders is written as the user.
        if let Some(parent) = account
            .shared
            .as_ref()
            .and_then(|shared| self.accounts.iter().find(|e| e.account.id == shared.parent).map(|e| e.account.clone()))
        {
            account = parent;
        }
        let files = self.file_accounts.contains(&account.id);
        let view = cx.new(|cx| {
            let mut view = ComposeView::new(account, mode, window, cx);
            view.set_files(files, cx);
            view
        });
        let subscription = cx.subscribe(&view, |this, view, event: &ComposeEvent, cx| {
            if let ComposeEvent::PickFiles = event {
                let account = view.read(cx).account().clone();
                let compose = view.downgrade();
                this.open_file_picker(account, PickFor::Attach, cx, move |_, event, cx| {
                    if let FilePickerEvent::Files(files) = event {
                        compose.update(cx, |view, cx| view.attach_files(files.clone(), cx)).ok();
                    }
                });
                return;
            }
            match event {
                ComposeEvent::Sent { account, sent } => {
                    let draft = view.read(cx).draft().clone();
                    let undo = Some(((**account).clone(), sent.clone(), draft));
                    this.show_toast(t(cx, "undo-sending"), undo, Duration::from_secs(UNDO_SECS.into()), cx);
                }
                ComposeEvent::NotSent => {
                    this.compose_failed(&view, cx);
                    return;
                }
                ComposeEvent::PickFiles | ComposeEvent::Closed => {}
            }
            if this.compose.as_ref().is_some_and(|(shown, _)| *shown == view) {
                let closed = this.compose.take();
                this.busy_compose.extend(closed.filter(|_| view.read(cx).is_busy()));
            } else {
                this.busy_compose.retain(|(busy, _)| *busy != view);
            }
            this.refresh_kept_drafts(cx);
            this.refresh_mail_view(cx);
            cx.notify();
        });
        self.compose = Some((view, subscription));
        self.set_settings_page(None, cx);
        cx.notify();
    }

    /// Puts the compose pane away, for another part of the app. The message
    /// is kept as a draft.
    pub fn leave_compose(&mut self, cx: &mut Context<Self>) {
        let Some((view, subscription)) = self.compose.take() else { return };
        // The question is about this message, not about the next one.
        self.leave_question.take_if(|question| question.unsaved == Unsaved::Draft);
        view.update(cx, |view, cx| view.leave(cx));
        if view.read(cx).is_busy() {
            self.busy_compose.push((view, subscription));
        }
        self.refresh_kept_drafts(cx);
        cx.notify();
    }

    /// Sending failed. A pane that was left meanwhile comes back with the
    /// reason, unless the user writes something else by now.
    fn compose_failed(&mut self, view: &Entity<ComposeView>, cx: &mut Context<Self>) {
        let Some(index) = self.busy_compose.iter().position(|(busy, _)| busy == view) else { return };
        let left = self.busy_compose.remove(index);
        if self.compose.is_none() {
            self.compose = Some(left);
            self.set_settings_page(None, cx);
        } else {
            if let Some(error) = view.read(cx).error() {
                toast::error(error, cx);
            }
            view.update(cx, |view, cx| view.leave(cx));
        }
        cx.notify();
    }

    /// A draft that was being written when its pane was left has been saved,
    /// or could not be saved on the server.
    pub(crate) fn draft_left(&mut self, cx: &mut Context<Self>) {
        self.refresh_kept_drafts(cx);
        self.refresh_mail_view(cx);
    }

    /// Looks up which drafts are only on this device.
    fn refresh_kept_drafts(&mut self, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        let kept = match core.kept_drafts() {
            Ok(kept) => kept,
            Err(error) => {
                toast::core_error("reading the drafts on this device", &error, cx);
                return;
            }
        };
        if kept != self.kept_drafts {
            self.kept_drafts = kept;
            cx.notify();
        }
    }

    /// The drafts only this device has.
    pub fn kept_drafts(&self) -> &[KeptDraft] {
        &self.kept_drafts
    }

    /// Opens the latest draft that only this device has.
    pub fn open_kept_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.kept_drafts.first().cloned();
        self.refresh_kept_drafts(cx);
        // The list leaves out a draft while it is being saved on the server.
        let Some(kept) = self.kept_drafts.first().cloned().or(shown) else { return };
        let Some(account) = self.account(kept.account) else { return };
        self.compose_from(account, ComposeMode::Kept(Box::new(kept)), window, cx);
        self.refresh_kept_drafts(cx);
    }

    /// The bar that says that drafts are only on this device.
    fn render_kept_drafts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.kept_drafts.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let count = self.kept_drafts.len().to_string();
        let text = t_args(cx, "drafts-only-here", &[("count", &count)]);
        Some(
            div()
                .id("kept-drafts")
                .role(Role::Status)
                .test_support()
                .aria_label(text.clone())
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                // The button comes first: messages in the corner cover the
                // right end.
                .child(
                    Button::new("open-kept-draft")
                        .small()
                        .label(t(cx, "drafts-open"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_kept_draft(window, cx)))
                        .access_key(t(cx, "drafts-open")),
                )
                .child(div().min_w_0().text_sm().child(text))
                .into_any_element(),
        )
    }

    fn show_toast(
        &mut self,
        message: SharedString,
        undo: Option<(Account, SentMessage, Draft)>,
        duration: Duration,
        cx: &mut Context<Self>,
    ) {
        let timer = cx.background_executor().timer(duration);
        let _timer = cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                this.toast = None;
                this.refresh_mail_view(cx);
                cx.notify();
            })
            .ok();
        });
        self.toast = Some(Toast { undo, message, _timer });
        cx.notify();
    }

    /// Cancels the message in the toast and reopens it for editing.
    pub fn undo_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((account, sent, mut draft)) = self.toast.as_mut().and_then(|toast| toast.undo.take()) else {
            return;
        };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run_try({
            let (account, sent) = (account.clone(), sent.clone());
            async move { core.cancel_send(&account, &sent).await }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    this.toast = None;
                    draft.saved_as = Some(sent.email_id);
                    this.compose_from(account, ComposeMode::Restore(Box::new(draft)), window, cx);
                }
                Err(error) => {
                    tracing::warn!(%error, "undo send failed");
                    this.show_toast(t(cx, "undo-too-late"), None, Duration::from_secs(5), cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn refresh_mail_view(&self, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.mail_view {
            view.update(cx, |view, cx| view.refresh(cx));
        }
    }

    /// Shows a mailbox in the message list.
    pub fn select_mailbox(
        &mut self,
        account_id: AccountId,
        mailbox_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account_id) else { return };
        let account = entry.account.clone();
        self.selected = Some((account_id, mailbox_id.clone()));
        self.opened_by_favorite = false;
        let view = cx.new(|cx| MailView::new(account, mailbox_id, window, cx));
        self.show_mail_view(view, window, cx);
    }

    fn show_mail_view(&mut self, view: Entity<MailView>, window: &mut Window, cx: &mut Context<Self>) {
        view.update(cx, |view, cx| {
            for account in &self.file_accounts {
                view.set_files(*account, true, cx);
            }
        });
        let subscription =
            cx.subscribe_in(&view, window, |this, view, event: &MailViewEvent, window, cx| match event {
                MailViewEvent::SaveToFiles { account, message, index } => {
                    let (message, index, mail) = (*message, *index, view.downgrade());
                    this.open_file_picker(account.clone(), PickFor::Save, cx, move |_, event, cx| {
                        if let FilePickerEvent::Folder(parent) = event {
                            mail.update(cx, |view, cx| {
                                view.save_attachment_to_files(message, index, parent.clone(), cx)
                            })
                            .ok();
                        }
                    });
                }
                MailViewEvent::Compose(account, mode) => this.compose_from(account.clone(), mode.clone(), window, cx),
                MailViewEvent::Act(account, action) => this.run_thread_action(account.clone(), action.clone(), cx),
                MailViewEvent::DeleteForGood(what) => this.ask_deleting(what.clone(), window, cx),
                MailViewEvent::Snooze(threads) => this.open_snooze_dialog(threads, window, cx),
                MailViewEvent::ReturnNow(threads) => {
                    let conversations = view.read(cx).conversations(threads);
                    this.return_now(conversations, cx);
                }
                MailViewEvent::Changed(account) => this.request_sync(*account, SyncPart::Mail, cx),
                MailViewEvent::CalendarChanged(account) => this.request_sync(*account, SyncPart::Calendars, cx),
                MailViewEvent::ShowContact(account, address) => {
                    if let Some((selected, _)) = this.selected.as_mut().filter(|(selected, _)| selected != account) {
                        *selected = *account;
                    }
                    this.show_contacts(window, cx);
                    if let Some((view, _)) = &this.contacts {
                        view.update(cx, |view, cx| view.show_address(address, window, cx));
                    }
                }
                MailViewEvent::SearchIn { account, text } => {
                    this.switch_account(*account, window, cx);
                    if let Some((view, _)) = &this.mail_view {
                        view.update(cx, |view, cx| view.search_for(text, window, cx));
                    }
                }
            });
        self.mail_view = Some((view, subscription));
        self.leave_compose(cx);
        self.set_settings_page(None, cx);
        self.section = Section::Mail;
        cx.notify();
    }

    pub fn is_adding_account(&self) -> bool {
        self.add_account.is_some()
    }

    /// The open "Add account" dialog, if any.
    pub fn add_account_view(&self) -> Option<&Entity<AddAccountView>> {
        self.add_account.as_ref().map(|(view, _)| view)
    }

    /// Shows what is in the local cache, instantly and offline.
    fn load_cached(&mut self, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        // What is on screen stays rather than looking as if it was gone.
        let Some(accounts) = toast::stored(core.accounts(), cx) else { return };
        self.accounts = accounts
            .into_iter()
            .map(|account| {
                let mailboxes = toast::stored(core.cached_mailboxes(account.id), cx).unwrap_or_default();
                AccountEntry { account, mailboxes }
            })
            .collect();
        self.count_unread(cx);
        self.count_snoozed(cx);
        self.follow_inboxes(cx);
    }

    /// Tells the tray icon about the unread mail of every account.
    pub(crate) fn count_unread(&self, cx: &mut Context<Self>) {
        for entry in &self.accounts {
            tray::set_mailboxes(entry.account.id, &entry.mailboxes, cx);
        }
    }

    pub fn calendar_view(&self) -> Option<&Entity<CalendarView>> {
        self.calendar.as_ref()
    }

    /// Shows the calendar and runs a command in it.
    fn on_calendar_command(
        &mut self,
        cx: &mut Context<Self>,
        command: impl FnOnce(&mut CalendarView, &mut Context<CalendarView>),
    ) {
        self.show_calendar(cx);
        if let Some(view) = &self.calendar {
            view.update(cx, command);
        }
    }

    fn show_calendar_mode(&mut self, mode: CalendarMode, cx: &mut Context<Self>) {
        self.on_calendar_command(cx, |view, cx| view.set_mode(mode, cx));
    }

    /// Pages the calendar with Page Up and Page Down. Elsewhere the keys
    /// keep their usual meaning.
    fn page_calendar(&mut self, steps: i32, cx: &mut Context<Self>) {
        if self.is_calendar_in_front(cx) {
            self.on_calendar_command(cx, |view, cx| view.go(steps, cx));
        } else {
            cx.propagate();
        }
    }

    /// Shows the calendar of the current account.
    pub fn show_calendar(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.current_account() else { return };
        self.section = Section::Calendar;
        self.set_settings_page(None, cx);
        self.leave_compose(cx);
        let accounts: Vec<Account> = self.accounts.iter().map(|entry| entry.account.clone()).collect();
        let ids: Vec<AccountId> = accounts.iter().map(|a| a.id).collect();
        match &self.calendar {
            Some(view) if view.read(cx).accounts() == ids => {
                view.update(cx, |view, _| view.set_current(account.id));
            }
            _ => self.calendar = Some(cx.new(|cx| CalendarView::new(accounts, account.id, cx))),
        }
        cx.notify();
    }

    /// Opens the calendar with the editor for a new event.
    pub fn new_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_calendar(cx);
        if let Some(view) = &self.calendar {
            view.update(cx, |view, cx| view.new_event(window, cx));
        }
    }

    pub fn section(&self) -> Section {
        self.section
    }

    pub fn contacts_view(&self) -> Option<&Entity<ContactsView>> {
        self.contacts.as_ref().map(|(view, _)| view)
    }

    /// Shows the contacts of the current account.
    pub fn show_contacts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.current_account().filter(|a| a.features().contacts);
        let Some(account) = current
            .or_else(|| self.accounts.iter().map(|e| e.account.clone()).find(|a| a.features().contacts))
            .or_else(|| self.current_account())
        else {
            return;
        };
        self.section = Section::Contacts;
        self.set_settings_page(None, cx);
        self.leave_compose(cx);
        let current = self.contacts.as_ref().is_some_and(|(view, _)| view.read(cx).account().id == account.id);
        let choices = self.contact_accounts();
        if !current {
            let view = cx.new(|cx| ContactsView::new(account, window, cx));
            let subscription =
                cx.subscribe_in(&view, window, |this, _, event: &ContactsEvent, window, cx| match event {
                    ContactsEvent::Compose(addresses) => this.compose(ComposeMode::To(addresses.clone()), window, cx),
                    ContactsEvent::SwitchAccount(id) => this.switch_account(*id, window, cx),
                });
            self.contacts = Some((view, subscription));
        }
        if let Some((view, _)) = &self.contacts {
            view.update(cx, |view, cx| view.set_accounts(choices, cx));
        }
        cx.notify();
    }

    /// Opens the contacts with the editor for a new contact.
    pub fn new_contact(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_contacts(window, cx);
        if let Some((view, _)) = &self.contacts {
            view.update(cx, |view, cx| view.new_contact(window, cx));
        }
    }

    /// The accounts with address books, for the choice in the contacts.
    fn contact_accounts(&self) -> Vec<(AccountId, SharedString)> {
        self.accounts
            .iter()
            .filter(|e| e.account.features().contacts)
            .map(|e| (e.account.id, SharedString::from(e.account.display_name.clone())))
            .collect()
    }

    pub fn files_view(&self) -> Option<&Entity<FilesView>> {
        self.files.as_ref()
    }

    /// Whether the account's server keeps files for it, as far as known.
    pub fn has_files(&self, account: AccountId) -> bool {
        self.file_accounts.contains(&account)
    }

    /// Shows the file storage of the current account.
    pub fn show_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(account) = self.current_account() else { return };
        if !self.has_files(account.id) {
            self.show_mail(cx);
            return;
        }
        self.section = Section::Files;
        self.set_settings_page(None, cx);
        self.leave_compose(cx);
        if !self.files.as_ref().is_some_and(|view| view.read(cx).account().id == account.id) {
            self.files = Some(cx.new(|cx| FilesView::new(account, window, cx)));
        }
        cx.notify();
    }

    /// Back to the mail of the current account.
    pub fn show_mail(&mut self, cx: &mut Context<Self>) {
        self.section = Section::Mail;
        self.set_settings_page(None, cx);
        cx.notify();
    }

    pub fn open_add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| AddAccountView::new(window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event: &AddAccountEvent, window, cx| {
            this.add_account = None;
            if let AddAccountEvent::Added(account) = event {
                this.load_cached(cx);
                this.watch(account, cx);
                if !account.has_mail() {
                    // Nothing to read: show what the account brings.
                    this.selected = Some((account.id, String::new()));
                    if account.features().calendars {
                        this.show_calendar(cx);
                    } else {
                        this.show_contacts(window, cx);
                    }
                }
                let inbox = this
                    .accounts
                    .iter()
                    .find(|e| e.account.id == account.id)
                    .and_then(|e| e.mailboxes.first())
                    .map(|m| m.id.clone());
                if let Some(inbox) = inbox {
                    this.select_mailbox(account.id, inbox, window, cx);
                }
            }
            cx.notify();
        });
        self.add_account = Some((view, subscription));
        cx.notify();
    }

    /// The account whose folders the sidebar shows: the selected one, else the first.
    fn current_entry(&self) -> Option<&AccountEntry> {
        let selected = self.selected.as_ref().map(|(id, _)| *id);
        self.accounts.iter().find(|e| Some(e.account.id) == selected).or_else(|| self.accounts.first())
    }

    /// The inbox of an account, else its first folder.
    fn default_mailbox(&self, account_id: AccountId) -> Option<String> {
        let entry = self.accounts.iter().find(|e| e.account.id == account_id)?;
        entry
            .mailboxes
            .iter()
            .find(|m| m.role == Some(MailboxRole::Inbox))
            .or(entry.mailboxes.first())
            .map(|m| m.id.clone())
    }

    /// The mail section always shows a folder: when none is open (at the
    /// start before the first sync, after adding or removing an account),
    /// the inbox of the current account is opened as soon as it is known, or
    /// all inboxes if the user had them open.
    fn ensure_mailbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.section != Section::Mail
            || self.settings_page.is_some()
            || self.compose.is_some()
            || self.mail_view.is_some()
        {
            return;
        }
        if self.has_all_inboxes() && crate::sidebar_settings::sidebar_settings(cx).all_inboxes {
            self.open_all_inboxes(window, cx);
            return;
        }
        let current = self.current_entry().filter(|e| e.account.has_mail()).map(|e| e.account.id);
        let Some(account_id) = current.or_else(|| self.first_mail_account()) else { return };
        if let Some(mailbox) = self.default_mailbox(account_id) {
            self.select_mailbox(account_id, mailbox, window, cx);
        }
    }

    /// Shows the inbox (or first folder) of another account.
    pub fn switch_account(&mut self, account_id: AccountId, window: &mut Window, cx: &mut Context<Self>) {
        let section = self.section;
        match self.default_mailbox(account_id) {
            Some(mailbox) => self.select_mailbox(account_id, mailbox, window, cx),
            None => {
                self.selected = Some((account_id, String::new()));
                self.mail_view = None;
                cx.notify();
            }
        }
        match section {
            Section::Contacts => self.show_contacts(window, cx),
            Section::Calendar => self.show_calendar(cx),
            Section::Files => self.show_files(window, cx),
            Section::Mail => {}
        }
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.settings_page {
            Some(SettingsPage::Account(..)) => {
                if let Some(view) = self.settings_view() {
                    return view.clone().into_any_element();
                }
            }
            Some(_) => return self.render_general_settings(cx),
            None => {}
        }
        let theme = cx.theme();
        if self.accounts.is_empty() {
            return div()
                .id("empty-state")
                .role(Role::Group)
                .test_support()
                .aria_label(t(cx, "empty-title"))
                .size_full()
                .flex()
                .flex_col()
                .justify_center()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id("welcome-logo")
                        .role(Role::Image)
                        .test_support()
                        .aria_label(t(cx, "app-title"))
                        .child(img(theme::logo(cx.theme().mode)).size(sized(160.))),
                )
                .child(div().text_2xl().font_weight(FontWeight::SEMIBOLD).child(t(cx, "empty-title")))
                .child(div().text_color(theme.muted_foreground).child(t(cx, "empty-body")))
                .child(
                    Button::new("add-first-account")
                        .primary()
                        .label(t(cx, "sidebar-add-account"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_add_account(window, cx)))
                        .access_key(t(cx, "sidebar-add-account")),
                )
                .into_any_element();
        }
        if let Some((view, _)) = &self.compose {
            return view.clone().into_any_element();
        }
        if self.section == Section::Contacts
            && let Some((view, _)) = &self.contacts
        {
            return view.clone().into_any_element();
        }
        if self.section == Section::Calendar
            && let Some(view) = &self.calendar
        {
            return view.clone().into_any_element();
        }
        if self.section == Section::Files
            && let Some(view) = &self.files
        {
            return view.clone().into_any_element();
        }
        if let Some((view, _)) = &self.mail_view {
            return view.clone().into_any_element();
        }
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .child(t(cx, "content-placeholder"))
            .into_any_element()
    }
}

/// A message at the bottom of the window, with a button to undo what it says.
fn bottom_notice(id: &'static str, text: SharedString, undo: Option<AccessTarget>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(id)
        .role(Role::Status)
        .test_support()
        .aria_label(text.clone())
        .max_w(sized(640.))
        .flex()
        .items_center()
        .gap_4()
        .px_4()
        .py_2()
        .rounded_lg()
        .shadow_lg()
        .bg(theme.popover)
        // Clicks do not reach what lies below.
        .occlude()
        .text_color(theme.popover_foreground)
        .border_1()
        .border_color(theme.border)
        .child(div().min_w_0().child(text))
        .children(undo)
        .into_any_element()
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_mailbox(window, cx);
        self.forget_ended_account_drag(cx);
        let sidebar_width = layout::sidebar_width(window, cx);
        let theme = cx.theme();
        let (background, foreground) = (theme.background, theme.foreground);
        let content = self.render_content(cx);
        let mcp_request = self.render_mcp_request(cx);
        let update_banner = self.render_update(cx);
        let kept_drafts = self.render_kept_drafts(cx);
        let folder_dialog = self.render_folder_dialog(cx);
        let close_prompt = crate::closing::render_prompt(self, cx);
        let share_folder = self.share_folder.as_ref().map(|(view, _)| crate::modal::backdrop(cx).child(view.clone()));
        let file_picker = self.file_picker.as_ref().map(|(view, _)| crate::modal::backdrop(cx).child(view.clone()));
        let dialog = self.add_account.as_ref().map(|(view, _)| crate::modal::backdrop(cx).child(view.clone()));
        let toast = self.toast.as_ref().map(|toast| {
            let undo = toast.undo.is_some().then(|| {
                Button::new("undo-send")
                    .label(t(cx, "undo-send"))
                    .on_click(cx.listener(|this, _, window, cx| this.undo_send(window, cx)))
                    .access_key(t(cx, "undo-send"))
            });
            bottom_notice("toast", toast.message.clone(), undo, cx)
        });
        let deleted = self.render_deleted(cx);
        let snoozed = self.render_snoozed_notice(cx);
        let setting = self.render_setting_notice(cx);
        let unsaved = self.render_unsaved_notice(cx);
        let notices = [unsaved, setting, deleted, snoozed, toast];
        let notices = notices.iter().any(Option::is_some).then(|| {
            div()
                .absolute()
                .bottom_4()
                .left_0()
                .right_0()
                .px_4()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .children(notices.into_iter().flatten())
        });
        let global_search = self.global_search.as_ref().map(|(view, _)| {
            let dialog = crate::modal::backdrop(cx).p_6();
            Self::without_commands(dialog)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_global_search(window, cx)),
                )
                .child(view.clone())
        });
        let palette = self.render_palette(cx);
        let move_dialog = self.render_move_dialog(cx);
        let snooze_dialog = self.render_snooze_dialog(cx);
        let delete_question = self.render_delete_question(cx);
        let shortcuts_dialog = self.render_shortcuts_dialog(cx);
        let leave_question = self.render_leave_question(cx);
        let root = div().id("main-window").track_focus(&self.focus_handle).key_context(commands::CONTEXT);
        let title_bar = crate::title_bar::render(window, cx);
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .child(self.render_rail(cx))
            // The mail sidebar belongs to mail; contacts, the calendar and the
            // settings use the whole width next to the navigation bar.
            .children(match (self.settings_page, self.section) {
                (Some(_), _) => Some(self.render_settings_nav(sidebar_width, cx).into_any_element()),
                (None, Section::Mail) => Some(self.render_sidebar(sidebar_width, cx).into_any_element()),
                (None, _) if self.accounts.is_empty() => {
                    Some(self.render_sidebar(sidebar_width, cx).into_any_element())
                }
                (None, _) => None,
            })
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .children(update_banner)
                    .children(kept_drafts)
                    .children(mcp_request)
                    .child(div().flex_1().min_h_0().child(content)),
            )
            // Dialogs block the mouse below them. They stay inside the body, so
            // that the window can still be moved and closed at its title bar.
            .children(dialog)
            .children(folder_dialog)
            .children(share_folder)
            .children(file_picker)
            .children(global_search)
            .children(move_dialog)
            .children(snooze_dialog)
            .children(delete_question)
            .children(shortcuts_dialog)
            .children(palette)
            .children(leave_question)
            .children(close_prompt)
            // On top, since undoing only works for a few seconds.
            .children(notices);
        self.register_commands(root, cx)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .capture_any_mouse_down(|_, window, cx| access_keys::hide(window, cx))
            .on_scroll(|_, window, cx| access_keys::hide(window, cx))
            .on_modifiers_changed(|event, window, cx| access_keys::modifiers_changed(event.modifiers, window, cx))
            .on_drag_move(|event: &DragMoveEvent<ExternalPaths>, window, cx| {
                // After typing, GPUI hovers nothing until the mouse moves, and
                // files dragged from another program do not count as that:
                // nothing would take them.
                if window.last_input_was_keyboard() {
                    let moved = PlatformInput::MouseMove(event.event.clone());
                    window.defer(cx, move |window, cx| {
                        window.dispatch_event(moved, cx);
                    });
                }
            })
            .children(title_bar)
            .child(body)
            .children(access_keys::overlay(cx))
    }
}

/// What the folder dialog does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderAction {
    /// A new folder, at the top or inside `parent`.
    Create {
        parent: Option<String>,
    },
    Rename {
        id: String,
        name: String,
    },
    Delete {
        id: String,
        name: String,
    },
}

/// The dialog for a folder change, opened from the folder's context menu.
pub struct FolderDialog {
    pub account: AccountId,
    pub action: FolderAction,
    /// The name field, for creating and renaming.
    pub name: Option<Entity<InputState>>,
    pub error: Option<SharedString>,
    pub busy: bool,
    _subscription: Option<Subscription>,
}

/// What the context menu of a folder needs to know about it.
struct FolderMenu {
    id: String,
    /// The name on the server, for changing it.
    name: String,
    role: Option<MailboxRole>,
    has_children: bool,
    shareable: bool,
    favorite: bool,
    /// Whether the user hid this folder.
    hidden: bool,
    /// Whether it can be hidden: not the inbox, nor what is hidden already
    /// together with the folder it is in.
    can_hide: bool,
}

/// The context menu of a folder in the sidebar. Folders with a role
/// (inbox, trash, …) cannot be renamed or deleted; a folder with
/// subfolders cannot be deleted.
fn folder_menu(
    menu: PopupMenu,
    view: &gpui_kit::WeakEntity<MainWindow>,
    account: AccountId,
    folder: &FolderMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let FolderMenu { id, name, role, has_children, shareable, favorite, hidden, can_hide } = folder;
    let star = {
        let (view, id) = (view.clone(), id.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| this.toggle_favorite(account, &id, cx)).ok();
        }
    };
    let (star_key, star_icon) =
        if *favorite { ("folder-favorite-remove", IconName::StarOff) } else { ("folder-favorite-add", IconName::Star) };
    let hide = {
        let (view, id, hidden) = (view.clone(), id.clone(), *hidden);
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| this.set_folder_hidden(account, &id, !hidden, cx)).ok();
        }
    };
    let (hide_key, hide_icon) =
        if *hidden { ("folder-unhide", IconName::Eye) } else { ("folder-hide", IconName::EyeOff) };
    let share = {
        let (view, id) = (view.clone(), id.clone());
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| this.open_share_folder(account, &id, window, cx)).ok();
        }
    };
    let open = |action: FolderAction| {
        let view = view.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| this.open_folder_dialog(account, action.clone(), window, cx)).ok();
        }
    };
    let system = role.is_some();
    let read = {
        let (view, id) = (view.clone(), id.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| this.mark_folder_read(account, id.clone(), cx)).ok();
        }
    };
    let places = view.upgrade().and_then(|view| view.read(cx).menu_places(account, id, cx));
    let go = {
        let (view, id) = (view.clone(), id.clone());
        move |place: Option<MailboxPlace>| {
            let (view, id) = (view.clone(), id.clone());
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let Some(place) = place.clone() else { return };
                view.update(cx, |this, cx| this.move_folder(account, id.clone(), place, cx)).ok();
            }
        }
    };
    menu.accessibility_label(t(cx, "folder-menu"))
        .item(
            PopupMenuItem::new(t(cx, "folder-new"))
                .icon(Icon::new(IconName::FolderPlus))
                .on_click(open(FolderAction::Create { parent: None })),
        )
        .item(
            PopupMenuItem::new(t(cx, "folder-new-sub"))
                .icon(Icon::new(IconName::FolderTree))
                .on_click(open(FolderAction::Create { parent: Some(id.clone()) })),
        )
        .item(
            PopupMenuItem::new(t(cx, "folder-rename"))
                .icon(Icon::new(IconName::Pencil))
                .disabled(system)
                .on_click(open(FolderAction::Rename { id: id.clone(), name: name.clone() })),
        )
        .when(*shareable, |menu| {
            menu.item(PopupMenuItem::new(t(cx, "folder-share")).icon(Icon::new(IconName::Users)).on_click(share))
        })
        .when_some(places, |menu, places| {
            let mut menu = menu.separator();
            for (key, icon, place) in [
                ("folder-move-up", IconName::ArrowUp, places.up),
                ("folder-move-down", IconName::ArrowDown, places.down),
            ] {
                menu = menu.item(
                    PopupMenuItem::new(t(cx, key)).icon(Icon::new(icon)).disabled(place.is_none()).on_click(go(place)),
                );
            }
            if places.top.is_none() && places.into.is_empty() {
                return menu;
            }
            let (icon, label) = (Icon::new(IconName::FolderInput), t(cx, "folder-move-into"));
            menu.submenu_with_icon(Some(icon), label, window, cx, move |menu, _, cx| {
                let mut menu = menu.scrollable(true).max_h(sized_px(360., cx));
                if let Some(place) = &places.top {
                    menu = menu.item(
                        PopupMenuItem::new(t(cx, "folder-move-top"))
                            .icon(Icon::new(IconName::CornerLeftUp))
                            .on_click(go(Some(place.clone()))),
                    );
                }
                for (name, role, place) in &places.into {
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .icon(Icon::new(mailbox_icon(*role)))
                            .on_click(go(Some(place.clone()))),
                    );
                }
                menu
            })
        })
        .separator()
        .item(PopupMenuItem::new(t(cx, star_key)).icon(Icon::new(star_icon)).on_click(star))
        .item(
            PopupMenuItem::new(t(cx, hide_key))
                .icon(Icon::new(hide_icon))
                .disabled(!hidden && !can_hide)
                .on_click(hide),
        )
        .item(PopupMenuItem::new(t(cx, "folder-mark-read")).icon(Icon::new(IconName::MailOpen)).on_click(read))
        .separator()
        .item(
            PopupMenuItem::new(t(cx, "folder-delete"))
                .icon(Icon::new(IconName::Trash))
                .danger()
                .disabled(system || *has_children)
                .on_click(open(FolderAction::Delete { id: id.clone(), name: name.clone() })),
        )
}

/// The icon for a folder, by its role.
pub fn mailbox_icon(role: Option<MailboxRole>) -> IconName {
    match role {
        Some(MailboxRole::Inbox) => IconName::Inbox,
        Some(MailboxRole::Sent) => IconName::Send,
        Some(MailboxRole::Drafts) => IconName::FileText,
        Some(MailboxRole::Archive) => IconName::Archive,
        Some(MailboxRole::Trash) => IconName::Trash,
        Some(MailboxRole::Junk) => IconName::ShieldAlert,
        Some(MailboxRole::Flagged | MailboxRole::Important) => IconName::Star,
        Some(MailboxRole::All) => IconName::Mail,
        _ => IconName::Folder,
    }
}

/// Asks the release channel for a newer version, off the UI thread.
async fn fetch_update(state: &AppState, source: update::UpdateSource) -> Result<Option<Available>, String> {
    state
        .run(async move {
            tokio::task::spawn_blocking(move || update::check(&source)).await.unwrap_or_else(|e| Err(e.to_string()))
        })
        .await
}

/// A small upper-case heading such as "FOLDERS".
fn section_label(label: SharedString, cx: &App) -> impl IntoElement {
    div()
        .px_3()
        .text_smallest(cx)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(SharedString::from(label.to_uppercase()))
}

/// A round avatar with the initials of a name. The avatar colors are light
/// in the dark theme, so the initials take the primary foreground color.
pub fn avatar(name: &str, key: &str, size: Rems, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .size(size)
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::avatar_color(theme, key))
        .text_color(theme.primary_foreground)
        .text_size(size * 0.38)
        .font_weight(FontWeight::SEMIBOLD)
        .child(theme::initials(name))
}

/// How an account is named where its address would be: folders someone
/// else shares have the user's own address, so they say whose they are.
fn account_label(account: &Account, cx: &App) -> SharedString {
    match &account.shared {
        Some(shared) => t_args(cx, "shared-account-label", &[("owner", &shared.owner)]),
        None => account.email.to_string().into(),
    }
}

/// Asks where to save a bug report and writes it there.
fn export_report(cx: &mut App) {
    let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
    let chosen = cx.prompt_for_new_path(&folder, Some(&logging::report_file_name()));
    cx.spawn(async move |cx| {
        let Some(path) = toast::chosen(chosen, cx).await else { return };
        let written = logging::export_report(&logging::default_dir(), &path);
        cx.update(|cx| match written {
            Ok(()) => {
                let name = path.display().to_string();
                toast::success(t_args(cx, "log-exported", &[("name", &name)]), cx);
            }
            Err(error) => toast::error(t_args(cx, "log-export-failed", &[("details", &error.to_string())]), cx),
        });
    })
    .detach();
}

/// Where a folder sits in an account's tree in the sidebar.
#[derive(Debug, Clone, Copy)]
struct TreeSpot {
    depth: usize,
    /// Whether its subfolders show; `None` when it has none.
    fold: Option<bool>,
    /// Whether any folder of the account has subfolders, so every row keeps
    /// room for the arrow.
    nested: bool,
    /// The unread mail below a folder that is folded.
    folded_unread: u64,
    /// Whether it is among the hidden folders.
    hidden: bool,
}

/// The unread mail in all folders below a folder.
fn unread_below(mailboxes: &[Mailbox], id: &str) -> u64 {
    let mut total = 0;
    let mut open = vec![id];
    let mut seen = std::collections::HashSet::new();
    while let Some(parent) = open.pop() {
        for child in mailboxes.iter().filter(|m| m.parent_id.as_deref() == Some(parent)) {
            if seen.insert(child.id.as_str()) {
                total += child.unread_emails;
                open.push(&child.id);
            }
        }
    }
    total
}
