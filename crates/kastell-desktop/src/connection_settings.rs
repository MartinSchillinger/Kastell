//! The connection page of an account's settings: the protocol and its
//! servers, the sign-in and how often Kastell checks for news. Everything
//! the search found when the account was added can be changed here by
//! hand, as in other mail programs. Changes are tried with the server
//! before they are saved, unless the user saves them anyway.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Selectable, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, Role, SharedString,
    Styled, TestSupportExt, Window, div, prelude::*, px,
};
use kastell_core::account::{
    Account, AuthMethod, Endpoint, ExtraServers, ImapServers, POLL_CHOICES, Security, Server, SyncSettings,
};
use kastell_core::discovery::parse_server_input;
use kastell_core::mail_settings::endpoint_from_fields;
use kastell_core::service::ConnectionChange;
use url::Url;

use crate::account_settings::settings_card;
use crate::i18n::{t, t_args};
use crate::security_settings::AccountChanged;
use crate::state::AppState;
use crate::toast;

/// Where saving stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Idle,
    Checking,
    Saved,
    /// The check failed; the settings can still be saved without it.
    Failed(SharedString),
    /// What was typed is not a valid server.
    Invalid,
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
    push: bool,
    poll_minutes: u16,
    status: Status,
}

impl EventEmitter<AccountChanged> for ConnectionView {}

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
        let imap_host = imap.as_ref().map(|e| e.host.clone()).unwrap_or_default();
        Self {
            session_url: input(account.session_url().map(Url::to_string).unwrap_or_default(), window, cx),
            imap: ServerInputs::new(imap.as_ref(), "imap.example.org", window, cx),
            smtp: ServerInputs::new(smtp.as_ref(), "smtp.example.org", window, cx),
            username: input(username, window, cx),
            password: cx
                .new(|cx| InputState::new(window, cx).masked(true).placeholder(t(cx, "connection-password-unchanged"))),
            smtp_own_sign_in: account.extra.smtp_username.is_some(),
            smtp_username: input(account.extra.smtp_username.clone().unwrap_or_default(), window, cx),
            smtp_password: cx
                .new(|cx| InputState::new(window, cx).masked(true).placeholder(t(cx, "connection-password-unchanged"))),
            sieve: ServerInputs::new(account.extra.sieve.as_ref(), &imap_host, window, cx),
            caldav: input(url(&account.extra.caldav), window, cx),
            carddav: input(url(&account.extra.carddav), window, cx),
            push: account.sync.push,
            poll_minutes: account.sync.poll_minutes,
            status: Status::Idle,
            account,
        }
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn account(&self) -> &Account {
        &self.account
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
        let server = match &self.account.server {
            Server::Jmap { .. } => {
                Server::Jmap { session_url: parse_server_input(&self.session_url.read(cx).value()).ok()? }
            }
            Server::Imap(_) => {
                let imap = self.imap.endpoint(993, 143, cx).ok()??;
                let smtp = self.smtp.endpoint(465, 587, cx).ok()??;
                Server::Imap(ImapServers { imap, smtp })
            }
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
            sync: SyncSettings { push: self.push, poll_minutes: self.poll_minutes },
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
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.update_connection(&account, change, check).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(account) => {
                        this.account = account.clone();
                        this.status = Status::Saved;
                        // Typed passwords are stored; the fields go back to "unchanged".
                        this.password.update(cx, |state, cx| state.set_value("", window, cx));
                        this.smtp_password.update(cx, |state, cx| state.set_value("", window, cx));
                        cx.emit(AccountChanged(account));
                    }
                    Err(error) => this.status = Status::Failed(toast::error_text(&error, cx)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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
            .child(Input::new(input).id(id).aria_label(label))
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
                    .child(div().flex_1().min_w_0().child(Input::new(&server.host).id(id).aria_label(label)))
                    .child(div().w(px(80.)).child(Input::new(&server.port).id(port_id).aria_label(port_label)))
                    .children(security),
            )
            .into_any_element()
    }

    fn render_servers(&self, cx: &mut Context<Self>) -> AnyElement {
        let protocol = if self.account.is_jmap() { "JMAP" } else { "IMAP + SMTP" };
        let mut content = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(Self::label(t_args(cx, "connection-protocol", &[("name", protocol)]), cx));
        if self.account.is_jmap() {
            content = content.child(Self::field(
                "connection-session-url",
                t(cx, "connection-session-url"),
                &self.session_url,
                cx,
            ));
        } else {
            content = content
                .child(self.server_row("connection-imap", t(cx, "add-account-imap-label"), &self.imap, true, cx))
                .child(self.server_row("connection-smtp", t(cx, "add-account-smtp-label"), &self.smtp, true, cx));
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
        if !matches!(self.account.auth, AuthMethod::Password { .. }) {
            return None;
        }
        let mut content = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(Self::field("connection-username", t(cx, "add-account-username-label"), &self.username, cx))
            .child(Self::field("connection-password", t(cx, "add-account-password-label"), &self.password, cx));
        if !self.account.is_jmap() {
            content = content.child(
                Checkbox::new("connection-smtp-own")
                    .label(t(cx, "connection-smtp-own"))
                    .checked(self.smtp_own_sign_in)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.smtp_own_sign_in = !this.smtp_own_sign_in;
                        cx.notify();
                    })),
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
        if self.account.is_jmap() {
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
        let polls = POLL_CHOICES.map(|minutes| {
            let label = if minutes == 0 {
                t(cx, "sync-manual")
            } else {
                t_args(cx, "sync-minutes", &[("count", &minutes.to_string())])
            };
            Button::new(SharedString::from(format!("connection-poll-{minutes}")))
                .ghost()
                .small()
                .label(label)
                .selected(self.poll_minutes == minutes)
                .aria_selected(self.poll_minutes == minutes)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.poll_minutes = minutes;
                    cx.notify();
                }))
        });
        let push_key = if self.account.is_jmap() { "connection-push-jmap" } else { "connection-push-imap" };
        let content = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(Checkbox::new("connection-push").label(t(cx, push_key)).checked(self.push).on_click(cx.listener(
                |this, _, _, cx| {
                    this.push = !this.push;
                    cx.notify();
                },
            )))
            .child(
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
        let message = match &self.status {
            Status::Idle => None,
            Status::Checking => Some((t(cx, "connection-checking"), false)),
            Status::Saved => Some((t(cx, "connection-saved"), false)),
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
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(message)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("connection-save")
                            .primary()
                            .label(t(cx, "connection-save"))
                            .disabled(checking)
                            .on_click(cx.listener(|this, _, window, cx| this.save(true, window, cx))),
                    )
                    .children(anyway),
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
        div().flex().flex_col().gap_6().child(servers).children(sign_in).children(extra).child(sync).child(actions)
    }
}
