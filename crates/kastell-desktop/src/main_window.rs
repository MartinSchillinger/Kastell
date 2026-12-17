//! The main window: accounts and mailboxes on the left, content on the right.

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants};
use std::time::Duration;

use gpui_kit::component::Disableable;
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, Role, SharedString,
    Styled, Subscription, Task, TestSupportExt, Window, div, img, prelude::*, px,
};
use kastell_core::account::{Account, AccountId};
use kastell_core::compose::Draft;
use kastell_core::jmap::{Mailbox, SentMessage};
use kastell_core::mcp::{Action, Request};

use crate::account_settings::{AccountSettingsView, SettingsEvent};
use crate::add_account::{AddAccountEvent, AddAccountView};
use crate::compose_view::{ComposeEvent, ComposeMode, ComposeView, UNDO_SECS};
use crate::i18n::{t, t_args};
use crate::mail_view::{MailView, MailViewEvent};
use crate::state::AppState;
use crate::theme;
use crate::update::{self, Available, InstallKind};

/// How often the window looks for requests from AI assistants.
pub const MCP_POLL: Duration = Duration::from_secs(2);

/// A newer version of Kastell, as the bar at the top shows it.
#[derive(Debug, Clone)]
pub enum UpdateStatus {
    Available { update: Available, kind: InstallKind },
    Installing { version: String },
    Failed { update: Available, kind: InstallKind, error: SharedString },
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
    mail_view: Option<(Entity<MailView>, Subscription)>,
    add_account: Option<(Entity<AddAccountView>, Subscription)>,
    compose: Option<(Entity<ComposeView>, Subscription)>,
    settings: Option<(Entity<AccountSettingsView>, Subscription)>,
    toast: Option<Toast>,
    mcp_requests: Vec<Request>,
    _mcp_poll: Task<()>,
    update: Option<UpdateStatus>,
    /// The version the user put off with "Later"; not shown again.
    update_dismissed: Option<String>,
    _update_checks: Option<Task<()>>,
    push: tokio::sync::mpsc::UnboundedSender<AccountId>,
    _push_listener: Task<()>,
    _appearance: Subscription,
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
                    let source = source.clone();
                    let found = state
                        .run(async move {
                            tokio::task::spawn_blocking(move || update::check(&source))
                                .await
                                .unwrap_or_else(|e| Err(e.to_string()))
                        })
                        .await;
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
        let mut this = Self {
            accounts: Vec::new(),
            selected: None,
            mail_view: None,
            add_account: None,
            compose: None,
            settings: None,
            toast: None,
            mcp_requests: Vec::new(),
            _mcp_poll: mcp_poll,
            update: None,
            update_dismissed: None,
            _update_checks: update_checks,
            push,
            _push_listener: push_listener,
            _appearance: appearance,
        };
        this.load_cached(cx);
        this.sync_all(cx);
        for entry in &this.accounts {
            this.watch(entry.account.clone(), cx);
        }
        this
    }

    /// Starts listening for push notifications of an account.
    fn watch(&self, account: Account, cx: &mut Context<Self>) {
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
        cx.spawn(async move |this, cx| {
            if let Err(error) = sync.await {
                tracing::warn!(%error, "delta sync failed");
            }
            this.update(cx, |this, cx| {
                this.sync_account(account, cx);
                if this.selected.as_ref().is_some_and(|(selected, _)| *selected == id) {
                    this.refresh_mail_view(cx);
                }
            })
            .ok();
        })
        .detach();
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

    /// Shows the settings of an account in the content area.
    pub fn open_settings(&mut self, account_id: AccountId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account_id) else { return };
        let account = entry.account.clone();
        let view = cx.new(|cx| AccountSettingsView::new(account, window, cx));
        let subscription = cx.subscribe(&view, |this, _, event: &SettingsEvent, cx| {
            this.settings = None;
            if let SettingsEvent::RemoveAccount(id) = event {
                this.remove_account(*id, cx);
            }
            cx.notify();
        });
        self.compose = None;
        self.settings = Some((view, subscription));
        cx.notify();
    }

    /// Removes an account and everything Kastell stored for it.
    pub fn remove_account(&mut self, id: AccountId, cx: &mut Context<Self>) {
        if let Err(error) = cx.global::<AppState>().core.remove_account(id) {
            tracing::error!(%error, "could not remove account");
        }
        if self.selected.as_ref().is_some_and(|(account, _)| *account == id) {
            self.selected = None;
            self.mail_view = None;
        }
        self.load_cached(cx);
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
    fn current_account(&self) -> Option<Account> {
        let selected = self.selected.as_ref().map(|(id, _)| *id);
        self.accounts
            .iter()
            .find(|e| Some(e.account.id) == selected)
            .or_else(|| self.accounts.first())
            .map(|e| e.account.clone())
    }

    /// Opens the compose pane in place of the message list.
    pub fn compose(&mut self, mode: ComposeMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(account) = self.current_account() else { return };
        let view = cx.new(|cx| ComposeView::new(account, mode, window, cx));
        let subscription = cx.subscribe(&view, |this, view, event: &ComposeEvent, cx| {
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
        self.settings = None;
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
        let view = cx.new(|cx| MailView::new(account.clone(), mailbox_id, window, cx));
        let subscription =
            cx.subscribe_in(&view, window, move |this, _, event: &MailViewEvent, window, cx| match event {
                MailViewEvent::Compose(mode) => this.compose(mode.clone(), window, cx),
                MailViewEvent::Changed => this.sync_account(account.clone(), cx),
            });
        self.mail_view = Some((view, subscription));
        self.compose = None;
        self.settings = None;
        cx.notify();
    }

    pub fn is_adding_account(&self) -> bool {
        self.add_account.is_some()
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
    }

    /// Refreshes the mailboxes of every account from the servers.
    fn sync_all(&mut self, cx: &mut Context<Self>) {
        for entry in &self.accounts {
            self.sync_account(entry.account.clone(), cx);
        }
    }

    fn sync_account(&self, account: Account, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let id = account.id;
        let task = state.run(async move { core.sync_mailboxes(&account).await });
        cx.spawn(async move |this, cx| match task.await {
            Ok(mailboxes) => {
                this.update(cx, |this, cx| {
                    if let Some(entry) = this.accounts.iter_mut().find(|e| e.account.id == id) {
                        entry.mailboxes = mailboxes;
                        cx.notify();
                    }
                })
                .ok();
            }
            Err(error) => tracing::warn!(%error, account = %id, "mailbox sync failed"),
        })
        .detach();
    }

    pub fn open_add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| AddAccountView::new(window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event: &AddAccountEvent, window, cx| {
            this.add_account = None;
            if let AddAccountEvent::Added(account) = event {
                this.load_cached(cx);
                this.watch(account.clone(), cx);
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

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut list = div().flex().flex_col().gap_3().flex_1();
        for entry in &self.accounts {
            let account_id = entry.account.id;
            let settings_label = t_args(cx, "sidebar-settings", &[("account", &entry.account.email.to_string())]);
            let mut group = div().flex().flex_col().gap_0p5().child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(entry.account.display_name.clone()),
                    )
                    .child(
                        Button::new(SharedString::from(format!("account-settings-{account_id}")))
                            .ghost()
                            .compact()
                            .label("⚙")
                            .accessibility_label(settings_label.clone())
                            .tooltip(settings_label)
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.open_settings(account_id, window, cx)),
                            ),
                    ),
            );
            for mailbox in &entry.mailboxes {
                let selected = self.selected.as_ref().is_some_and(|(a, m)| *a == account_id && *m == mailbox.id);
                let mailbox_id = mailbox.id.clone();
                let unread = (mailbox.unread_emails > 0).then(|| {
                    let count = mailbox.unread_emails.to_string();
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(count.clone())
                        .id(SharedString::from(format!("unread-{account_id}-{}", mailbox.id)))
                        .aria_label(t_args(cx, "sidebar-unread", &[("count", &count)]))
                });
                group = group.child(
                    div()
                        .id(SharedString::from(format!("mailbox-{account_id}-{}", mailbox.id)))
                        .role(Role::TreeItem)
                        .test_support()
                        .aria_label(SharedString::from(mailbox.name.clone()))
                        .flex()
                        .justify_between()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |el| el.bg(theme.list_active))
                        .hover(|el| el.bg(theme.secondary))
                        .child(mailbox.name.clone())
                        .children(unread)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_mailbox(account_id, mailbox_id.clone(), window, cx);
                        })),
                );
            }
            list = list.child(group);
        }

        div()
            .id("sidebar")
            .w(px(260.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                Button::new("compose-button")
                    .primary()
                    .label(t(cx, "sidebar-compose"))
                    .disabled(self.accounts.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.compose(ComposeMode::New, window, cx))),
            )
            .child(div().px_2().text_sm().font_weight(FontWeight::SEMIBOLD).child(t(cx, "sidebar-accounts")))
            .child(list)
            .child(
                Button::new("add-account-button")
                    .label(t(cx, "sidebar-add-account"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_add_account(window, cx))),
            )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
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
        if let Some((view, _)) = &self.settings {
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (background, foreground, overlay) = (theme.background, theme.foreground, theme.overlay);
        let content = self.render_content(cx);
        let mcp_request = self.render_mcp_request(cx);
        let update_banner = self.render_update(cx);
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
        div()
            .size_full()
            .relative()
            .flex()
            .bg(background)
            .text_color(foreground)
            .child(self.render_sidebar(cx))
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
            )
            .children(toast)
            .children(dialog)
    }
}
