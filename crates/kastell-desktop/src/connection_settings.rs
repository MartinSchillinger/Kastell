//! The connection page of an account's settings: the protocol and its
//! servers, the sign-in and how often Kastell checks for news. Everything
//! the search found when the account was added can be changed here by
//! hand, as in other mail programs. Changes are tried with the server
//! before they are saved, unless the user saves them anyway. How often to
//! check is saved at once.
//!
//! A mail account can move to the other mail protocol (JMAP or IMAP + SMTP)
//! here, without being added again: Kastell looks up the address's servers
//! for the fields and loads the account anew once the change is saved.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Selectable, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, Role, SharedString,
    Styled, TestSupportExt, Window, div, prelude::*,
};
use kastell_core::account::{
    Account, AuthMethod, DavServers, Endpoint, ExtraServers, ImapServers, POLL_CHOICES, Security, Server, SyncSettings,
};
use kastell_core::discovery::{Discoverer, NoSrv, ServiceReport, SystemResolver, parse_server_input};
use kastell_core::mail_settings::endpoint_from_fields;
use kastell_core::service::ConnectionChange;
use url::Url;

use crate::access_keys::AccessKeys as _;
use crate::account_settings::settings_card;
use crate::i18n::{self, t, t_args};
use crate::mail_rules::{NotSaved, unsaved_label};
use crate::security_settings::AccountChanged;
use crate::settings_change::{SettingChange, Undo, announce, withdraw};
use crate::state::{AppState, CoreTask};
use crate::text_size::sized;
use crate::toast;

/// Where saving stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    /// The check failed; the settings can still be saved without it.
    Failed(SharedString),
    /// What was typed is not a valid server.
    Invalid,
}

/// The protocols the page offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Jmap,
    Imap,
    /// Only calendars and contacts; such accounts keep it.
    Dav,
    /// Microsoft Graph; such accounts keep it, with nothing to type in.
    Graph,
}

impl Protocol {
    fn of(server: &Server) -> Self {
        match server {
            Server::Jmap { .. } => Self::Jmap,
            Server::Imap(_) => Self::Imap,
            Server::Dav(_) => Self::Dav,
            Server::Graph { .. } => Self::Graph,
        }
    }
}

/// One server with host, port and security.
struct ServerInputs {
    host: Entity<InputState>,
    port: Entity<InputState>,
    security: Security,
}

impl ServerInputs {
    fn new(
        endpoint: Option<&Endpoint>,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<ConnectionView>,
    ) -> Self {
        let (host, port) = endpoint.map(|e| (e.host.clone(), e.port.to_string())).unwrap_or_default();
        let placeholder = SharedString::from(placeholder.to_owned());
        Self {
            host: cx.new(|cx| InputState::new(window, cx).default_value(host).placeholder(placeholder)),
            port: cx.new(|cx| InputState::new(window, cx).default_value(port)),
            security: endpoint.map_or(Security::Tls, |e| e.security),
        }
    }

    /// The endpoint, `None` for an empty host, or an error for a bad one.
    fn endpoint(&self, tls: u16, starttls: u16, cx: &App) -> Result<Option<Endpoint>, ()> {
        let host = self.host.read(cx).value().to_string();
        if host.trim().is_empty() {
            return Ok(None);
        }
        endpoint_from_fields(&host, &self.port.read(cx).value(), self.security, tls, starttls).map(Some).ok_or(())
    }
}

pub struct ConnectionView {
    account: Account,
    /// The protocol chosen on the page; differs from the account's while
    /// a switch is being prepared.
    protocol: Protocol,
    /// Looking up the address's servers for the other protocol.
    searching: bool,
    session_url: Entity<InputState>,
    imap: ServerInputs,
    smtp: ServerInputs,
    username: Entity<InputState>,
    password: Entity<InputState>,
    smtp_own_sign_in: bool,
    smtp_username: Entity<InputState>,
    smtp_password: Entity<InputState>,
    sieve: ServerInputs,
    caldav: Entity<InputState>,
    carddav: Entity<InputState>,
    /// The servers of an account with only calendars and contacts.
    dav_calendars: Entity<InputState>,
    dav_contacts: Entity<InputState>,
    status: Status,
    /// What the fields said when they were filled or saved last.
    saved: Option<ConnectionChange>,
}

