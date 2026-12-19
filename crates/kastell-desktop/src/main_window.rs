//! The main window: accounts and mailboxes on the left, content on the right.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::command::{Command, CommandState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Icon, Sizable};
use std::time::Duration;

use gpui_kit::component::Disableable;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, ClickEvent, Context, Div, Entity, FocusHandle, Focusable, FontWeight,
    IntoElement, MouseButton, ParentElement, Pixels, Render, Role, SharedString, Stateful, Styled, Subscription, Task,
    TestSupportExt, Window, div, img, prelude::*, px,
};
use kastell_core::account::{Account, AccountId};
use kastell_core::compose::Draft;
use kastell_core::mailto::MailtoLink;
use kastell_core::mcp::{Action, Request};
use kastell_core::model::{Mailbox, MailboxRole, SentMessage, keyword};

use crate::a11y::Pressable;
use crate::account_settings::{AccountPage, AccountSettingsView, SettingsEvent, settings_card, settings_page};
use crate::add_account::{AddAccountEvent, AddAccountView};
use crate::background;
use crate::calendar_view::{CalendarMode, CalendarView};
use crate::commands;
use crate::compose_view::{ComposeEvent, ComposeMode, ComposeView, UNDO_SECS};
use crate::contacts_view::{ContactsEvent, ContactsView};
use crate::file_picker::{FilePickerEvent, FilePickerView, PickFor};
use crate::files_view::FilesView;
use crate::i18n::{t, t_args};
use crate::layout::{self, Pane};
use crate::logging;
use crate::mail_view::{DraggedThreads, MailView, MailViewEvent};
use crate::notifications;
use crate::share_folder::{ShareFolderEvent, ShareFolderView};
use crate::sidebar_settings::{sidebar_settings, update_sidebar_settings};
use crate::state::AppState;
use crate::theme;
use crate::theme_settings::ThemesView;
use crate::toast;
use crate::tray;
use crate::update::{self, Available, InstallKind};

/// How often the window looks for requests from AI assistants.
pub const MCP_POLL: Duration = Duration::from_secs(2);

