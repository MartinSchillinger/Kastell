//! The "Add account" dialog.

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement, Render, Role,
    SharedString, Styled, TestSupportExt, Window, div, prelude::*, px,
};
use kastell_core::account::Account;
use kastell_core::discovery::{Discoverer, Found, NoSrv, SystemResolver};
use kastell_core::mail_settings::ProviderHint;

use crate::flow::{AddAccountFlow, FlowError, Step};
use crate::i18n::{t, t_args};
use crate::state::AppState;

/// Events for the window that shows the dialog.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant, reason = "one event per dialog, never stored in bulk")]
pub enum AddAccountEvent {
    Added(Account),
    Cancelled,
}

pub struct AddAccountView {
    flow: AddAccountFlow,
    email: Entity<InputState>,
    server: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    imap: Entity<InputState>,
    smtp: Entity<InputState>,
}

impl EventEmitter<AddAccountEvent> for AddAccountView {}

impl AddAccountView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let email_placeholder = t(cx, "add-account-email-placeholder");
        let server_placeholder = t(cx, "add-account-server-placeholder");
        Self {
            flow: AddAccountFlow::default(),
            email: cx.new(|cx| InputState::new(window, cx).placeholder(email_placeholder)),
            server: cx.new(|cx| InputState::new(window, cx).placeholder(server_placeholder)),
            username: cx.new(|cx| InputState::new(window, cx)),
            password: cx.new(|cx| InputState::new(window, cx).masked(true)),
            imap: cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "add-account-imap-placeholder"))),
            smtp: cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "add-account-smtp-placeholder"))),
        }
    }

    pub fn flow(&self) -> &AddAccountFlow {
        &self.flow
    }

    fn submit_email(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.email.read(cx).value().to_string();
        let Some(email) = self.flow.submit_email(&input) else {
            cx.notify();
            return;
        };
        // Pre-fill the username; most servers use the full address.
        let address = SharedString::from(email.to_string());
        self.username.update(cx, |state, cx| state.set_value(address, window, cx));
        let state = cx.global::<AppState>().clone();
        let http = state.core.http().clone();
        let discovery = state.run(async move {
            match SystemResolver::new() {
                Ok(resolver) => Discoverer::new(http, resolver).find(&email).await,
                Err(_) => Discoverer::new(http, NoSrv).find(&email).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = discovery.await;
            this.update_in(cx, |this, window, cx| {
                // Some providers sign in with the local part only.
                if let Ok(Found::Imap(settings)) = &result {
                    let username = SharedString::from(settings.username.clone());
                    this.username.update(cx, |state, cx| state.set_value(username, window, cx));
                }
                this.flow.discovery_finished(result);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn submit_server(&mut self, cx: &mut Context<Self>) {
        let input = self.server.read(cx).value().to_string();
        let Some(url) = self.flow.submit_server(&input) else {
            cx.notify();
            return;
        };
        let state = cx.global::<AppState>().clone();
        let http = state.core.http().clone();
        let probe = state.run(async move { Discoverer::new(http, NoSrv).probe(&url).await.map(Found::Jmap) });
        cx.spawn(async move |this, cx| {
            let result = probe.await;
            this.update(cx, |this, cx| {
                this.flow.discovery_finished(result);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn sign_in_with_password(&mut self, cx: &mut Context<Self>) {
        let username = self.username.read(cx).value().to_string();
        let password = self.password.read(cx).value().to_string();
        let Some((email, server)) = self.flow.start_password_sign_in() else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run(async move {
            match server {
                Found::Jmap(discovery) => {
                    core.add_password_account(email, discovery.session_url, username, password).await
                }
                Found::Imap(settings) => core.add_imap_account(email, settings.server, username, password).await,
            }
        });
        self.await_sign_in(task, cx);
    }

    fn sign_in_with_oauth(&mut self, cx: &mut Context<Self>) {
        let Some((email, discovery, metadata)) = self.flow.start_oauth() else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run(async move {
            core.add_oauth_account(email, &discovery, &metadata, |url| {
                if let Err(error) = open::that_detached(url.as_str()) {
                    tracing::warn!(%error, "could not open the browser");
                }
            })
            .await
        });
        self.await_sign_in(task, cx);
    }

    fn await_sign_in(
        &mut self,
        task: impl std::future::Future<Output = kastell_core::Result<Account>> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.flow.sign_in_finished(result);
                if let Step::Done { account } = this.flow.step() {
                    cx.emit(AddAccountEvent::Added(account.clone()));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn error_message(error: &FlowError, cx: &App) -> SharedString {
        match error {
            FlowError::ServerNotFound { domain } => t_args(cx, error.translation_key(), &[("domain", domain)]),
            FlowError::Other(details) => t_args(cx, error.translation_key(), &[("details", details)]),
            _ => t(cx, error.translation_key()),
        }
    }

    fn error_banner(error: Option<&FlowError>, cx: &App) -> Option<AnyElement> {
        let message = Self::error_message(error?, cx);
        Some(
            div()
                .id("error")
                .role(Role::Alert)
                .test_support()
                .aria_label(message.clone())
                .text_color(cx.theme().danger)
                .text_sm()
                .child(message)
                .into_any_element(),
        )
    }

    fn submit_imap(&mut self, cx: &mut Context<Self>) {
        let imap = self.imap.read(cx).value().to_string();
        let smtp = self.smtp.read(cx).value().to_string();
        self.flow.submit_imap(&imap, &smtp);
        cx.notify();
    }

    /// What the provider needs beyond the password, if anything.
    fn hint(server: &Found, cx: &App) -> Option<SharedString> {
        let Found::Imap(settings) = server else { return None };
        let key = match settings.hint? {
            ProviderHint::AppPassword => "add-account-hint-app-password",
            ProviderHint::EnableImap => "add-account-hint-enable-imap",
            ProviderHint::OAuthOnly => "add-account-hint-oauth-only",
        };
        Some(t(cx, key))
    }

    fn field(label: SharedString, input: &Entity<InputState>, id: &'static str) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().child(label.clone()))
            .child(Input::new(input).id(id).aria_label(label))
    }

    fn status(text: SharedString, cx: &App) -> impl IntoElement {
        div()
            .id("status")
            .role(Role::Status)
            .test_support()
            .aria_label(text.clone())
            .text_color(cx.theme().muted_foreground)
            .child(text)
    }

    fn render_step(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let body = div().flex().flex_col().gap_3();
        match self.flow.step().clone() {
            Step::Email { error } => body
                .child(Self::field(t(cx, "add-account-email-label"), &self.email, "email"))
                .children(Self::error_banner(error.as_ref(), cx))
                .child(
                    Button::new("continue")
                        .primary()
                        .label(t(cx, "add-account-continue"))
                        .on_click(cx.listener(|this, _, window, cx| this.submit_email(window, cx))),
                )
                .into_any_element(),
            Step::Discovering { email } => body
                .child(Self::status(t_args(cx, "add-account-searching", &[("domain", email.domain())]), cx))
                .into_any_element(),
            Step::Manual { error, .. } => body
                .child(div().text_sm().child(t(cx, "add-account-manual-hint")))
                .child(Self::field(t(cx, "add-account-server-label"), &self.server, "server"))
                .children(Self::error_banner(error.as_ref(), cx))
                .child(
                    Button::new("check-server")
                        .primary()
                        .label(t(cx, "add-account-check-server"))
                        .on_click(cx.listener(|this, _, _, cx| this.submit_server(cx))),
                )
                .when(crate::flow::imap_enabled(), |el| {
                    el.child(Button::new("enter-imap").ghost().label(t(cx, "add-account-imap-button")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.flow.enter_imap();
                            cx.notify();
                        }),
                    ))
                })
                .into_any_element(),
            Step::ManualImap { error, .. } => body
                .child(div().text_sm().child(t(cx, "add-account-imap-hint")))
                .child(Self::field(t(cx, "add-account-imap-label"), &self.imap, "imap"))
                .child(Self::field(t(cx, "add-account-smtp-label"), &self.smtp, "smtp"))
                .children(Self::error_banner(error.as_ref(), cx))
                .child(
                    Button::new("use-imap")
                        .primary()
                        .label(t(cx, "add-account-continue"))
                        .on_click(cx.listener(|this, _, _, cx| this.submit_imap(cx))),
                )
                .into_any_element(),
            Step::ChooseSignIn { discovery, .. } => body
                .child(Self::status(
                    t_args(cx, "add-account-found", &[("host", discovery.session_url.host_str().unwrap_or_default())]),
                    cx,
                ))
                .child(div().text_sm().child(t(cx, "add-account-oauth-hint")))
                .child(
                    Button::new("oauth")
                        .primary()
                        .label(t(cx, "add-account-oauth-button"))
                        .on_click(cx.listener(|this, _, _, cx| this.sign_in_with_oauth(cx))),
                )
                .child(Button::new("use-password").ghost().label(t(cx, "add-account-use-password")).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.flow.use_password();
                        cx.notify();
                    }),
                ))
                .into_any_element(),
            Step::Password { error, server, .. } => body
                .children(match &server {
                    Found::Imap(settings) => {
                        Some(Self::status(t_args(cx, "add-account-found", &[("host", settings.host())]), cx))
                    }
                    Found::Jmap(_) => None,
                })
                .children(Self::hint(&server, cx).map(|hint| div().id("hint").text_sm().child(hint)))
                .child(Self::field(t(cx, "add-account-username-label"), &self.username, "username"))
                .child(Self::field(t(cx, "add-account-password-label"), &self.password, "password"))
                .children(Self::error_banner(error.as_ref(), cx))
                .child(
                    Button::new("sign-in")
                        .primary()
                        .label(t(cx, "add-account-sign-in"))
                        .on_click(cx.listener(|this, _, _, cx| this.sign_in_with_password(cx))),
                )
                .into_any_element(),
            Step::WaitingForBrowser { .. } => {
                body.child(Self::status(t(cx, "add-account-oauth-waiting"), cx)).into_any_element()
            }
            Step::SigningIn { .. } => body.child(Self::status(t(cx, "add-account-signing-in"), cx)).into_any_element(),
            Step::Done { .. } => body.into_any_element(),
        }
    }
}

impl Render for AddAccountView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let can_go_back = matches!(
            self.flow.step(),
            Step::Manual { .. } | Step::ManualImap { .. } | Step::ChooseSignIn { .. } | Step::Password { .. }
        );
        let step = self.render_step(cx);
        let theme = cx.theme();
        div()
            .id("add-account")
            .role(Role::Dialog)
            .test_support()
            .aria_label(t(cx, "add-account-title"))
            .w(px(420.))
            .p_6()
            .flex()
            .flex_col()
            .gap_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .shadow_lg()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(t(cx, "add-account-title")))
            .child(step)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        Button::new("back").ghost().label(t(cx, "add-account-back")).disabled(!can_go_back).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.flow.back();
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        Button::new("cancel")
                            .ghost()
                            .label(t(cx, "add-account-cancel"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(AddAccountEvent::Cancelled))),
                    ),
            )
    }
}