impl EventEmitter<AccountChanged> for ConnectionView {}
impl EventEmitter<NotSaved> for ConnectionView {}

impl ConnectionView {
    pub fn new(account: Account, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (imap, smtp) = match account.imap_servers() {
            Some(ImapServers { imap, smtp }) => (Some(imap.clone()), Some(smtp.clone())),
            None => (None, None),
        };
        let username = match &account.auth {
            AuthMethod::Password { username } => username.clone(),
            AuthMethod::OAuth { .. } => String::new(),
        };
        let input = |value: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let url = |url: &Option<Url>| url.as_ref().map(Url::to_string).unwrap_or_default();
        let unchanged = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let input = InputState::new(window, cx).masked(true);
                i18n::placeholder(input, "connection-password-unchanged", window, cx)
            })
        };
        let imap_host = imap.as_ref().map(|e| e.host.clone()).unwrap_or_default();
        let dav = account.dav_servers().cloned().unwrap_or_default();
        let mut this = Self {
            protocol: Protocol::of(&account.server),
            searching: false,
            dav_calendars: input(url(&dav.calendars), window, cx),
            dav_contacts: input(url(&dav.contacts), window, cx),
            session_url: input(account.session_url().map(Url::to_string).unwrap_or_default(), window, cx),
            imap: ServerInputs::new(imap.as_ref(), "imap.example.org", window, cx),
            smtp: ServerInputs::new(smtp.as_ref(), "smtp.example.org", window, cx),
            username: input(username, window, cx),
            password: unchanged(window, cx),
            smtp_own_sign_in: account.extra.smtp_username.is_some(),
            smtp_username: input(account.extra.smtp_username.clone().unwrap_or_default(), window, cx),
            smtp_password: unchanged(window, cx),
            sieve: ServerInputs::new(account.extra.sieve.as_ref(), &imap_host, window, cx),
            caldav: input(url(&account.extra.caldav), window, cx),
            carddav: input(url(&account.extra.carddav), window, cx),
            status: Status::Idle,
            saved: None,
            account,
        };
        this.saved = this.change(cx);
        this
    }

    /// The account was changed somewhere else in the settings.
    pub fn set_account(&mut self, account: Account, cx: &mut Context<Self>) {
        self.account = account;
        cx.notify();
    }

    /// Whether the fields hold something that is not saved.
    pub fn is_unsaved(&self, cx: &App) -> bool {
        self.saved != self.change(cx)
    }

    /// Typed passwords do not wait here while the user is elsewhere.
    pub fn forget_passwords(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.password, &self.smtp_password] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn protocol(&self) -> Protocol {
        self.protocol
    }

    /// Whether the account may move to the other mail protocol here.
    fn can_switch(&self) -> bool {
        self.account.has_mail() && !self.account.is_shared() && self.account.graph_api().is_none()
    }

    /// Prepares a move to the other mail protocol. Empty server fields are
    /// filled with what the address's search finds.
    pub fn choose_protocol(&mut self, protocol: Protocol, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_switch() || matches!(protocol, Protocol::Dav | Protocol::Graph) || protocol == self.protocol {
            return;
        }
        self.protocol = protocol;
        self.status = Status::Idle;
        let empty = match protocol {
            Protocol::Jmap => self.session_url.read(cx).value().trim().is_empty(),
            _ => self.imap.host.read(cx).value().trim().is_empty(),
        };
        if empty && !self.searching {
            self.search(window, cx);
        }
        cx.notify();
    }

    /// Looks up the servers of the account's address.
    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.searching = true;
        let state = cx.global::<AppState>().clone();
        let http = state.core.http().clone();
        let email = self.account.email.clone();
        let task = state.run(async move {
            let ignore = |_, _| {};
            match SystemResolver::new() {
                Ok(resolver) => Discoverer::new(http, resolver).survey(&email, ignore).await,
                Err(_) => Discoverer::new(http, NoSrv).survey(&email, ignore).await,
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let report = task.await;
            this.update_in(cx, |this, window, cx| {
                this.searching = false;
                this.fill_from(&report, window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Fills the empty server fields with what the search found.
    fn fill_from(&mut self, report: &ServiceReport, window: &mut Window, cx: &mut Context<Self>) {
        let fill = |input: &Entity<InputState>, value: String, window: &mut Window, cx: &mut Context<Self>| {
            if input.read(cx).value().trim().is_empty() && !value.is_empty() {
                input.update(cx, |state, cx| state.set_value(SharedString::from(value), window, cx));
            }
        };
        if let Some(jmap) = &report.jmap {
            fill(&self.session_url, jmap.session_url.to_string(), window, cx);
        }
        if let Some(settings) = &report.imap
            && self.imap.host.read(cx).value().trim().is_empty()
        {
            let ImapServers { imap, smtp } = &settings.server;
            for (inputs, endpoint) in [(&mut self.imap, imap), (&mut self.smtp, smtp)] {
                inputs.security = endpoint.security;
                fill(&inputs.host, endpoint.host.clone(), window, cx);
                fill(&inputs.port, endpoint.port.to_string(), window, cx);
            }
        }
        let url = |url: &Option<Url>| url.as_ref().map(Url::to_string).unwrap_or_default();
        fill(&self.caldav, url(&report.caldav), window, cx);
        fill(&self.carddav, url(&report.carddav), window, cx);
    }

    fn optional_url(input: &Entity<InputState>, cx: &App) -> Result<Option<Url>, ()> {
        let text = input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return Ok(None);
        }
        parse_server_input(&text).map(Some).map_err(|_| ())
    }

    fn optional_text(input: &Entity<InputState>, cx: &App) -> Option<String> {
        let text = input.read(cx).value().trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    /// The change as typed, or `None` if a field is invalid.
    fn change(&self, cx: &App) -> Option<ConnectionChange> {
        let server = match self.protocol {
            Protocol::Jmap => {
                Server::Jmap { session_url: parse_server_input(&self.session_url.read(cx).value()).ok()? }
            }
            Protocol::Imap => {
                let imap = self.imap.endpoint(993, 143, cx).ok()??;
                let smtp = self.smtp.endpoint(465, 587, cx).ok()??;
                Server::Imap(ImapServers { imap, smtp })
            }
            Protocol::Dav => {
                let servers = DavServers {
                    calendars: Self::optional_url(&self.dav_calendars, cx).ok()?,
                    contacts: Self::optional_url(&self.dav_contacts, cx).ok()?,
                };
                if servers.calendars.is_none() && servers.contacts.is_none() {
                    return None;
                }
                Server::Dav(servers)
            }
            Protocol::Graph => self.account.server.clone(),
        };
        let extra = ExtraServers {
            smtp_username: if self.smtp_own_sign_in { Self::optional_text(&self.smtp_username, cx) } else { None },
            // ManageSieve always upgrades with STARTTLS.
            sieve: self.sieve.endpoint(4190, 4190, cx).ok()?.map(|e| Endpoint { security: Security::StartTls, ..e }),
            caldav: Self::optional_url(&self.caldav, cx).ok()?,
            carddav: Self::optional_url(&self.carddav, cx).ok()?,
        };
        Some(ConnectionChange {
            server: Some(server),
            username: self.username.read(cx).value().to_string(),
            password: Self::optional_text(&self.password, cx),
            smtp_password: if self.smtp_own_sign_in { Self::optional_text(&self.smtp_password, cx) } else { None },
            extra,
        })
    }

    /// Saves the settings; with `check`, only once the server accepts them.
    pub fn save(&mut self, check: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.change(cx) else {
            self.status = Status::Invalid;
            cx.notify();
            return;
        };
        self.status = Status::Checking;
        cx.notify();
        let account = self.account.clone();
        let sent = change.clone();
        cx.core_task_in(
            window,
            move |core| async move { core.update_connection(&account, change, check).await },
            move |this, result, window, cx| {
                match result {
                    Ok(account) => {
                        let switched = Protocol::of(&account.server) != Protocol::of(&this.account.server);
                        this.account = account.clone();
                        this.status = Status::Idle;
                        // Typed passwords are stored; the fields go back to
                        // "unchanged".
                        let passwords = [(&this.password, &sent.password), (&this.smtp_password, &sent.smtp_password)];
                        for (input, sent) in passwords {
                            if Self::optional_text(input, cx) == *sent {
                                input.update(cx, |input, cx| input.set_value("", window, cx));
                            }
                        }
                        this.saved = Some(ConnectionChange { password: None, smtp_password: None, ..sent });
                        cx.emit(AccountChanged(account));
                        let change = SettingChange::for_good();
                        announce(if switched { change.saying("connection-switched", cx) } else { change }, cx);
                    }
                    Err(error) => {
                        let error = toast::error_text(&error, cx);
                        cx.emit(NotSaved(error.clone()));
                        this.status = Status::Failed(error);
                    }
                }
                cx.notify();
            },
        );
    }

    /// Saves how often to check, which needs no answer from the server.
    fn set_sync(&mut self, control: &str, sync: SyncSettings, cx: &mut Context<Self>) {
        let (id, before) = (self.account.id, self.account.sync);
        if sync == before {
            return;
        }
        let core = cx.global::<AppState>().core.clone();
        match core.set_sync(id, sync, before) {
            Ok(account) => {
                self.account = account.clone();
                cx.emit(AccountChanged(account));
                let control = SharedString::from(format!("{control}-{id}"));
                announce(SettingChange::new(control, Undo::Sync { account: id, before, after: sync }), cx);
            }
            Err(error) => {
                withdraw(cx);
                toast::failed("error-generic", &error, cx);
                // Show what another Kastell saved meanwhile.
                let accounts = toast::stored(core.accounts(), cx).unwrap_or_default();
                if let Some(account) = accounts.into_iter().find(|account| account.id == id) {
                    self.account = account.clone();
                    cx.emit(AccountChanged(account));
                }
            }
        }
        cx.notify();
    }

    fn security_switch(&self, id: &'static str, current: Security, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let button = |security: Security, label: &'static str| {
            Button::new(SharedString::from(format!("{id}-security-{}", label.to_ascii_lowercase())))
                .ghost()
                .small()
                .label(label)
                .selected(current == security)
                .aria_selected(current == security)
                .on_click(cx.listener(move |this, _, _, cx| {
                    match id {
                        "connection-imap" => this.imap.security = security,
                        "connection-smtp" => this.smtp.security = security,
                        _ => {}
                    }
                    cx.notify();
                }))
                .access_key(label)
                .minor()
        };
        div()
            .flex()
            .p_0p5()
            .rounded(theme.radius)
            .bg(theme.secondary)
            .child(button(Security::Tls, "TLS"))
            .child(button(Security::StartTls, "STARTTLS"))
    }

    fn label(text: SharedString, cx: &App) -> impl IntoElement {
        div().text_sm().text_color(cx.theme().muted_foreground).child(text)
    }

    fn field(id: &'static str, label: SharedString, input: &Entity<InputState>, cx: &App) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(Self::label(label.clone(), cx))
            .child(Input::new(input).id(id).aria_label(label.clone()).access_field(label))
    }

    fn server_row(
        &self,
        id: &'static str,
        label: SharedString,
        server: &ServerInputs,
        switch: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let port_label = t(cx, "add-account-port-label");
        let port_id: &'static str = match id {
            "connection-imap" => "connection-imap-port",
            "connection-smtp" => "connection-smtp-port",
            _ => "connection-sieve-port",
        };
        let security = if switch { Some(self.security_switch(id, server.security, cx)) } else { None };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(Self::label(label.clone(), cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&server.host).id(id).aria_label(label.clone()).access_field(label)),
                    )
                    .child(div().w(sized(80.)).child(
                        Input::new(&server.port).id(port_id).aria_label(port_label.clone()).access_field(port_label),
                    ))
                    .children(security),
            )
            .into_any_element()
    }

    /// The choice between the two mail protocols.
    fn protocol_switch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let button = |protocol: Protocol, id: &'static str, label: &'static str| {
            Button::new(id)
                .ghost()
                .small()
                .label(label)
                .selected(self.protocol == protocol)
                .aria_selected(self.protocol == protocol)
                .on_click(cx.listener(move |this, _, window, cx| this.choose_protocol(protocol, window, cx)))
                .access_key(label)
                .minor()
        };
        div().flex().flex_col().gap_1().child(Self::label(t(cx, "connection-protocol-label"), cx)).child(
            div()
                .id("connection-protocol")
                .role(Role::RadioGroup)
                .test_support()
                .aria_label(t(cx, "connection-protocol-label"))
                .flex()
                .p_0p5()
                .rounded(theme.radius)
                .bg(theme.secondary)
                .child(button(Protocol::Jmap, "connection-protocol-jmap", "JMAP"))
                .child(button(Protocol::Imap, "connection-protocol-imap", "IMAP + SMTP")),
        )
    }

    fn render_servers(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut content = div().flex().flex_col().gap_4();
        if self.can_switch() {
            content = content.child(self.protocol_switch(cx));
        } else {
            let name = self.account.server.protocol_name();
            content = content.child(Self::label(t_args(cx, "connection-protocol", &[("name", name)]), cx));
        }
        if self.protocol != Protocol::of(&self.account.server) {
            let key = if self.searching { "connection-switch-searching" } else { "connection-switch-hint" };
            content = content.child(
                div()
                    .id("connection-switch-hint")
                    .role(Role::Note)
                    .test_support()
                    .aria_label(t(cx, key))
                    .text_sm()
                    .text_color(theme.warning)
                    .child(t(cx, key)),
            );
        }
        match self.protocol {
            Protocol::Jmap => {
                content = content.child(Self::field(
                    "connection-session-url",
                    t(cx, "connection-session-url"),
                    &self.session_url,
                    cx,
                ));
            }
            Protocol::Imap => {
                content = content
                    .child(self.server_row("connection-imap", t(cx, "add-account-imap-label"), &self.imap, true, cx))
                    .child(self.server_row("connection-smtp", t(cx, "add-account-smtp-label"), &self.smtp, true, cx));
            }
            Protocol::Dav => {
                content = content
                    .child(Self::field("connection-dav-calendars", t(cx, "connection-caldav"), &self.dav_calendars, cx))
                    .child(Self::field("connection-dav-contacts", t(cx, "connection-carddav"), &self.dav_contacts, cx));
            }
            Protocol::Graph => {}
        }
        settings_card(
            "connection-servers",
            t(cx, "connection-servers"),
            Some(t(cx, "connection-servers-hint")),
            content,
            cx,
        )
        .into_any_element()
    }

    fn render_sign_in(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // An account that signs in with OAuth may sign in with a password
        // after moving to the other protocol.
        let switching = self.protocol != Protocol::of(&self.account.server);
        if !matches!(self.account.auth, AuthMethod::Password { .. }) && !switching {
            return None;
        }
        let mut content = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(Self::field("connection-username", t(cx, "add-account-username-label"), &self.username, cx))
            .child(Self::field("connection-password", t(cx, "add-account-password-label"), &self.password, cx));
        if self.protocol == Protocol::Imap {
            content = content.child(
                Checkbox::new("connection-smtp-own")
                    .label(t(cx, "connection-smtp-own"))
                    .checked(self.smtp_own_sign_in)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.smtp_own_sign_in = !this.smtp_own_sign_in;
                        cx.notify();
                    }))
                    .access_key(t(cx, "connection-smtp-own"))
                    .minor(),
            );
            if self.smtp_own_sign_in {
                content = content
                    .child(Self::field(
                        "connection-smtp-username",
                        t(cx, "connection-smtp-username"),
                        &self.smtp_username,
                        cx,
                    ))
                    .child(Self::field(
                        "connection-smtp-password",
                        t(cx, "connection-smtp-password"),
                        &self.smtp_password,
                        cx,
                    ));
            }
        }
        Some(settings_card("connection-sign-in", t(cx, "connection-sign-in"), None, content, cx).into_any_element())
    }

    fn render_extra(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.protocol != Protocol::Imap {
            return None;
        }
        let content = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.server_row("connection-sieve", t(cx, "connection-sieve"), &self.sieve, false, cx))
            .child(Self::field("connection-caldav", t(cx, "connection-caldav"), &self.caldav, cx))
            .child(Self::field("connection-carddav", t(cx, "connection-carddav"), &self.carddav, cx));
        Some(
            settings_card(
                "connection-extra",
                t(cx, "connection-extra"),
                Some(t(cx, "connection-extra-hint")),
                content,
                cx,
            )
            .into_any_element(),
        )
    }

    fn render_sync(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let sync = self.account.sync;
        let polls = POLL_CHOICES.map(|minutes| {
            let label = if minutes == 0 {
                t(cx, "sync-manual")
            } else {
                t_args(cx, "sync-minutes", &[("count", &minutes.to_string())])
            };
            Button::new(SharedString::from(format!("connection-poll-{minutes}")))
                .ghost()
                .small()
                .label(label.clone())
                .selected(sync.poll_minutes == minutes)
                .aria_selected(sync.poll_minutes == minutes)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let sync = SyncSettings { poll_minutes: minutes, ..this.account.sync };
                    this.set_sync("poll", sync, cx);
                }))
                .access_key(label)
                .minor()
        });
        // As the account is now, not as it will be after "Save".
        let push = match Protocol::of(&self.account.server) {
            Protocol::Jmap => Some("connection-push-jmap"),
            Protocol::Imap => Some("connection-push-imap"),
            Protocol::Graph => Some("connection-push-graph"),
            // CalDAV and CardDAV have no push.
            Protocol::Dav => None,
        }
        .map(|key| {
            Checkbox::new("connection-push")
                .label(t(cx, key))
                .checked(sync.push)
                .on_click(cx.listener(|this, _, _, cx| {
                    let sync = this.account.sync;
                    this.set_sync("push", SyncSettings { push: !sync.push, ..sync }, cx);
                }))
                .access_key(t(cx, key))
                .minor()
        });
        let content = div().flex().flex_col().gap_4().children(push).child(
            div().flex().flex_col().gap_1().child(Self::label(t(cx, "sync-interval-label"), cx)).child(
                div()
                    .id("connection-poll")
                    .role(Role::RadioGroup)
                    .test_support()
                    .aria_label(t(cx, "sync-interval-label"))
                    .flex()
                    .flex_wrap()
                    .p_0p5()
                    .rounded(theme.radius)
                    .bg(theme.secondary)
                    .children(polls),
            ),
        );
        settings_card("connection-sync", t(cx, "connection-sync"), Some(t(cx, "sync-interval-hint")), content, cx)
            .into_any_element()
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let checking = self.status == Status::Checking;
        let unsaved = self.is_unsaved(cx);
        let message = match &self.status {
            Status::Idle => None,
            Status::Checking => Some((t(cx, "connection-checking"), false)),
            Status::Failed(error) => Some((t_args(cx, "connection-failed", &[("details", error)]), true)),
            Status::Invalid => Some((t(cx, "error-invalid-server"), true)),
        };
        let message = message.map(|(text, problem)| {
            div()
                .id("connection-status")
                .role(if problem { Role::Alert } else { Role::Status })
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(if problem { theme.danger } else { theme.muted_foreground })
                .child(text)
        });
        let anyway = matches!(self.status, Status::Failed(_)).then(|| {
            Button::new("connection-save-anyway")
                .outline()
                .label(t(cx, "connection-save-anyway"))
                .on_click(cx.listener(|this, _, window, cx| this.save(false, window, cx)))
                .access_key(t(cx, "connection-save-anyway"))
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(message)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("connection-save")
                            .primary()
                            .label(t(cx, "connection-save"))
                            .disabled(checking || self.searching || !unsaved)
                            .on_click(cx.listener(|this, _, window, cx| this.save(true, window, cx)))
                            .access_key(t(cx, "connection-save"))
                            .available(unsaved && !checking && !self.searching),
                    )
                    .children(anyway)
                    .children(unsaved_label("connection-unsaved", unsaved && !checking, cx)),
            )
            .into_any_element()
    }
}

impl Render for ConnectionView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let servers = self.render_servers(cx);
        let sign_in = self.render_sign_in(cx);
        let extra = self.render_extra(cx);
        let sync = self.render_sync(cx);
        let actions = self.render_actions(cx);
        // "Save" belongs to the cards above it; the last one saves at once.
        div().flex().flex_col().gap_6().child(servers).children(sign_in).children(extra).child(actions).child(sync)
    }
}