/// How many messages of an IMAP account get their text fetched for the
/// search index per sync.
const SEARCH_INDEX_BATCH: usize = 500;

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
    /// What closing the window does, and a test notification.
    Window,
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
    /// The sidebar folder under the pointer, which shows its star.
    hovered_folder: Option<SharedString>,
    mail_view: Option<(Entity<MailView>, Subscription)>,
    add_account: Option<(Entity<AddAccountView>, Subscription)>,
    folder_dialog: Option<FolderDialog>,
    /// The dialog that shares a folder with other users.
    share_folder: Option<(Entity<ShareFolderView>, Subscription)>,
    file_picker: Option<(Entity<FilePickerView>, Subscription)>,
    compose: Option<(Entity<ComposeView>, Subscription)>,
    settings: Option<(Entity<AccountSettingsView>, Subscription)>,
    settings_page: Option<SettingsPage>,
    /// The themes page, kept while the settings are open so the editor
    /// stays where the user left it.
    themes: Option<Entity<ThemesView>>,
    section: Section,
    contacts: Option<(Entity<ContactsView>, Subscription)>,
    files: Option<Entity<FilesView>>,
    /// Accounts whose server keeps files for them.
    file_accounts: std::collections::HashSet<AccountId>,
    calendar: Option<Entity<CalendarView>>,
    toast: Option<Toast>,
    mcp_requests: Vec<Request>,
    _mcp_poll: Task<()>,
    update: Option<UpdateStatus>,
    /// The version the user put off with "Later"; not shown again.
    update_dismissed: Option<String>,
    _update_checks: Option<Task<()>>,
    update_check: UpdateCheck,
    _manual_check: Option<Task<()>>,
    push: tokio::sync::mpsc::UnboundedSender<AccountId>,
    /// The accounts whose push notifications are listened to.
    watched: std::collections::HashSet<AccountId>,
    storage: std::collections::HashMap<AccountId, StorageCheck>,
    _push_listener: Task<()>,
    _appearance: Subscription,
    /// The window this view fills, to tell whether it is in front.
    window: AnyWindowHandle,
    /// Where keyboard shortcuts arrive when no field has the focus.
    focus_handle: FocusHandle,
    palette: Option<(Entity<CommandState>, FocusHandle)>,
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
        let (push, mut changes) = tokio::sync::mpsc::unbounded_channel::<AccountId>();
        let push_listener = cx.spawn(async move |this, cx| {
            while let Some(first) = changes.recv().await {
                // Several notifications often arrive together; handle each account once.
                let mut accounts = vec![first];
                while let Ok(next) = changes.try_recv() {
                    if !accounts.contains(&next) {
                        accounts.push(next);
                    }
                }
                let alive = this.update(cx, |this, cx| {
                    for id in accounts {
                        this.on_remote_change(id, cx);
                    }
                });
                if alive.is_err() {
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
            crate::with_main_window(cx, move |this, window, cx| this.open_notification(&response.tag, window, cx));
        });
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        // A closed pane or editor takes the focus with it: give it back to
        // the nearest part still shown, so the keyboard keeps working.
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            let target = window.focus_lost_restore_target(cx).unwrap_or_else(|| this.focus_handle.clone());
            window.focus(&target, cx);
        });
        let mut this = Self {
            focus_handle,
            _focus_lost: focus_lost,
            close_prompt: None,
            palette: None,
            window: window.window_handle(),
            accounts: Vec::new(),
            selected: None,
            hovered_folder: None,
            mail_view: None,
            add_account: None,
            folder_dialog: None,
            share_folder: None,
            file_picker: None,
            compose: None,
            settings: None,
            settings_page: None,
            themes: None,
            section: Section::Mail,
            contacts: None,
            calendar: None,
            files: None,
            file_accounts: Default::default(),
            toast: None,
            mcp_requests: Vec::new(),
            _mcp_poll: mcp_poll,
            update: None,
            update_dismissed: None,
            _update_checks: update_checks,
            update_check: UpdateCheck::Idle,
            _manual_check: None,
            push,
            watched: Default::default(),
            storage: Default::default(),
            _push_listener: push_listener,
            _appearance: appearance,
        };
        this.load_cached(cx);
        // Start in the inbox of the first account, like the mockup; with
        // only calendar and contact accounts, in the calendar.
        if let Some(first) = this.first_mail_account() {
            this.switch_account(first, window, cx);
        } else if !this.accounts.is_empty() {
            this.show_calendar(cx);
        }
        this.sync_all(cx);
        for account in this.accounts.iter().map(|e| e.account.clone()).collect::<Vec<_>>() {
            this.watch(account, cx);
        }
        this
    }

    /// Starts listening for push notifications of an account.
    fn watch(&mut self, account: Account, cx: &mut Context<Self>) {
        if !self.watched.insert(account.id) {
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let notify = self.push.clone();
        drop(state.run(async move { core.watch(account, notify).await }));
    }

    /// Something changed on the server: update the cache, the mailboxes
    /// and the open listing.
    fn on_remote_change(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.iter().find(|e| e.account.id == id).map(|e| e.account.clone()) else {
            return;
        };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let sync = state.run({
            let account = account.clone();
            async move { core.sync_changes(&account).await }
        });
        self.sync_contacts(account.clone(), cx);
        self.sync_calendars(account.clone(), cx);
        if let Some(view) = self.files.as_ref().filter(|view| view.read(cx).account().id == id) {
            view.update(cx, |view, cx| view.sync(cx));
        }
        cx.spawn(async move |this, cx| {
            let created = match sync.await {
                Ok(outcome) => outcome.created,
                Err(error) => {
                    tracing::warn!(%error, "delta sync failed");
                    Vec::new()
                }
            };
            this.update(cx, |this, cx| {
                this.announce(&account, &created, cx);
                this.sync_account(account, cx);
                if this.selected.as_ref().is_some_and(|(selected, _)| *selected == id) {
                    this.refresh_mail_view(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows system notifications for new unread mail in the inbox, unless
    /// Kastell is in front.
    fn announce(&self, account: &Account, created: &[kastell_core::model::Email], cx: &mut Context<Self>) {
        if created.is_empty() || cx.active_window() == Some(self.window) {
            return;
        }
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account.id) else { return };
        notifications::announce(account, &entry.mailboxes, created, cx);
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
        self.settings = None;
        self.settings_page = None;
        self.compose = None;
        self.select_mailbox(id, inbox, window, cx);
        if !thread.is_empty()
            && let Some((view, _)) = &self.mail_view
        {
            let thread = thread.to_owned();
            view.update(cx, |view, cx| view.select_thread(thread, cx));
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

    pub fn palette(&self) -> Option<&Entity<CommandState>> {
        self.palette.as_ref().map(|(state, _)| state)
    }

    /// Opens the command palette, or closes it.
    pub fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        let focus = state.focus_handle(cx);
        self.palette = Some((state, focus));
        cx.notify();
    }

    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The palette may be busy with its own update here: only its focus
        // handle is looked at.
        if let Some((_, focus)) = self.palette.take() {
            // Shortcuts keep working after the palette's field is gone.
            if focus.contains_focused(window, cx) || window.focused(cx).is_none() {
                window.focus(&self.focus_handle, cx);
            }
            cx.notify();
        }
    }

    /// The mail view, after switching to mail if another section is shown.
    fn mail_for_command(&mut self, cx: &mut Context<Self>) -> Option<Entity<MailView>> {
        if self.section != Section::Mail || self.settings.is_some() {
            self.show_mail(cx);
        }
        self.mail_view.as_ref().map(|(view, _)| view.clone())
    }

    /// The mail view, if it is what the window shows.
    fn shown_mail(&self) -> Option<Entity<MailView>> {
        if self.section != Section::Mail || self.settings.is_some() {
            return None;
        }
        self.mail_view.as_ref().map(|(view, _)| view.clone())
    }

    /// The contacts, when they are what the window shows and no contact
    /// form is open.
    fn shown_contacts(&self, cx: &App) -> Option<Entity<ContactsView>> {
        if self.section != Section::Contacts || self.settings.is_some() {
            return None;
        }
        self.contacts.as_ref().map(|(view, _)| view.clone()).filter(|view| view.read(cx).editor().is_none())
    }

    fn on_mail_command(&mut self, cx: &mut Context<Self>, command: impl FnOnce(&mut MailView, &mut Context<MailView>)) {
        if let Some(view) = self.mail_for_command(cx) {
            view.update(cx, command);
        }
    }

    /// Handles the shortcuts and the palette's commands.
    fn register_commands(&self, root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        use commands::*;
        root.on_action(cx.listener(|this, _: &CommandPalette, window, cx| this.toggle_palette(window, cx)))
            .on_action(cx.listener(|this, _: &NewMessage, window, cx| this.compose(ComposeMode::New, window, cx)))
            .on_action(cx.listener(|this, _: &Reply, _, cx| this.on_mail_command(cx, |v, cx| v.reply(false, cx))))
            .on_action(cx.listener(|this, _: &ReplyAll, _, cx| this.on_mail_command(cx, |v, cx| v.reply(true, cx))))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.on_mail_command(cx, |v, cx| v.forward(cx))))
            .on_action(
                cx.listener(|this, _: &Archive, _, cx| this.on_mail_command(cx, |v, cx| v.archive_open_thread(cx))),
            )
            .on_action(
                cx.listener(|this, _: &Delete, _, cx| this.on_mail_command(cx, |v, cx| v.delete_open_thread(cx))),
            )
            .on_action(cx.listener(|this, _: &MarkUnread, _, cx| {
                this.on_mail_command(cx, |v, cx| v.set_open_thread_keyword(keyword::SEEN, false, cx))
            }))
            .on_action(cx.listener(|this, _: &ToggleFlag, _, cx| this.on_mail_command(cx, |v, cx| v.toggle_flag(cx))))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                if let Some(view) = this.shown_mail() {
                    view.update(cx, |v, cx| v.select_all(cx));
                } else if let Some(view) = this.shown_contacts(cx) {
                    view.update(cx, |v, cx| v.select_all(cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ClearSelection, _, cx| {
                if let Some(view) = this.shown_mail().filter(|view| !view.read(cx).checked().is_empty()) {
                    view.update(cx, |v, cx| v.clear_selection(cx));
                } else if let Some(view) = this.shown_contacts(cx).filter(|view| !view.read(cx).checked().is_empty()) {
                    view.update(cx, |v, cx| v.clear_selection(cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NextConversation, _, cx| {
                this.on_mail_command(cx, |v, cx| v.select_adjacent(1, cx))
            }))
            .on_action(cx.listener(|this, _: &PreviousConversation, _, cx| {
                this.on_mail_command(cx, |v, cx| v.select_adjacent(-1, cx))
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                if let Some(view) = this.mail_for_command(cx) {
                    view.update(cx, |view, cx| view.focus_search(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| {
                // Like a push: mail that came in meanwhile is announced
                // rather than taken in silently.
                for id in this.accounts.iter().map(|e| e.account.id).collect::<Vec<_>>() {
                    this.on_remote_change(id, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowMail, _, cx| this.show_mail(cx)))
            .on_action(cx.listener(|this, _: &ShowContacts, window, cx| this.show_contacts(window, cx)))
            .on_action(cx.listener(|this, _: &ShowCalendar, _, cx| this.show_calendar(cx)))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| this.show_files(window, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                if let Some(account) = this.current_account() {
                    this.open_settings(account.id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CheckForUpdates, window, cx| {
                this.show_settings(SettingsPage::About, window, cx);
                this.check_for_updates(cx);
            }))
            .on_action(cx.listener(|this, _: &NewContact, window, cx| {
                this.show_contacts(window, cx);
                if let Some((view, _)) = &this.contacts {
                    view.update(cx, |view, cx| view.new_contact(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CalendarPrevious, _, cx| this.page_calendar(-1, cx)))
            .on_action(cx.listener(|this, _: &CalendarNext, _, cx| this.page_calendar(1, cx)))
            .on_action(cx.listener(|this, _: &CalendarToday, _, cx| {
                this.on_calendar_command(cx, |view, cx| view.go(0, cx));
            }))
            .on_action(cx.listener(|this, _: &CalendarDayView, _, cx| this.show_calendar_mode(CalendarMode::Day, cx)))
            .on_action(cx.listener(|this, _: &CalendarWeekView, _, cx| this.show_calendar_mode(CalendarMode::Week, cx)))
            .on_action(
                cx.listener(|this, _: &CalendarMonthView, _, cx| this.show_calendar_mode(CalendarMode::Month, cx)),
            )
            .on_action(cx.listener(|this, _: &CalendarYearView, _, cx| this.show_calendar_mode(CalendarMode::Year, cx)))
            .on_action(cx.listener(|this, _: &NewEvent, window, cx| {
                this.show_calendar(cx);
                if let Some(view) = &this.calendar {
                    view.update(cx, |view, cx| view.new_event(window, cx));
                }
            }))
    }

    fn render_palette(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (state, _) = self.palette.as_ref()?;
        let theme = cx.theme();
        let weak = cx.entity().downgrade();
        let close = move |window: &mut Window, cx: &mut App| {
            weak.update(cx, |this, cx| this.close_palette(window, cx)).ok();
        };
        let close_too = close.clone();
        let command = commands::palette_groups(cx)
            .into_iter()
            .fold(Command::new(state), |command, group| command.group(group))
            .placeholder(t(cx, "cmd-placeholder"))
            .aria_label(t(cx, "cmd-palette"))
            .on_confirm(move |_, window, cx| close(window, cx))
            .on_cancel(move |window, cx| close_too(window, cx));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .pt(px(96.))
                .bg(theme.overlay)
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
                .child(
                    div()
                        .id("command-palette")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(t(cx, "cmd-palette"))
                        .w(px(560.))
                        .rounded_lg()
                        .shadow_lg()
                        .bg(theme.popover)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(command),
                )
                .into_any_element(),
        )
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

    pub fn settings_view(&self) -> Option<&Entity<AccountSettingsView>> {
        self.settings.as_ref().map(|(view, _)| view)
    }

    /// The themes page, once it was opened.
    pub fn themes_view(&self) -> Option<&Entity<ThemesView>> {
        self.themes.as_ref()
    }

    /// The settings page shown, if the settings are open.
    pub fn settings_page(&self) -> Option<SettingsPage> {
        self.settings_page
    }

    /// Opens the settings of an account at its first page.
    pub fn open_settings(&mut self, account_id: AccountId, window: &mut Window, cx: &mut Context<Self>) {
        let first = self
            .accounts
            .iter()
            .find(|e| e.account.id == account_id)
            .and_then(|e| AccountPage::of(&e.account).first().copied())
            .unwrap_or(AccountPage::Identities);
        self.show_settings(SettingsPage::Account(account_id, first), window, cx);
    }

    /// Shows a settings page: the settings menu takes the place of the
    /// sidebar and the page fills the rest of the window.
    pub fn show_settings(&mut self, page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) {
        if let SettingsPage::Account(account_id, account_page) = page {
            let current = self.settings.as_ref().filter(|(view, _)| view.read(cx).account().id == account_id);
            if let Some((view, _)) = current {
                view.update(cx, |view, cx| view.set_page(account_page, window, cx));
            } else {
                let Some(entry) = self.accounts.iter().find(|e| e.account.id == account_id) else { return };
                let account = entry.account.clone();
                let view = cx.new(|cx| AccountSettingsView::new(account, account_page, window, cx));
                let subscription = cx.subscribe(&view, |this, _, event: &SettingsEvent, cx| match event {
                    SettingsEvent::RemoveAccount(id) => {
                        // Back to mail, or to the welcome screen if it was the last account.
                        this.settings = None;
                        this.settings_page = None;
                        this.remove_account(*id, cx);
                        cx.notify();
                    }
                    SettingsEvent::AccountChanged(account) => {
                        let old = this.accounts.iter().find(|e| e.account.id == account.id).map(|e| &e.account);
                        let dav_changed = old.is_some_and(|old| old.dav != account.dav);
                        let switched = old.is_some_and(|old| {
                            std::mem::discriminant(&old.server) != std::mem::discriminant(&account.server)
                        });
                        if let Some(entry) = this.accounts.iter_mut().find(|e| e.account.id == account.id) {
                            entry.account = (**account).clone();
                        }
                        if switched {
                            this.protocol_switched((**account).clone(), cx);
                            return;
                        }
                        // Calendars and contacts with a sign-in of their own
                        // (Google) arrive or leave now.
                        if dav_changed {
                            this.sync_contacts((**account).clone(), cx);
                            this.sync_calendars((**account).clone(), cx);
                        }
                        cx.notify();
                    }
                });
                self.settings = Some((view, subscription));
            }
        }
        if page == SettingsPage::Themes && self.themes.is_none() {
            self.themes = Some(cx.new(|_| ThemesView::new()));
        }
        self.compose = None;
        self.settings_page = Some(page);
        cx.notify();
    }

    /// An account moved to another protocol and its cache was emptied:
    /// forget what came from the old one and load everything again.
    fn protocol_switched(&mut self, account: Account, cx: &mut Context<Self>) {
        let id = account.id;
        if let Some(entry) = self.accounts.iter_mut().find(|e| e.account.id == id) {
            entry.mailboxes.clear();
        }
        tray::set_mailboxes(id, &[], cx);
        // Folder ids belong to the protocol.
        update_sidebar_settings(cx, |settings| settings.favorites.retain(|f| f.account != id));
        if self.selected.as_ref().is_some_and(|(selected, _)| *selected == id) {
            self.selected = Some((id, String::new()));
            self.mail_view = None;
        }
        if self.contacts.as_ref().is_some_and(|(view, _)| view.read(cx).account().id == id) {
            self.contacts = None;
        }
        // The calendar view is made again with the accounts' new state.
        self.calendar = None;
        if self.files.as_ref().is_some_and(|view| view.read(cx).account().id == id) {
            self.files = None;
        }
        self.file_accounts.remove(&id);
        self.storage.remove(&id);
        self.sync_account(account.clone(), cx);
        self.sync_contacts(account.clone(), cx);
        self.sync_calendars(account.clone(), cx);
        self.catch_up(account, cx);
        cx.notify();
    }

    /// Removes an account and everything Kastell stored for it.
    pub fn remove_account(&mut self, id: AccountId, cx: &mut Context<Self>) {
        if let Err(error) = cx.global::<AppState>().core.remove_account(id) {
            tracing::error!(%error, "could not remove account");
        }
        tray::forget(id, cx);
        update_sidebar_settings(cx, |settings| settings.forget_account(id));
        if self.selected.as_ref().is_some_and(|(account, _)| *account == id) {
            self.selected = None;
            self.mail_view = None;
        }
        if self.contacts.as_ref().is_some_and(|(view, _)| view.read(cx).account().id == id) {
            self.contacts = None;
            self.section = Section::Mail;
        }
        if self.calendar.as_ref().is_some_and(|view| view.read(cx).has_account(id)) {
            self.calendar = None;
            self.section = Section::Mail;
        }
        self.load_cached(cx);
        cx.notify();
    }

    pub fn update_check(&self) -> &UpdateCheck {
        &self.update_check
    }

    /// Looks for a newer version now, as the button in the settings asks.
    /// A version the user put off with "Later" is offered again.
    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        let Some(source) = cx.global::<AppState>().updates.clone() else { return };
        if self.update_check == UpdateCheck::Checking {
            return;
        }
        let state = cx.global::<AppState>().clone();
        self.update_check = UpdateCheck::Checking;
        self._manual_check = Some(cx.spawn(async move |this, cx| {
            let found = fetch_update(&state, source).await;
            this.update(cx, |this, cx| {
                this.update_check = match found {
                    Ok(Some(found)) => {
                        this.update_dismissed = None;
                        this.update_found(found, InstallKind::detect(), cx);
                        UpdateCheck::Idle
                    }
                    Ok(None) => UpdateCheck::UpToDate,
                    Err(error) => UpdateCheck::Failed(error.into()),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn update_status(&self) -> Option<&UpdateStatus> {
        self.update.as_ref()
    }

    /// A check found a newer version.
    pub fn update_found(&mut self, found: Available, kind: InstallKind, cx: &mut Context<Self>) {
        if self.update_dismissed.as_deref() == Some(found.version.as_str())
            || matches!(self.update, Some(UpdateStatus::Installing { .. }))
        {
            return;
        }
        self.update = Some(UpdateStatus::Available { update: found, kind });
        cx.notify();
    }

    /// Hides the bar until a newer version comes out.
    pub fn dismiss_update(&mut self, cx: &mut Context<Self>) {
        if let Some(UpdateStatus::Available { update, .. } | UpdateStatus::Failed { update, .. }) = self.update.take() {
            self.update_dismissed = Some(update.version);
        }
        cx.notify();
    }

    /// Downloads, verifies and installs the update, then restarts Kastell.
    /// Copies that cannot update themselves open the download page instead.
    pub fn install_update(&mut self, cx: &mut Context<Self>) {
        let (found, kind) = match &self.update {
            Some(UpdateStatus::Available { update, kind } | UpdateStatus::Failed { update, kind, .. }) => {
                (update.clone(), *kind)
            }
            _ => return,
        };
        if kind == InstallKind::Manual {
            if let Err(error) = open::that_detached(update::RELEASES_URL) {
                tracing::warn!(%error, "could not open the download page");
            }
            return;
        }
        self.update = Some(UpdateStatus::Installing { version: found.version.clone() });
        let state = cx.global::<AppState>().clone();
        let task = state.run({
            let found = found.clone();
            async move {
                tokio::task::spawn_blocking(move || {
                    let package = update::download(&found)?;
                    update::install(&found, package)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                // On Windows the setup has already taken over.
                Ok(()) => cx.restart(),
                Err(error) => {
                    tracing::warn!(%error, "update failed");
                    this.update = Some(UpdateStatus::Failed { update: found, kind, error: error.into() });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_update(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let status = self.update.as_ref()?;
        let (message, actions) = match status {
            UpdateStatus::Installing { version } => (t_args(cx, "update-installing", &[("version", version)]), false),
            UpdateStatus::Available { update, .. } => {
                (t_args(cx, "update-available", &[("version", &update.version)]), true)
            }
            UpdateStatus::Failed { error, .. } => (t_args(cx, "update-failed", &[("details", error)]), true),
        };
        let install_label = match status {
            UpdateStatus::Available { kind: InstallKind::Manual, .. }
            | UpdateStatus::Failed { kind: InstallKind::Manual, .. } => t(cx, "update-download"),
            UpdateStatus::Failed { .. } => t(cx, "update-retry"),
            _ => t(cx, "update-install"),
        };
        let theme = cx.theme();
        let buttons = actions.then(|| {
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("update-later")
                        .ghost()
                        .label(t(cx, "update-later"))
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss_update(cx))),
                )
                .child(
                    Button::new("update-install")
                        .primary()
                        .label(install_label)
                        .on_click(cx.listener(|this, _, _, cx| this.install_update(cx))),
                )
        });
        Some(
            div()
                .id("update-banner")
                .role(Role::Status)
                .test_support()
                .aria_label(message.clone())
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .bg(theme.info)
                .text_color(theme.info_foreground)
                .child(div().flex_1().min_w_0().child(message))
                .children(buttons)
                .into_any_element(),
        )
    }

    /// Requests from AI assistants that wait for the user, oldest first.
    pub fn mcp_requests(&self) -> &[Request] {
        &self.mcp_requests
    }

    pub fn refresh_mcp_requests(&mut self, cx: &mut Context<Self>) {
        let requests = match cx.global::<AppState>().core.pending_mcp_requests() {
            Ok(requests) => requests,
            Err(error) => {
                tracing::warn!(%error, "reading MCP requests failed");
                return;
            }
        };
        if requests != self.mcp_requests {
            self.mcp_requests = requests;
            cx.notify();
        }
    }

    /// Answers the oldest request of an assistant.
    pub fn decide_mcp_request(&mut self, approve: bool, cx: &mut Context<Self>) {
        let Some(request) = self.mcp_requests.first() else { return };
        if let Err(error) = cx.global::<AppState>().core.decide_mcp_request(&request.id, approve) {
            tracing::warn!(%error, "answering an MCP request failed");
        }
        self.refresh_mcp_requests(cx);
        if approve {
            // The assistant sends or deletes next; show it soon.
            let timer = cx.background_executor().timer(Duration::from_secs(3));
            cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| this.refresh_mail_view(cx)).ok();
            })
            .detach();
        }
        cx.notify();
    }

    fn render_mcp_request(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let request = self.mcp_requests.first()?;
        let account = self
            .accounts
            .iter()
            .find(|e| e.account.id == request.account)
            .map(|e| e.account.email.to_string())
            .unwrap_or_default();
        let message = match &request.action {
            Action::Send { to, subject, .. } => t_args(
                cx,
                "mcp-request-send",
                &[("subject", subject), ("recipients", &to.join(", ")), ("account", &account)],
            ),
            Action::Delete { subject, .. } => {
                t_args(cx, "mcp-request-delete", &[("subject", subject), ("account", &account)])
            }
            Action::CreateEvent { calendar, title, when } => t_args(
                cx,
                "mcp-request-create-event",
                &[("subject", title), ("date", when), ("name", calendar), ("account", &account)],
            ),
            Action::DeleteEvent { title, when, .. } => {
                t_args(cx, "mcp-request-delete-event", &[("subject", title), ("date", when), ("account", &account)])
            }
        };
        let more = (self.mcp_requests.len() > 1).then(|| {
            let count = (self.mcp_requests.len() - 1).to_string();
            div().text_sm().child(t_args(cx, "mcp-request-more", &[("count", &count)]))
        });
        let theme = cx.theme();
        Some(
            div()
                .id("mcp-request")
                .role(Role::Alert)
                .test_support()
                .aria_label(message.clone())
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .bg(theme.warning)
                .text_color(theme.warning_foreground)
                .child(div().flex_1().min_w_0().child(message))
                .children(more)
                .child(
                    Button::new("mcp-deny")
                        .label(t(cx, "mcp-deny"))
                        .on_click(cx.listener(|this, _, _, cx| this.decide_mcp_request(false, cx))),
                )
                .child(
                    Button::new("mcp-approve")
                        .primary()
                        .label(t(cx, "mcp-approve"))
                        .on_click(cx.listener(|this, _, _, cx| this.decide_mcp_request(true, cx))),
                )
                .into_any_element(),
        )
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
        let Some(mut account) = self
            .current_account()
            .filter(Account::has_mail)
            .or_else(|| self.first_mail_account().and_then(|id| self.account(id)))
        else {
            return;
        };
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
            if let ComposeEvent::Sent { account, sent } = event {
                let draft = view.read(cx).draft().clone();
                let undo = Some(((**account).clone(), sent.clone(), draft));
                this.show_toast(t(cx, "undo-sending"), undo, Duration::from_secs(UNDO_SECS.into()), cx);
            }
            this.compose = None;
            this.refresh_mail_view(cx);
            cx.notify();
        });
        self.compose = Some((view, subscription));
        self.settings_page = None;
        cx.notify();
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
        let task = state.run({
            let (account, sent) = (account.clone(), sent.clone());
            async move { core.cancel_send(&account, &sent).await }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    this.toast = None;
                    draft.saved_as = Some(sent.email_id);
                    this.compose(ComposeMode::Restore(Box::new(draft)), window, cx);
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
        let files = self.file_accounts.contains(&account_id);
        let view = cx.new(|cx| {
            let mut view = MailView::new(account.clone(), mailbox_id, window, cx);
            view.set_files(files, cx);
            view
        });
        let subscription =
            cx.subscribe_in(&view, window, move |this, view, event: &MailViewEvent, window, cx| match event {
                MailViewEvent::SaveToFiles { message, index } => {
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
                MailViewEvent::Compose(mode) => this.compose(mode.clone(), window, cx),
                MailViewEvent::Changed => this.sync_account(account.clone(), cx),
                MailViewEvent::CalendarChanged => this.sync_calendars(account.clone(), cx),
                MailViewEvent::ShowContact(address) => {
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
        self.compose = None;
        self.settings_page = None;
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
        let core = &cx.global::<AppState>().core;
        let accounts = core.accounts().unwrap_or_else(|error| {
            tracing::error!(%error, "could not read accounts");
            Vec::new()
        });
        self.accounts = accounts
            .into_iter()
            .map(|account| {
                let mailboxes = core.cached_mailboxes(account.id).unwrap_or_default();
                AccountEntry { account, mailboxes }
            })
            .collect();
        for entry in &self.accounts {
            tray::set_mailboxes(entry.account.id, &entry.mailboxes, cx);
        }
    }

    /// Refreshes the mailboxes, contacts and calendars of every account from
    /// the servers.
    pub fn sync_all(&mut self, cx: &mut Context<Self>) {
        for entry in &self.accounts {
            self.sync_account(entry.account.clone(), cx);
            self.sync_contacts(entry.account.clone(), cx);
            self.sync_calendars(entry.account.clone(), cx);
            self.catch_up(entry.account.clone(), cx);
        }
    }

    /// Brings the email cache up to the server's state without announcing
    /// anything, so that the next push reports only what is new from now.
    fn catch_up(&self, account: Account, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let id = account.id;
        let task = state.run(async move { core.sync_changes(&account).await });
        cx.spawn(async move |_, _| {
            if let Err(error) = task.await {
                tracing::warn!(%error, account = %id, "catching up failed");
            }
        })
        .detach();
    }

    /// Brings the calendar cache of an account up to date.
    fn sync_calendars(&self, account: Account, cx: &mut Context<Self>) {
        if let Some(view) = &self.calendar
            && view.read(cx).has_account(account.id)
        {
            view.update(cx, |view, cx| view.refresh_account(account.id, cx));
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let id = account.id;
        let email = account.email.to_string();
        let task = state.run(async move { core.sync_calendars(&account).await });
        cx.spawn(async move |_, cx| {
            if let Err(error) = task.await {
                tracing::warn!(%error, account = %id, "calendar sync failed");
                tell_dav_sign_in_expired(&error, &email, cx);
            }
        })
        .detach();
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
        let showing = self.section == Section::Calendar
            && self.settings_page.is_none()
            && self.compose.is_none()
            && self.calendar.as_ref().is_some_and(|view| view.read(cx).editor().is_none());
        if showing {
            self.on_calendar_command(cx, |view, cx| view.go(steps, cx));
        } else {
            cx.propagate();
        }
    }

    /// Shows the calendar of the current account.
    pub fn show_calendar(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.current_account() else { return };
        self.section = Section::Calendar;
        self.settings_page = None;
        self.compose = None;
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

    /// Brings the contacts cache of an account up to date, for the contacts
    /// view and for completing recipients.
    fn sync_contacts(&self, account: Account, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.contacts
            && view.read(cx).account().id == account.id
        {
            view.update(cx, |view, cx| view.refresh(cx));
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let id = account.id;
        let task = state.run(async move { core.sync_contacts(&account).await });
        // A foreground task, like the other syncs: the result arrives from
        // the core's runtime thread.
        cx.spawn(async move |_, _| {
            if let Err(error) = task.await {
                tracing::warn!(%error, account = %id, "contact sync failed");
            }
        })
        .detach();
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
        self.settings_page = None;
        self.compose = None;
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
        self.settings_page = None;
        self.compose = None;
        if !self.files.as_ref().is_some_and(|view| view.read(cx).account().id == account.id) {
            self.files = Some(cx.new(|cx| FilesView::new(account, window, cx)));
        }
        cx.notify();
    }

    /// Back to the mail of the current account.
    pub fn show_mail(&mut self, cx: &mut Context<Self>) {
        self.section = Section::Mail;
        self.settings_page = None;
        cx.notify();
    }

    fn sync_account(&self, account: Account, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let id = account.id;
        let email = account.email.to_string();
        let task = state.run(async move {
            let mailboxes = core.sync_mailboxes(&account).await;
            if mailboxes.is_ok() && !account.features().server_search {
                // Fetch the texts of cached mail for the search index, in
                // the background and a little at a time.
                let (core, account) = (core.clone(), account.clone());
                tokio::spawn(async move {
                    match core.fill_search_index(&account, SEARCH_INDEX_BATCH).await {
                        Ok(0) => {}
                        Ok(count) => tracing::debug!(count, "search index filled"),
                        Err(error) => tracing::warn!(%error, "filling the search index failed"),
                    }
                });
            }
            let mailboxes = mailboxes?;
            // Folders other users share show up like accounts of their own.
            let shared = match core.sync_shared_accounts(&account).await {
                Ok(changed) => changed,
                Err(error) => {
                    tracing::warn!(%error, "could not look for shared folders");
                    false
                }
            };
            Ok((mailboxes, shared))
        });
        cx.spawn(async move |this, cx| match task.await {
            Ok((mailboxes, shared)) => {
                this.update(cx, |this, cx| {
                    if shared {
                        this.load_cached(cx);
                        let children: Vec<Account> = this
                            .accounts
                            .iter()
                            .filter(|e| e.account.shared.as_ref().is_some_and(|s| s.parent == id))
                            .map(|e| e.account.clone())
                            .collect();
                        for child in children {
                            this.watch(child.clone(), cx);
                            this.sync_account(child.clone(), cx);
                            this.catch_up(child, cx);
                        }
                    }
                    if this.selected.as_ref().is_some_and(|(selected, _)| *selected == id)
                        && let Some((view, _)) = &this.mail_view
                    {
                        let mailboxes = mailboxes.clone();
                        view.update(cx, |view, cx| view.set_mailboxes(mailboxes, cx));
                    }
                    tray::set_mailboxes(id, &mailboxes, cx);
                    if let Some(entry) = this.accounts.iter_mut().find(|e| e.account.id == id) {
                        entry.mailboxes = mailboxes;
                        let account = entry.account.clone();
                        this.check_storage(account, cx);
                        cx.notify();
                    }
                })
                .ok();
            }
            Err(error) => {
                tracing::warn!(%error, account = %id, "mailbox sync failed");
                // A sign-in problem does not go away by itself: say what to do.
                if matches!(error, kastell_core::Error::Unauthorized | kastell_core::Error::SecondFactorRequired) {
                    cx.update(|cx| {
                        let details = toast::error_text(&error, cx);
                        toast::error(t_args(cx, "error-account", &[("account", &email), ("details", &details)]), cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Every half hour at most: how full the account is, with a warning
    /// once a day from 90 % on, and whether the server stopped encrypting
    /// stored mail although Kastell had turned that on.
    fn check_storage(&mut self, account: Account, cx: &mut Context<Self>) {
        if account.is_shared() {
            return;
        }
        let check = self.storage.entry(account.id).or_default();
        if check.checked.is_some_and(|at| at.elapsed() < STORAGE_CHECK_EVERY) {
            return;
        }
        check.checked = Some(std::time::Instant::now());
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run({
            let account = account.clone();
            async move {
                let quotas = core.quotas(&account).await;
                let encryption = if account.features().account_security {
                    core.storage_encryption(&account).await.ok()
                } else {
                    None
                };
                let files = core.has_files(&account).await.unwrap_or(false);
                (quotas, encryption, files)
            }
        });
        cx.spawn(async move |this, cx| {
            let (quotas, encryption, files) = task.await;
            this.update(cx, |this, cx| {
                if files {
                    this.file_accounts.insert(account.id);
                } else {
                    this.file_accounts.remove(&account.id);
                }
                if let Some((view, _)) = &this.mail_view
                    && view.read(cx).account().id == account.id
                    && view.read(cx).has_files() != files
                {
                    view.update(cx, |view, cx| view.set_files(files, cx));
                }
                if let Some((view, _)) = &this.compose
                    && view.read(cx).account().id == account.id
                    && view.read(cx).has_files() != files
                {
                    view.update(cx, |view, cx| view.set_files(files, cx));
                }
                let label = account_label(&account, cx).to_string();
                let Some(check) = this.storage.get_mut(&account.id) else { return };
                match quotas {
                    Ok(quotas) => {
                        check.quota = quotas
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|q| q.limit().is_some())
                            .max_by(|a, b| a.share().total_cmp(&b.share()));
                    }
                    Err(error) => tracing::debug!(%error, "could not read the storage quota"),
                }
                if let Some(quota) = &check.quota
                    && quota.is_nearly_full()
                    && check.warned_full != Some(today())
                {
                    check.warned_full = Some(today());
                    let percent = format!("{:.0}", (quota.share() * 100.).floor());
                    toast::error(t_args(cx, "storage-toast", &[("account", &label), ("percent", &percent)]), cx);
                }
                if matches!(encryption, Some(kastell_core::jmap::StorageEncryption::TurnedOff))
                    && !check.warned_encryption
                {
                    check.warned_encryption = true;
                    toast::error(t_args(cx, "storage-turned-off-toast", &[("account", &label)]), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sets what Kastell knows about an account's storage, for tests.
    #[doc(hidden)]
    pub fn set_storage_quota(&mut self, account: AccountId, quota: kastell_core::model::Quota, cx: &mut Context<Self>) {
        let check = self.storage.entry(account).or_default();
        check.checked = Some(std::time::Instant::now());
        check.quota = Some(quota);
        cx.notify();
    }

    /// The fullest storage limit of an account, once known.
    pub fn storage_quota(&self, account: AccountId) -> Option<&kastell_core::model::Quota> {
        self.storage.get(&account).and_then(|check| check.quota.as_ref())
    }

    pub fn open_add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| AddAccountView::new(window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event: &AddAccountEvent, window, cx| {
            this.add_account = None;
            if let AddAccountEvent::Added(account) = event {
                this.load_cached(cx);
                this.watch(account.clone(), cx);
                this.sync_contacts(account.clone(), cx);
                this.sync_calendars(account.clone(), cx);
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
    /// the inbox of the current account is opened as soon as it is known.
    fn ensure_mailbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.section != Section::Mail
            || self.settings_page.is_some()
            || self.compose.is_some()
            || self.mail_view.is_some()
        {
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

    /// The narrow bar on the far left: the app's sections and the settings.
    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let in_settings = self.settings_page.is_some();
        let settings = match self.current_entry() {
            Some(entry) => {
                let account_id = entry.account.id;
                let label = t_args(cx, "sidebar-settings", &[("account", &entry.account.email.to_string())]);
                let open = cx.listener(move |this, _, window, cx| this.open_settings(account_id, window, cx));
                rail_item(format!("account-settings-{account_id}"), IconName::Settings, label, in_settings, open, cx)
            }
            None => {
                let open = cx.listener(|this, _, window, cx| this.show_settings(SettingsPage::Appearance, window, cx));
                rail_item("nav-settings".into(), IconName::Settings, t(cx, "settings-heading"), in_settings, open, cx)
            }
        };
        let show_mail = cx.listener(|this, _, _, cx| this.show_mail(cx));
        let show_contacts = cx.listener(|this, _, window, cx| this.show_contacts(window, cx));
        let show_calendar = cx.listener(|this, _, _, cx| this.show_calendar(cx));
        let files = self.current_account().filter(|a| self.has_files(a.id)).map(|_| {
            let show_files = cx.listener(|this, _, window, cx| this.show_files(window, cx));
            rail_item(
                "nav-files".into(),
                IconName::FolderOpen,
                t(cx, "nav-files"),
                !in_settings && self.section == Section::Files,
                show_files,
                cx,
            )
        });
        div()
            .id("navigation")
            .role(Role::Navigation)
            .test_support()
            .aria_label(t(cx, "nav-label"))
            .w(theme::RAIL_WIDTH)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .py_3()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(div().pb_2().child(img(theme::logo_mark(theme.mode)).size(px(32.))))
            .child(rail_item(
                "nav-mail".into(),
                IconName::Mail,
                t(cx, "nav-mail"),
                !in_settings && self.section == Section::Mail,
                show_mail,
                cx,
            ))
            .child(rail_item(
                "nav-contacts".into(),
                IconName::Users,
                t(cx, "nav-contacts"),
                !in_settings && self.section == Section::Contacts,
                show_contacts,
                cx,
            ))
            .child(rail_item(
                "nav-calendar".into(),
                IconName::Calendar,
                t(cx, "nav-calendar"),
                !in_settings && self.section == Section::Calendar,
                show_calendar,
                cx,
            ))
            .children(files)
            .child(div().flex_1())
            .child(settings)
    }

    /// The folders of one account as a tree, under the account's heading.
    fn render_folders(&self, entry: &AccountEntry, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let account_id = entry.account.id;
        let mut list = div()
            .id(SharedString::from(format!("folders-{account_id}")))
            .role(Role::Tree)
            .test_support()
            .aria_label(t_args(cx, "sidebar-folders-of", &[("account", &entry.account.display_name)]))
            .flex()
            .flex_col()
            .gap_0p5();
        let settings = sidebar_settings(cx);
        let has_children = |id: &str| entry.mailboxes.iter().any(|m| m.parent_id.as_deref() == Some(id));
        // Leaves keep room for the arrow when any folder of the account has one,
        // so the folder icons line up.
        let nested = entry.mailboxes.iter().any(|m| has_children(&m.id));
        // Subfolders show only while every folder above them is open.
        let mut folded_below: Option<usize> = None;
        for (mailbox, depth) in kastell_core::model::mailbox_tree(&entry.mailboxes) {
            if folded_below.is_some_and(|folded| depth > folded) {
                continue;
            }
            folded_below = None;
            let fold = has_children(&mailbox.id).then(|| settings.is_expanded(account_id, &mailbox.id));
            if fold == Some(false) {
                folded_below = Some(depth);
            }
            list = list.child(self.render_folder_row(entry, mailbox, Some(TreeSpot { depth, fold, nested }), cx));
        }
        list
    }

    /// The starred folders of all accounts, in the order they were starred.
    /// Folders that are gone (or whose account is) are left out.
    fn render_favorites(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let favorites = sidebar_settings(cx).favorites;
        let rows: Vec<AnyElement> = favorites
            .iter()
            .filter_map(|favorite| {
                let entry = self.accounts.iter().find(|e| e.account.id == favorite.account)?;
                let mailbox = entry.mailboxes.iter().find(|m| m.id == favorite.mailbox)?;
                Some(self.render_folder_row(entry, mailbox, None, cx))
            })
            .collect();
        let content = if rows.is_empty() {
            div()
                .id("favorites-empty")
                .test_support()
                .role(Role::Paragraph)
                .aria_label(t(cx, "sidebar-favorites-empty"))
                .px_3()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t(cx, "sidebar-favorites-empty"))
                .into_any_element()
        } else {
            div()
                .id("favorites")
                .role(Role::List)
                .test_support()
                .aria_label(t(cx, "sidebar-favorites"))
                .flex()
                .flex_col()
                .gap_0p5()
                .children(rows)
                .into_any_element()
        };
        div().flex().flex_col().gap_1().child(section_label(t(cx, "sidebar-favorites"), cx)).child(content)
    }

    /// One folder in the sidebar: in the account's tree (with its place
    /// there) or among the favorites. Hovering shows the star that adds the
    /// folder to the favorites or takes it out again; mail can be dropped on
    /// it. In the tree an arrow on the left opens and folds its subfolders.
    fn render_folder_row(
        &self,
        entry: &AccountEntry,
        mailbox: &Mailbox,
        tree: Option<TreeSpot>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let account_id = entry.account.id;
        let in_favorites = tree.is_none();
        let fold = tree.and_then(|spot| spot.fold);
        let prefix = if in_favorites { "favorite" } else { "mailbox" };
        let row_id = SharedString::from(format!("{prefix}-{account_id}-{}", mailbox.id));
        let selected = self.selected.as_ref().is_some_and(|(a, m)| *a == account_id && *m == mailbox.id);
        let favorite = sidebar_settings(cx).is_favorite(account_id, &mailbox.id);
        let hovered = self.hovered_folder.as_ref() == Some(&row_id);
        let has_children = entry.mailboxes.iter().any(|m| m.parent_id.as_deref() == Some(mailbox.id.as_str()));
        let shareable = entry.account.features().folder_sharing && mailbox.may_share();
        let menu_mailbox = FolderMenu {
            id: mailbox.id.clone(),
            name: mailbox.name.clone(),
            role: mailbox.role,
            has_children,
            shareable,
            favorite,
        };
        let mailbox_id = mailbox.id.clone();
        // Folders that only hold others, such as IMAP's "Shared Folders",
        // cannot be opened.
        let readable = mailbox.may_read();
        // A folded folder also counts the unread mail of its subfolders, so
        // new mail there is not missed.
        let unread_count = if fold == Some(false) {
            mailbox.unread_emails + unread_below(&entry.mailboxes, &mailbox.id)
        } else {
            mailbox.unread_emails
        };
        let unread = (unread_count > 0).then(|| {
            let count = unread_count.to_string();
            div()
                .id(SharedString::from(format!("{prefix}-unread-{account_id}-{}", mailbox.id)))
                .aria_label(t_args(cx, "sidebar-unread", &[("count", &count)]))
                .min_w(px(22.))
                .px_1p5()
                .rounded_full()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .justify_center()
                .when(selected, |el| el.bg(theme.background).text_color(theme.sidebar_accent_foreground))
                .when(!selected, |el| el.bg(theme.secondary).text_color(theme.muted_foreground))
                .child(count)
        });
        // The star shows while the pointer is on the folder; in the tree a
        // favorite keeps its filled star, so it can be told apart.
        let star = (hovered || (favorite && !in_favorites)).then(|| {
            let key = if favorite { "sidebar-favorite-remove" } else { "sidebar-favorite-add" };
            let label = t_args(cx, key, &[("folder", &mailbox.name)]);
            let (icon, color) =
                if favorite { (IconName::StarFill, theme.warning) } else { (IconName::Star, theme.muted_foreground) };
            let toggle_id = mailbox.id.clone();
            div()
                .id(SharedString::from(format!("{prefix}-star-{account_id}-{}", mailbox.id)))
                .pressable(cx)
                .role(Role::Button)
                .test_support()
                .aria_label(label.clone())
                .flex_none()
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|el| el.bg(theme.background))
                .child(Icon::new(icon).small().text_color(color))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_favorite(account_id, &toggle_id, cx);
                }))
        });
        // Among the favorites the account is named when there are several.
        let account_name = (in_favorites && self.accounts.len() > 1).then(|| {
            div()
                .flex_none()
                .max_w(px(80.))
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(entry.account.display_name.clone())
        });
        let label = if in_favorites {
            t_args(cx, "sidebar-favorite-label", &[("folder", &mailbox.name), ("account", &entry.account.display_name)])
        } else {
            SharedString::from(mailbox.name.clone())
        };
        let icon_color = if selected { theme.sidebar_accent_foreground } else { theme.muted_foreground };
        // The arrow that opens or folds the subfolders; other folders of a
        // nested tree keep its room free.
        let arrow = tree.filter(|spot| spot.nested).map(|_| {
            let slot = div().flex_none().size(px(16.)).flex().items_center().justify_center();
            let Some(open) = fold else { return slot.into_any_element() };
            let key = if open { "sidebar-subfolders-hide" } else { "sidebar-subfolders-show" };
            let label = t_args(cx, key, &[("folder", &mailbox.name)]);
            let toggle_id = mailbox.id.clone();
            slot.id(SharedString::from(format!("mailbox-fold-{account_id}-{}", mailbox.id)))
                .pressable(cx)
                .role(Role::Button)
                .test_support()
                .aria_label(label)
                .aria_expanded(open)
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|el| el.bg(theme.background))
                .child(
                    Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                        .xsmall()
                        .text_color(icon_color),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_folder_expanded(account_id, &toggle_id, cx);
                }))
                .into_any_element()
        });
        let indent = match tree {
            None => 12.,
            // The arrow takes the room the icon had before.
            Some(spot) if spot.nested => 10. + 16. * spot.depth as f32,
            Some(spot) => 28. + 16. * spot.depth as f32,
        };
        let drop_bg = theme.list_active;
        let weak = cx.entity().downgrade();
        let hover_key = row_id.clone();
        div()
            .id(row_id)
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.hover_folder(&hover_key, *hovered, cx)))
            .pressable(cx)
            .role(if in_favorites { Role::ListItem } else { Role::TreeItem })
            .test_support()
            .aria_label(label)
            .when_some(fold, |el, open| el.aria_expanded(open))
            .flex()
            .items_center()
            .gap_2()
            .h(px(34.))
            // In the tree the folders sit under the account's name.
            .pl(px(indent))
            .pr_2()
            .rounded(theme.radius)
            .when(readable, |el| el.cursor_pointer())
            .when(!readable, |el| el.text_color(theme.muted_foreground))
            .when(selected, |el| {
                el.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground).font_weight(FontWeight::MEDIUM)
            })
            .when(!selected, |el| el.hover(|el| el.bg(theme.secondary)))
            .children(arrow)
            .child(Icon::new(mailbox_icon(mailbox.role)).small().text_color(icon_color))
            .child(div().flex_1().min_w_0().truncate().child(mailbox.name.clone()))
            .children(account_name)
            .children(star)
            .children(unread)
            .drag_over::<DraggedThreads>(
                move |style, dragged, _, _| {
                    if dragged.account == account_id { style.bg(drop_bg) } else { style }
                },
            )
            .on_drop(cx.listener({
                let mailbox_id = mailbox.id.clone();
                move |this, dragged: &DraggedThreads, _, cx| this.drop_threads(dragged, mailbox_id.clone(), cx)
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                if readable {
                    this.select_mailbox(account_id, mailbox_id.clone(), window, cx);
                }
            }))
            .context_menu(move |menu, _, cx| folder_menu(menu, &weak, account_id, &menu_mailbox, cx))
            .into_any_element()
    }

    /// Remembers which sidebar folder the pointer is on, for its star.
    pub fn hover_folder(&mut self, row: &SharedString, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.hovered_folder = Some(row.clone());
        } else if self.hovered_folder.as_ref() == Some(row) {
            self.hovered_folder = None;
        }
        cx.notify();
    }

    /// Adds a folder to the favorites at the top of the sidebar, or takes it out.
    pub fn toggle_favorite(&mut self, account: AccountId, mailbox: &str, cx: &mut Context<Self>) {
        update_sidebar_settings(cx, |settings| settings.toggle_favorite(account, mailbox));
        cx.notify();
    }

    /// Shows or folds away the subfolders of a folder in the sidebar.
    pub fn toggle_folder_expanded(&mut self, account: AccountId, mailbox: &str, cx: &mut Context<Self>) {
        update_sidebar_settings(cx, |settings| settings.toggle_expanded(account, mailbox));
        cx.notify();
    }

    /// Shows or hides the folders of an account in the sidebar.
    pub fn toggle_account_folders(&mut self, account: AccountId, cx: &mut Context<Self>) {
        update_sidebar_settings(cx, |settings| settings.toggle_collapsed(account));
        cx.notify();
    }

    pub fn folder_dialog(&self) -> Option<&FolderDialog> {
        self.folder_dialog.as_ref()
    }

    /// Opens the dialog to create, rename or delete a folder.
    pub fn open_folder_dialog(
        &mut self,
        account: AccountId,
        action: FolderAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = match &action {
            FolderAction::Rename { name, .. } => Some(name.clone()),
            FolderAction::Create { .. } => Some(String::new()),
            FolderAction::Delete { .. } => None,
        };
        let name = current.map(|value| {
            let placeholder = t(cx, "folder-name");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value));
            window.focus(&input.focus_handle(cx), cx);
            input
        });
        let subscription = name.as_ref().map(|input| {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.confirm_folder_dialog(cx);
                }
            })
        });
        self.folder_dialog =
            Some(FolderDialog { account, action, name, error: None, busy: false, _subscription: subscription });
        cx.notify();
    }

    pub fn file_picker(&self) -> Option<&Entity<FilePickerView>> {
        self.file_picker.as_ref().map(|(view, _)| view)
    }

    /// Opens the dialog that picks from the account's file storage; `done`
    /// gets what was picked, then the dialog closes.
    pub fn open_file_picker(
        &mut self,
        account: Account,
        purpose: PickFor,
        cx: &mut Context<Self>,
        done: impl Fn(&mut Self, &FilePickerEvent, &mut Context<Self>) + 'static,
    ) {
        let view = cx.new(|cx| FilePickerView::new(account, purpose, cx));
        let subscription = cx.subscribe(&view, move |this, _, event: &FilePickerEvent, cx| {
            done(this, event, cx);
            this.file_picker = None;
            cx.notify();
        });
        self.file_picker = Some((view, subscription));
        cx.notify();
    }

    pub fn share_folder(&self) -> Option<&Entity<ShareFolderView>> {
        self.share_folder.as_ref().map(|(view, _)| view)
    }

    /// Opens the dialog that shares a folder with other users.
    pub fn open_share_folder(
        &mut self,
        account: AccountId,
        mailbox: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account) else { return };
        let Some(mailbox) = entry.mailboxes.iter().find(|m| m.id == mailbox).cloned() else { return };
        let account = entry.account.clone();
        let view = cx.new(|cx| ShareFolderView::new(account.clone(), mailbox, window, cx));
        let subscription = cx.subscribe(&view, move |this, _, event: &ShareFolderEvent, cx| match event {
            ShareFolderEvent::Changed(mailboxes) => this.mailboxes_changed(account.id, mailboxes.clone(), cx),
            ShareFolderEvent::Closed => {
                this.share_folder = None;
                cx.notify();
            }
        });
        self.share_folder = Some((view, subscription));
        cx.notify();
    }

    pub fn close_folder_dialog(&mut self, cx: &mut Context<Self>) {
        self.folder_dialog = None;
        cx.notify();
    }

    /// Runs what the folder dialog asks for on the server.
    pub fn confirm_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.folder_dialog else { return };
        if dialog.busy {
            return;
        }
        let name = dialog.name.as_ref().map(|input| input.read(cx).value().trim().to_owned()).unwrap_or_default();
        if dialog.name.is_some() && name.is_empty() {
            dialog.error = Some(t(cx, "folder-name-missing"));
            cx.notify();
            return;
        }
        let Some(account) = self.accounts.iter().find(|e| e.account.id == dialog.account).map(|e| e.account.clone())
        else {
            return;
        };
        dialog.busy = true;
        dialog.error = None;
        let action = dialog.action.clone();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run({
            let (account, action) = (account.clone(), action.clone());
            async move {
                match &action {
                    FolderAction::Create { parent } => {
                        core.create_mailbox(&account, &name, parent.as_deref()).await.map(|(_, list)| list)
                    }
                    FolderAction::Rename { id, .. } => core.rename_mailbox(&account, id, &name).await,
                    FolderAction::Delete { id, .. } => core.delete_mailbox(&account, id).await,
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(mailboxes) => {
                        this.folder_dialog = None;
                        this.mailboxes_changed(account.id, mailboxes, cx);
                        if let FolderAction::Delete { id, .. } = &action
                            && this.selected.as_ref().is_some_and(|(a, m)| *a == account.id && m == id)
                        {
                            // The open folder is gone: the mail view opens the inbox.
                            this.mail_view = None;
                            this.selected = Some((account.id, String::new()));
                        }
                    }
                    Err(error) => {
                        if let Some(dialog) = &mut this.folder_dialog {
                            dialog.busy = false;
                            dialog.error = Some(toast::load_failed(&error, cx));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// New folder data for an account, from a folder change.
    fn mailboxes_changed(&mut self, account: AccountId, mailboxes: Vec<Mailbox>, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.mail_view
            && view.read(cx).account().id == account
        {
            let mailboxes = mailboxes.clone();
            view.update(cx, |view, cx| view.set_mailboxes(mailboxes, cx));
        }
        if let Some(entry) = self.accounts.iter_mut().find(|e| e.account.id == account) {
            entry.mailboxes = mailboxes;
        }
        cx.notify();
    }

    /// Marks every message of a folder as read.
    pub fn mark_folder_read(&mut self, account: AccountId, mailbox: String, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.iter().find(|e| e.account.id == account).map(|e| e.account.clone()) else {
            return;
        };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run({
            let account = account.clone();
            async move { core.mark_mailbox_read(&account, &mailbox).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    tracing::warn!(%error, "could not mark the folder as read");
                }
                this.sync_account(account.clone(), cx);
                if this.selected.as_ref().is_some_and(|(selected, _)| *selected == account.id) {
                    this.refresh_mail_view(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn render_folder_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.folder_dialog.as_ref()?;
        let theme = cx.theme().clone();
        let (title, confirm, text) = match &dialog.action {
            FolderAction::Create { parent: None } => (t(cx, "folder-new"), t(cx, "folder-create"), None),
            FolderAction::Create { parent: Some(_) } => (t(cx, "folder-new-sub"), t(cx, "folder-create"), None),
            FolderAction::Rename { .. } => (t(cx, "folder-rename"), t(cx, "folder-rename-confirm"), None),
            FolderAction::Delete { name, .. } => (
                t(cx, "folder-delete"),
                t(cx, "action-delete"),
                Some(t_args(cx, "folder-delete-hint", &[("name", name)])),
            ),
        };
        let danger = matches!(dialog.action, FolderAction::Delete { .. });
        let error = dialog.error.clone().map(|error| {
            div()
                .id("folder-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(error.clone())
                .text_sm()
                .text_color(theme.danger)
                .child(error)
        });
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.overlay)
                .child(
                    div()
                        .id("folder-dialog")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(title.clone())
                        .w(px(400.))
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
                        .children(text.map(|text| div().text_sm().text_color(theme.muted_foreground).child(text)))
                        .children(
                            dialog
                                .name
                                .as_ref()
                                .map(|input| Input::new(input).id("folder-name").aria_label(t(cx, "folder-name"))),
                        )
                        .children(error)
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("folder-cancel")
                                        .ghost()
                                        .label(t(cx, "dialog-cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| this.close_folder_dialog(cx))),
                                )
                                .child(
                                    Button::new("folder-confirm")
                                        .when(danger, |b| b.danger())
                                        .when(!danger, |b| b.primary())
                                        .label(confirm)
                                        .loading(dialog.busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.confirm_folder_dialog(cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Conversations dropped on a folder move there.
    pub fn drop_threads(&mut self, dragged: &DraggedThreads, to: String, cx: &mut Context<Self>) {
        let Some((view, _)) = &self.mail_view else { return };
        if view.read(cx).account().id != dragged.account {
            return;
        }
        let ids = dragged.thread_ids.clone();
        view.update(cx, |view, cx| view.move_threads(ids, to, cx));
    }

    fn render_appearance(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = theme::appearance(cx);
        let theme = cx.theme();
        let mut switcher = div()
            .id("appearance")
            .role(Role::RadioGroup)
            .test_support()
            .aria_label(t(cx, "appearance-label"))
            .flex()
            .gap_0p5()
            .p_0p5()
            .rounded(theme.radius)
            .bg(theme.secondary);
        for appearance in theme::Appearance::ALL {
            let (icon, key) = match appearance {
                theme::Appearance::System => (IconName::Monitor, "appearance-system"),
                theme::Appearance::Light => (IconName::Sun, "appearance-light"),
                theme::Appearance::Dark => (IconName::Moon, "appearance-dark"),
            };
            let label = t(cx, key);
            switcher = switcher.child(
                Button::new(SharedString::from(format!("appearance-{}", appearance.as_str())))
                    .ghost()
                    .small()
                    .icon(Icon::new(icon))
                    .accessibility_label(label.clone())
                    .tooltip(label)
                    .toggled(current == appearance)
                    .aria_selected(current == appearance)
                    .on_click(move |_, window, cx| theme::set_appearance(appearance, window, cx)),
            );
        }
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_2()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(t(cx, "appearance-label"))
            .child(switcher)
    }

    /// Every account with its folders below it. A click on the account folds
    /// its folders away or shows them again.
    fn render_accounts(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let settings = sidebar_settings(cx);
        let mut list = div()
            .id("accounts")
            .role(Role::List)
            .test_support()
            .aria_label(t(cx, "sidebar-accounts"))
            .flex()
            .flex_col()
            .gap_1();
        // Accounts with only calendars and contacts have no folders.
        for entry in self.accounts.iter().filter(|e| e.account.has_mail()) {
            let id = entry.account.id;
            let email = account_label(&entry.account, cx).to_string();
            let expanded = !settings.is_collapsed(id);
            // Folded away, the account shows the unread mail of its inbox.
            let unread = (!expanded)
                .then(|| entry.mailboxes.iter().find(|m| m.role == Some(MailboxRole::Inbox)))
                .flatten()
                .map(|m| m.unread_emails)
                .filter(|n| *n > 0)
                .map(|n| div().text_xs().text_color(theme.muted_foreground).child(n.to_string()));
            let chevron = if expanded { IconName::ChevronDown } else { IconName::ChevronRight };
            let header = div()
                .id(SharedString::from(format!("account-{id}")))
                .pressable(cx)
                .role(Role::Button)
                .test_support()
                .aria_label(SharedString::from(email.clone()))
                .aria_expanded(expanded)
                .flex()
                .items_center()
                .gap_2()
                .h(px(30.))
                .px_2()
                .rounded(theme.radius)
                .cursor_pointer()
                .font_weight(FontWeight::SEMIBOLD)
                .hover(|el| el.bg(theme.secondary))
                .child(Icon::new(chevron).small().text_color(theme.muted_foreground))
                .child(div().size(px(8.)).flex_none().rounded_full().bg(theme::avatar_color(&theme, &email)))
                .child(div().flex_1().min_w_0().truncate().child(entry.account.display_name.clone()))
                .children(unread)
                .tooltip({
                    let email = SharedString::from(email.clone());
                    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(email.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_account_folders(id, cx)));
            let storage = self.render_storage_meter(id, cx);
            let folders = expanded.then(|| self.render_folders(entry, cx));
            list = list.child(div().flex().flex_col().gap_0p5().child(header).children(storage).children(folders));
        }
        div().flex().flex_col().gap_1().child(section_label(t(cx, "sidebar-accounts"), cx)).child(list)
    }

    /// A thin bar under the account's name once its storage is 80 % full.
    /// A click opens the account details with the storage card.
    fn render_storage_meter(&self, id: AccountId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let quota = self.storage_quota(id)?;
        let share = quota.share();
        if share < STORAGE_SIDEBAR_FROM {
            return None;
        }
        let theme = cx.theme().clone();
        let percent = format!("{:.0}", (share * 100.).floor());
        let text = t_args(cx, "storage-sidebar", &[("percent", &percent)]);
        let color = if quota.is_nearly_full() { theme.danger } else { theme.warning };
        #[allow(clippy::cast_possible_truncation)]
        let fill = share.clamp(0., 1.) as f32;
        Some(
            div()
                .id(SharedString::from(format!("storage-meter-{id}")))
                .pressable(cx)
                .role(Role::ProgressIndicator)
                .test_support()
                .aria_label(text.clone())
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .pl(px(30.))
                .pb_1()
                .cursor_pointer()
                .child(div().text_xs().text_color(color).child(text))
                .child(
                    div()
                        .h(px(4.))
                        .w_full()
                        .rounded_full()
                        .bg(theme.muted)
                        .child(div().h_full().w(gpui_kit::relative(fill)).rounded_full().bg(color)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_settings(SettingsPage::Account(id, AccountPage::Account), window, cx);
                }))
                .into_any_element(),
        )
    }

    /// The mail sidebar: "New message", the favorite folders, and every
    /// account with its folders.
    fn render_sidebar(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let has_mail = self.first_mail_account().is_some();
        let favorites = has_mail.then(|| self.render_favorites(cx));
        let accounts = has_mail.then(|| self.render_accounts(cx));
        let appearance = Self::render_appearance(cx);
        let theme = cx.theme().clone();

        let sidebar = div()
            .id("sidebar")
            .w(width)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap_4()
            .p_3()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(div().px_2().pt_1().text_lg().font_weight(FontWeight::BOLD).child(t(cx, "app-title")))
            .child(
                Button::new("compose-button")
                    .primary()
                    .large()
                    .w_full()
                    .icon(Icon::new(IconName::SquarePen))
                    .label(t(cx, "sidebar-compose"))
                    .disabled(!has_mail)
                    .on_click(cx.listener(|this, _, window, cx| this.compose(ComposeMode::New, window, cx))),
            )
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .children(favorites)
                    .children(accounts),
            )
            .child(div().pt_3().border_t_1().border_color(theme.sidebar_border).child(appearance));
        layout::resizable(sidebar, Pane::Sidebar, cx)
    }

    /// The settings menu, in place of the sidebar while the settings are open.
    fn render_settings_nav(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let current = self.settings_page;
        let item =
            |id: SharedString, icon: IconName, label: SharedString, page: SettingsPage, cx: &mut Context<Self>| {
                let active = current == Some(page);
                div()
                    .id(id)
                    .role(Role::Tab)
                    .pressable(cx)
                    .test_support()
                    .aria_label(label.clone())
                    .aria_selected(active)
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(36.))
                    .px_3()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(active, |el| {
                        el.bg(theme.sidebar_accent)
                            .text_color(theme.sidebar_accent_foreground)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!active, |el| el.hover(|el| el.bg(theme.secondary)))
                    .child(Icon::new(icon).small().text_color(if active {
                        theme.sidebar_accent_foreground
                    } else {
                        theme.muted_foreground
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .on_click(cx.listener(move |this, _, window, cx| this.show_settings(page, window, cx)))
            };
        let general = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_label(t(cx, "settings-general"), cx))
            .child(item(
                "settings-nav-appearance".into(),
                IconName::Palette,
                t(cx, "appearance-label"),
                SettingsPage::Appearance,
                cx,
            ))
            .child(item(
                "settings-nav-themes".into(),
                IconName::SwatchBook,
                t(cx, "themes-title"),
                SettingsPage::Themes,
                cx,
            ))
            .child(item(
                "settings-nav-window".into(),
                IconName::Bell,
                t(cx, "window-settings-title"),
                SettingsPage::Window,
                cx,
            ))
            .child(item("settings-nav-about".into(), IconName::Info, t(cx, "about-title"), SettingsPage::About, cx));
        let mut accounts = Vec::new();
        for entry in &self.accounts {
            let id = entry.account.id;
            let mut group = div().flex().flex_col().gap_1().child(
                div()
                    .px_3()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(entry.account.display_name.clone()),
            );
            for page in AccountPage::of(&entry.account) {
                let (icon, key) = match page {
                    AccountPage::Identities => (IconName::Signature, "settings-identities"),
                    AccountPage::Connection => (IconName::SlidersHorizontal, "connection-title"),
                    AccountPage::Security => (IconName::ShieldCheck, "security-title"),
                    AccountPage::Vacation => (IconName::TreePalm, "vacation-title"),
                    AccountPage::Filters => (IconName::Funnel, "filters-title"),
                    AccountPage::Encryption => (IconName::Lock, "crypto-title"),
                    AccountPage::Assistants => (IconName::Bot, "mcp-title"),
                    AccountPage::Account => (IconName::UserCog, "settings-account"),
                };
                group = group.child(item(
                    SharedString::from(format!("settings-nav-{id}-{}", page.id())),
                    icon,
                    t(cx, key),
                    SettingsPage::Account(id, page),
                    cx,
                ));
            }
            accounts.push(group);
        }
        let add_label = t(cx, "sidebar-add-account");
        let add_account = div().flex().flex_col().gap_1().child(section_label(t(cx, "sidebar-accounts"), cx)).child(
            div()
                .id("add-account-button")
                .pressable(cx)
                .role(Role::Button)
                .test_support()
                .aria_label(add_label.clone())
                .flex()
                .items_center()
                .gap_3()
                .h(px(36.))
                .px_3()
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|el| el.bg(theme.secondary))
                .child(Icon::new(IconName::UserPlus).small().text_color(theme.muted_foreground))
                .child(div().flex_1().min_w_0().truncate().child(add_label))
                .on_click(cx.listener(|this, _, window, cx| this.open_add_account(window, cx))),
        );
        div()
            .id("settings-nav")
            .role(Role::TabList)
            .test_support()
            .aria_label(t(cx, "settings-heading"))
            .w(width)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap_5()
            .p_3()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(div().px_2().pt_1().text_lg().font_weight(FontWeight::BOLD).child(t(cx, "settings-heading")))
            .child(
                div()
                    .id("settings-nav-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(general)
                    .children(accounts)
                    .child(add_account),
            )
    }

    /// The appearance page of the settings: three cards to choose from.
    fn render_about_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let source = cx.global::<AppState>().updates.clone();
        let version = source.as_ref().map_or_else(update::current_version, |s| s.current_version.clone()).to_string();
        let checking = self.update_check == UpdateCheck::Checking;
        let status = match (&self.update, &self.update_check) {
            (_, UpdateCheck::Checking) => Some(t(cx, "about-checking")),
            (Some(UpdateStatus::Available { update, .. }), _) => {
                Some(t_args(cx, "update-available", &[("version", &update.version)]))
            }
            (Some(UpdateStatus::Installing { version }), _) => {
                Some(t_args(cx, "update-installing", &[("version", version)]))
            }
            (Some(UpdateStatus::Failed { error, .. }), _) => Some(t_args(cx, "update-failed", &[("details", error)])),
            (None, UpdateCheck::UpToDate) => Some(t(cx, "about-up-to-date")),
            (None, UpdateCheck::Failed(error)) => Some(t_args(cx, "about-check-failed", &[("details", error)])),
            (None, UpdateCheck::Idle) if source.is_none() => Some(t(cx, "about-no-updates")),
            (None, UpdateCheck::Idle) => None,
        };
        let can_install = matches!(self.update, Some(UpdateStatus::Available { .. } | UpdateStatus::Failed { .. }));
        let install_label = match &self.update {
            Some(
                UpdateStatus::Available { kind: InstallKind::Manual, .. }
                | UpdateStatus::Failed { kind: InstallKind::Manual, .. },
            ) => t(cx, "update-download"),
            _ => t(cx, "update-install"),
        };
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .id("about-version")
                    .role(Role::Paragraph)
                    .test_support()
                    .aria_label(t_args(cx, "about-version", &[("version", &version)]))
                    .child(t_args(cx, "about-version", &[("version", &version)])),
            )
            .children(status.map(|status| {
                div()
                    .id("update-check-status")
                    .role(Role::Status)
                    .test_support()
                    .aria_label(status.clone())
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(status)
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("check-updates")
                            .label(t(cx, "about-check"))
                            .loading(checking)
                            .disabled(source.is_none() || checking)
                            .on_click(cx.listener(|this, _, _, cx| this.check_for_updates(cx))),
                    )
                    .children(can_install.then(|| {
                        Button::new("about-install")
                            .primary()
                            .label(install_label)
                            .on_click(cx.listener(|this, _, _, cx| this.install_update(cx)))
                    })),
            );
        let card = settings_card("about-settings", t(cx, "about-card"), Some(t(cx, "about-hint")), content, cx)
            .into_any_element();
        let log_card = Self::render_log_card(cx);
        settings_page("about-page", t(cx, "about-title"), t(cx, "about-title"), None, vec![card, log_card], cx)
    }

    /// The log level and a way to the log files, to send along with a bug report.
    fn render_log_card(cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let dir = logging::default_dir();
        let folder = t_args(cx, "log-folder", &[("path", &dir.display().to_string())]);
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                Checkbox::new("log-verbose")
                    .label(t(cx, "log-verbose"))
                    .checked(logging::verbose(cx))
                    .on_click(|checked, _, cx| logging::set_verbose(*checked, cx)),
            )
            .child(
                div()
                    .id("log-folder")
                    .role(Role::Paragraph)
                    .test_support()
                    .aria_label(folder.clone())
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(folder),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(Button::new("log-export").label(t(cx, "log-export")).on_click(|_, _, cx| export_report(cx)))
                    .child(Button::new("log-open-folder").label(t(cx, "log-open-folder")).on_click(move |_, _, cx| {
                        let opened = std::fs::create_dir_all(&dir).and_then(|()| open::that_detached(&dir));
                        if let Err(error) = opened {
                            let text = t_args(cx, "log-open-failed", &[("details", &error.to_string())]);
                            toast::error(text, cx);
                        }
                    })),
            );
        settings_card("log-settings", t(cx, "log-card"), Some(t(cx, "log-hint")), content, cx).into_any_element()
    }

    fn render_appearance_page(cx: &mut Context<Self>) -> AnyElement {
        let current = theme::appearance(cx);
        let theme = cx.theme().clone();
        let options = theme::Appearance::ALL.map(|appearance| {
            let (icon, key, hint) = match appearance {
                theme::Appearance::System => (IconName::Monitor, "appearance-system", "appearance-system-hint"),
                theme::Appearance::Light => (IconName::Sun, "appearance-light", "appearance-light-hint"),
                theme::Appearance::Dark => (IconName::Moon, "appearance-dark", "appearance-dark-hint"),
            };
            let active = current == appearance;
            div()
                .id(SharedString::from(format!("appearance-option-{}", appearance.as_str())))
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
                .on_click(move |_, window, cx| theme::set_appearance(appearance, window, cx))
        });
        let card = settings_card(
            "appearance-settings",
            t(cx, "appearance-card"),
            Some(t(cx, "appearance-hint")),
            div().w_full().flex().gap_3().children(options),
            cx,
        );
        let chosen = crate::list_settings::list_settings(cx).quick_actions;
        let actions = crate::list_settings::QuickAction::ALL.map(|action| {
            let key = match action {
                crate::list_settings::QuickAction::Reply => "reader-reply",
                crate::list_settings::QuickAction::ReplyAll => "reader-reply-all",
                crate::list_settings::QuickAction::Read => "quick-action-read",
                crate::list_settings::QuickAction::Flag => "action-flag",
                crate::list_settings::QuickAction::Archive => "action-archive",
                crate::list_settings::QuickAction::Junk => "action-junk",
                crate::list_settings::QuickAction::Delete => "action-delete",
            };
            Checkbox::new(SharedString::from(format!("quick-action-option-{}", action.as_str())))
                .label(t(cx, key))
                .checked(chosen.contains(action))
                .on_click(cx.listener(move |_, _, _, cx| {
                    crate::list_settings::update_list_settings(cx, |settings| settings.quick_actions.toggle(action));
                    cx.notify();
                }))
        });
        let quick = settings_card(
            "quick-actions-settings",
            t(cx, "quick-actions-card"),
            Some(t(cx, "quick-actions-hint")),
            div().flex().flex_col().gap_2().children(actions),
            cx,
        );
        settings_page(
            "appearance-page",
            t(cx, "appearance-label"),
            t(cx, "appearance-label"),
            None,
            vec![card.into_any_element(), quick.into_any_element()],
            cx,
        )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.settings_page {
            Some(SettingsPage::Appearance) => return Self::render_appearance_page(cx),
            Some(SettingsPage::About) => return self.render_about_page(cx),
            Some(SettingsPage::Window) => return crate::closing::render_page(cx),
            Some(SettingsPage::Themes) => {
                if let Some(view) = &self.themes {
                    return view.clone().into_any_element();
                }
            }
            Some(SettingsPage::Account(..)) => {
                if let Some((view, _)) = &self.settings {
                    return view.clone().into_any_element();
                }
            }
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
                        .child(img(theme::logo(cx.theme().mode)).size(px(160.))),
                )
                .child(div().text_2xl().font_weight(FontWeight::SEMIBOLD).child(t(cx, "empty-title")))
                .child(div().text_color(theme.muted_foreground).child(t(cx, "empty-body")))
                .child(
                    Button::new("add-first-account")
                        .primary()
                        .label(t(cx, "sidebar-add-account"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_add_account(window, cx))),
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

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_mailbox(window, cx);
        let sidebar_width = layout::sidebar_width(window, cx);
        let theme = cx.theme();
        let (background, foreground, overlay) = (theme.background, theme.foreground, theme.overlay);
        let content = self.render_content(cx);
        let mcp_request = self.render_mcp_request(cx);
        let update_banner = self.render_update(cx);
        let folder_dialog = self.render_folder_dialog(cx);
        let close_prompt = crate::closing::render_prompt(self, cx);
        let share_folder = self.share_folder.as_ref().map(|(view, _)| {
            div().absolute().inset_0().flex().items_center().justify_center().bg(overlay).child(view.clone())
        });
        let file_picker = self.file_picker.as_ref().map(|(view, _)| {
            div().absolute().inset_0().flex().items_center().justify_center().bg(overlay).child(view.clone())
        });
        let dialog = self.add_account.as_ref().map(|(view, _)| {
            div().absolute().inset_0().flex().items_center().justify_center().bg(overlay).child(view.clone())
        });
        let toast = self.toast.as_ref().map(|toast| {
            let undo = toast.undo.is_some().then(|| {
                Button::new("undo-send")
                    .label(t(cx, "undo-send"))
                    .on_click(cx.listener(|this, _, window, cx| this.undo_send(window, cx)))
            });
            div().absolute().bottom_4().left_0().right_0().flex().justify_center().child(
                div()
                    .id("toast")
                    .role(Role::Status)
                    .test_support()
                    .aria_label(toast.message.clone())
                    .flex()
                    .items_center()
                    .gap_4()
                    .px_4()
                    .py_2()
                    .rounded_lg()
                    .shadow_lg()
                    .bg(cx.theme().popover)
                    .text_color(cx.theme().popover_foreground)
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(toast.message.clone())
                    .children(undo),
            )
        });
        let palette = self.render_palette(cx);
        let root = div().id("main-window").track_focus(&self.focus_handle).key_context(commands::CONTEXT);
        let title_bar = crate::title_bar::render(window, cx);
        let body = div()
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
                    .children(mcp_request)
                    .child(div().flex_1().min_h_0().child(content)),
            );
        self.register_commands(root, cx)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .children(title_bar)
            .child(body)
            .children(toast)
            .children(dialog)
            .children(folder_dialog)
            .children(share_folder)
            .children(file_picker)
            .children(palette)
            .children(close_prompt)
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
    name: String,
    role: Option<MailboxRole>,
    has_children: bool,
    shareable: bool,
    favorite: bool,
}

/// The context menu of a folder in the sidebar. Folders with a role
/// (inbox, trash, …) cannot be renamed or deleted; a folder with
/// subfolders cannot be deleted.
fn folder_menu(
    menu: PopupMenu,
    view: &gpui_kit::WeakEntity<MainWindow>,
    account: AccountId,
    folder: &FolderMenu,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let FolderMenu { id, name, role, has_children, shareable, favorite } = folder;
    let star = {
        let (view, id) = (view.clone(), id.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| this.toggle_favorite(account, &id, cx)).ok();
        }
    };
    let (star_key, star_icon) =
        if *favorite { ("folder-favorite-remove", IconName::StarOff) } else { ("folder-favorite-add", IconName::Star) };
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
        .separator()
        .item(PopupMenuItem::new(t(cx, star_key)).icon(Icon::new(star_icon)).on_click(star))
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

/// A button of the navigation bar: an icon on a tinted square when active.
/// Asks the release channel for a newer version, off the UI thread.
async fn fetch_update(state: &AppState, source: update::UpdateSource) -> Result<Option<Available>, String> {
    state
        .run(async move {
            tokio::task::spawn_blocking(move || update::check(&source)).await.unwrap_or_else(|e| Err(e.to_string()))
        })
        .await
}

fn rail_item(
    id: String,
    icon: IconName,
    label: SharedString,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(SharedString::from(id))
        .role(Role::Button)
        .pressable(cx)
        .test_support()
        .aria_label(label)
        .aria_selected(active)
        .size(px(40.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme.radius_lg)
        .cursor_pointer()
        .when(active, |el| el.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground))
        .when(!active, |el| el.text_color(theme.muted_foreground).hover(|el| el.bg(theme.secondary)))
        .child(Icon::new(icon))
        .on_click(on_click)
        .into_any_element()
}

/// A small upper-case heading such as "FOLDERS".
fn section_label(label: SharedString, cx: &App) -> impl IntoElement {
    div()
        .px_3()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().muted_foreground)
        .child(SharedString::from(label.to_uppercase()))
}

/// A round avatar with the initials of a name. The avatar colors are light
/// in the dark theme, so the initials take the primary foreground color.
pub fn avatar(name: &str, key: &str, size: Pixels, cx: &App) -> Div {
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
        let Ok(Ok(Some(path))) = chosen.await else { return };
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

/// Says when the separate sign-in for an account's calendars and contacts
/// (Google) ran out: it does not come back by itself.
fn tell_dav_sign_in_expired(error: &kastell_core::Error, email: &str, cx: &mut gpui_kit::AsyncApp) {
    if matches!(error, kastell_core::Error::DavUnauthorized) {
        cx.update(|cx| {
            let details = toast::error_text(error, cx);
            toast::error(t_args(cx, "error-account", &[("account", email), ("details", &details)]), cx);
        });
    }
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
