//! The "Add account" dialog.
//!
//! [`AddAccountFlow`] decides which step comes next and holds no input
//! fields, so that it can be tested alone. This view shows its current step,
//! asks the core for what the step needs (looking for servers, signing in)
//! and tells the flow the result. A new account is saved as soon as the
//! sign-in worked; the summary afterwards only adjusts it.

use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::Disableable;
use gpui_kit::component::Selectable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement, Render, Role,
    SharedString, Styled, TestSupportExt, Window, div, prelude::*,
};
use kastell_core::account::{Account, POLL_CHOICES, Security};
use kastell_core::backend::Capabilities;
use kastell_core::discovery::{Discoverer, Found, NoSrv, Offer, Probe, ServiceReport, SystemResolver};
use kastell_core::google::GoogleOAuth;
use kastell_core::microsoft::MicrosoftOAuth;
use kastell_core::provider::Provider;

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys;
use crate::flow::{AccountKind, AddAccountFlow, FlowError, ServerFields, Step};
use crate::i18n::{t, t_args};
use crate::state::{AppState, CoreTask};
use crate::text_size::{SmallestText as _, sized};
use crate::toast;

/// Events for the window that shows the dialog.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant, reason = "one event per dialog, never stored in bulk")]
pub enum AddAccountEvent {
    Added(Account),
    Cancelled,
}

/// The sign-in to Google for calendars and contacts from the summary.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum GoogleState {
    #[default]
    Idle,
    Waiting,
    Connected,
    Failed(SharedString),
}

pub struct AddAccountView {
    flow: AddAccountFlow,
    email: Entity<InputState>,
    server: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    imap: Entity<InputState>,
    imap_port: Entity<InputState>,
    imap_security: Security,
    smtp: Entity<InputState>,
    smtp_port: Entity<InputState>,
    smtp_security: Security,
    account_name: Entity<InputState>,
    /// The servers of an account with only calendars and contacts.
    dav_calendars: Entity<InputState>,
    dav_contacts: Entity<InputState>,
    /// Whether the kinds under "Advanced" are shown.
    show_advanced: bool,
    poll_minutes: u16,
    /// What the new account can do, once the summary has asked.
    capabilities: Option<Capabilities>,
    google: GoogleState,
}

impl EventEmitter<AddAccountEvent> for AddAccountView {}

/// The ticks shown for an offer or a new account.
struct Ticks {
    mail: bool,
    push: bool,
    calendars: bool,
    contacts: bool,
    filters: bool,
    server_undo_send: bool,
}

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
            imap_port: cx.new(|cx| InputState::new(window, cx).placeholder("993")),
            imap_security: Security::Tls,
            smtp: cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "add-account-smtp-placeholder"))),
            smtp_port: cx.new(|cx| InputState::new(window, cx).placeholder("465")),
            smtp_security: Security::Tls,
            account_name: cx.new(|cx| InputState::new(window, cx)),
            dav_calendars: cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "add-account-dav-placeholder"))),
            dav_contacts: cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "add-account-dav-placeholder"))),
            show_advanced: false,
            poll_minutes: kastell_core::account::SyncSettings::default().poll_minutes,
            capabilities: None,
            google: GoogleState::Idle,
        }
    }

    pub fn flow(&self) -> &AddAccountFlow {
        &self.flow
    }

    /// Lets tests play answers of providers they cannot reach.
    #[doc(hidden)]
    pub fn flow_mut(&mut self) -> &mut AddAccountFlow {
        &mut self.flow
    }

    fn set_input(input: &Entity<InputState>, value: String, window: &mut Window, cx: &mut Context<Self>) {
        input.update(cx, |state, cx| state.set_value(SharedString::from(value), window, cx));
    }

    /// Takes the address and starts to look for its servers.
    fn submit_email(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.email.read(cx).value().to_string();
        let Some(email) = self.flow.submit_email(&input) else {
            cx.notify();
            return;
        };
        // Pre-fill the username; most servers use the full address.
        Self::set_input(&self.username, email.to_string(), window, cx);
        let state = cx.global::<AppState>().clone();
        let http = state.core.http().clone();
        let (progress, mut answers) = tokio::sync::mpsc::unbounded_channel::<(Probe, bool)>();
        let survey = state.run(async move {
            let report = |probe, found| {
                let _ = progress.send((probe, found));
            };
            match SystemResolver::new() {
                Ok(resolver) => Discoverer::new(http, resolver).survey(&email, report).await,
                Err(_) => Discoverer::new(http, NoSrv).survey(&email, report).await,
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some((probe, found)) = answers.recv().await {
                let updated = this.update(cx, |this, cx| {
                    this.flow.probe_answered(probe, found);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let report = survey.await;
            this.update_in(cx, |this, window, cx| this.survey_finished(report, window, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows what was found for the address, with the fields of the next step
    /// filled in.
    fn survey_finished(&mut self, report: ServiceReport, window: &mut Window, cx: &mut Context<Self>) {
        self.flow.survey_finished(report);
        self.prefill_username(window, cx);
        if matches!(self.flow.step(), Step::Dav { .. }) {
            let found = self.flow.found_dav();
            let text = |url: Option<url::Url>| url.map(|u| u.to_string()).unwrap_or_default();
            Self::set_input(&self.dav_calendars, text(found.calendars), window, cx);
            Self::set_input(&self.dav_contacts, text(found.contacts), window, cx);
        }
        cx.notify();
    }

    /// Signs in to the calendar and contact servers of an account without mail.
    fn sign_in_dav(&mut self, cx: &mut Context<Self>) {
        let calendars = self.dav_calendars.read(cx).value().to_string();
        let contacts = self.dav_contacts.read(cx).value().to_string();
        let Some((email, servers)) = self.flow.submit_dav(&calendars, &contacts) else {
            cx.notify();
            return;
        };
        let username = self.username.read(cx).value().to_string();
        let password = self.password.read(cx).value().to_string();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run_try(async move { core.add_dav_account(email, servers, username, password).await });
        self.await_sign_in(task, cx);
    }

    /// Some providers sign in with the local part only.
    fn prefill_username(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Step::Password { server: Found::Imap(settings), .. } = self.flow.step() {
            Self::set_input(&self.username, settings.username.clone(), window, cx);
        }
    }

    /// Looks for JMAP at a server the user typed.
    fn submit_server(&mut self, cx: &mut Context<Self>) {
        let input = self.server.read(cx).value().to_string();
        let Some(url) = self.flow.submit_server(&input) else {
            cx.notify();
            return;
        };
        let state = cx.global::<AppState>().clone();
        let http = state.core.http().clone();
        let probe = state.run_try(async move { Discoverer::new(http, NoSrv).probe(&url).await.map(Found::Jmap) });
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

    fn use_selected_offer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flow.use_selected_offer();
        self.prefill_username(window, cx);
        cx.notify();
    }

    /// Opens the form for the servers on the way, filled with them.
    fn edit_servers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.flow.current_server() {
            Some(Found::Imap(settings)) => {
                let fields = ServerFields::of(&settings.server);
                Self::set_input(&self.imap, fields.imap_host, window, cx);
                Self::set_input(&self.imap_port, fields.imap_port, window, cx);
                Self::set_input(&self.smtp, fields.smtp_host, window, cx);
                Self::set_input(&self.smtp_port, fields.smtp_port, window, cx);
                self.imap_security = fields.imap_security;
                self.smtp_security = fields.smtp_security;
            }
            Some(Found::Jmap(discovery)) => {
                Self::set_input(&self.server, discovery.session_url.to_string(), window, cx);
            }
            None => {}
        }
        self.flow.edit_servers();
        cx.notify();
    }

    fn sign_in_with_password(&mut self, cx: &mut Context<Self>) {
        let username = self.username.read(cx).value().to_string();
        let password = self.password.read(cx).value().to_string();
        let Some((email, server)) = self.flow.start_password_sign_in() else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run_try(async move {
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
        let task = state.run_try(async move {
            core.add_oauth_account(email, &discovery, &metadata, |url| {
                if let Err(error) = open::that_detached(url.as_str()) {
                    tracing::warn!(%error, "could not open the browser");
                }
            })
            .await
        });
        self.await_sign_in(task, cx);
    }

    fn sign_in_with_microsoft(&mut self, cx: &mut Context<Self>) {
        let microsoft = MicrosoftOAuth::configured();
        let Some(email) = self.flow.start_microsoft(microsoft.is_some()) else {
            cx.notify();
            return;
        };
        let microsoft = microsoft.expect("checked by the flow");
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run_try(async move {
            core.add_microsoft_account(email, &microsoft, |url| {
                if let Err(error) = open::that_detached(url.as_str()) {
                    tracing::warn!(%error, "could not open the browser");
                }
            })
            .await
        });
        self.await_sign_in(task, cx);
    }

    /// Every way to sign in ends here: with the summary, or with the error on
    /// the step the user is on.
    fn await_sign_in(
        &mut self,
        task: impl std::future::Future<Output = kastell_core::Result<Account>> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.flow.sign_in_finished(result);
                if let Step::Summary { account } = this.flow.step().clone() {
                    this.start_summary(&account, window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Fills the summary and asks what the new account can do.
    fn start_summary(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        Self::set_input(&self.account_name, account.display_name.clone(), window, cx);
        self.poll_minutes = account.sync.poll_minutes;
        let account = account.clone();
        cx.core_task(
            move |core| async move { core.capabilities(&account).await },
            move |this, capabilities, cx| {
                match capabilities {
                    Ok(capabilities) => this.capabilities = Some(capabilities),
                    Err(error) => tracing::warn!(%error, "could not ask the new account what it can do"),
                }
                cx.notify();
            },
        );
    }

    /// Signs in to Google for the calendars and contacts of a new Gmail account.
    fn connect_google(&mut self, cx: &mut Context<Self>) {
        let Some(google) = GoogleOAuth::configured() else { return };
        let Step::Summary { account } = self.flow.step() else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = account.clone();
        self.google = GoogleState::Waiting;
        let task = state.run_try(async move {
            core.connect_google_dav(&account, &google, |url| {
                if let Err(error) = open::that_detached(url.as_str()) {
                    tracing::warn!(%error, "could not open the browser");
                }
            })
            .await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.google = match result {
                    Ok(_) => GoogleState::Connected,
                    Err(error) => GoogleState::Failed(toast::error_text(&error, cx)),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Closes the dialog. The account exists once signed in: the summary only
    /// finishes it.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if matches!(self.flow.step(), Step::Summary { .. }) {
            self.finish(cx);
        } else {
            cx.emit(AddAccountEvent::Cancelled);
        }
    }

    /// Saves what was changed in the summary.
    fn finish(&mut self, cx: &mut Context<Self>) {
        let name = self.account_name.read(cx).value().to_string();
        let Some(mut account) = self.flow.finish(&name, self.poll_minutes) else { return };
        let core = cx.global::<AppState>().core.clone();
        // The Google sign-in saved the account with its calendars: keep that.
        // Without knowing them, saving would remove them.
        let saved = core.accounts().and_then(|all| {
            if let Some(saved) = all.into_iter().find(|a| a.id == account.id) {
                account.dav = saved.dav;
            }
            core.save_account_settings(&account)
        });
        if let Err(error) = saved {
            toast::failed("account-error-save", &error, cx);
        }
        cx.emit(AddAccountEvent::Added(account));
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
        let error = error?;
        let message = Self::error_message(error, cx);
        // Where an admin must allow Kastell, the page for them goes along,
        // to read and to copy.
        let admin_link = match error {
            FlowError::AdminConsent { url } => Some(url.clone()),
            _ => None,
        };
        Some(
            div()
                .id("error")
                .role(Role::Alert)
                .test_support()
                .aria_label(message.clone())
                .flex()
                .flex_col()
                .gap_2()
                .text_color(cx.theme().danger)
                .text_sm()
                .child(message)
                .children(admin_link.map(|url| {
                    let copied = url.clone();
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .id("admin-consent-link")
                                .text_smallest(cx)
                                .text_color(cx.theme().foreground)
                                .child(SharedString::from(url)),
                        )
                        .child(
                            Button::new("copy-admin-link")
                                .ghost()
                                .small()
                                .label(t(cx, "microsoft-copy-admin-link"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copied.clone()));
                                })
                                .access_key(t(cx, "microsoft-copy-admin-link")),
                        )
                }))
                .into_any_element(),
        )
    }

    fn submit_imap(&mut self, cx: &mut Context<Self>) {
        let fields = ServerFields {
            imap_host: self.imap.read(cx).value().to_string(),
            imap_port: self.imap_port.read(cx).value().to_string(),
            imap_security: self.imap_security,
            smtp_host: self.smtp.read(cx).value().to_string(),
            smtp_port: self.smtp_port.read(cx).value().to_string(),
            smtp_security: self.smtp_security,
        };
        self.flow.submit_imap(&fields);
        cx.notify();
    }

    /// What the provider needs before a mail program may sign in.
    fn provider_key(provider: Provider) -> &'static str {
        match provider {
            Provider::Google => "provider-google",
            Provider::Apple => "provider-apple",
            Provider::Yahoo => "provider-yahoo",
            Provider::Aol => "provider-aol",
            Provider::Fastmail => "provider-fastmail",
            Provider::Gmx | Provider::GmxCom => "provider-gmx",
            Provider::WebDe => "provider-web-de",
            Provider::Freenet => "provider-freenet",
            Provider::Telekom => "provider-telekom",
            Provider::Vodafone => "provider-vodafone",
            Provider::MailboxOrg => "provider-mailbox-org",
            Provider::Microsoft => "provider-microsoft",
            Provider::Proton => "provider-proton",
            Provider::Tuta => "provider-tuta",
        }
    }

    /// The box that says what the provider needs, with a link to its own
    /// help page. After a refused sign-in it takes the place of the error,
    /// because the reason is often not a mistyped password.
    fn provider_box(provider: Provider, refused: bool, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let advice = t(cx, Self::provider_key(provider));
        let refusal = refused.then(|| t_args(cx, "provider-refused", &[("provider", provider.name())]));
        let label = match &refusal {
            Some(refusal) => SharedString::from(format!("{refusal} {advice}")),
            None => advice.clone(),
        };
        div()
            .id("provider-hint")
            .role(if refused { Role::Alert } else { Role::Note })
            .test_support()
            .aria_label(label)
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(if refused { theme.danger } else { theme.border })
            .bg(theme.secondary)
            .text_sm()
            .children(
                refusal
                    .map(|text| div().w_full().font_weight(FontWeight::SEMIBOLD).text_color(theme.danger).child(text)),
            )
            .child(div().w_full().child(advice))
            .children(provider.help_url().map(|url| {
                Button::new("provider-help")
                    .outline()
                    .small()
                    .label(t_args(cx, "provider-help", &[("provider", provider.name())]))
                    .on_click(move |_, _, cx| cx.open_url(url))
                    .access_key(t_args(cx, "provider-help", &[("provider", provider.name())]))
            }))
            .into_any_element()
    }

    fn field(label: SharedString, input: &Entity<InputState>, id: &'static str) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().child(label.clone()))
            .child(Input::new(input).id(id).aria_label(label.clone()).access_field(label))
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

    fn kind_keys(kind: AccountKind) -> (&'static str, &'static str, IconName) {
        match kind {
            AccountKind::Automatic => ("account-kind-automatic", "account-kind-automatic-hint", IconName::Search),
            AccountKind::Jmap => ("account-kind-jmap", "account-kind-jmap-hint", IconName::Mail),
            AccountKind::Imap => ("account-kind-imap", "account-kind-imap-hint", IconName::Inbox),
            AccountKind::Google => ("account-kind-google", "account-kind-google-hint", IconName::Mail),
            AccountKind::Microsoft => ("account-kind-microsoft", "account-kind-microsoft-hint", IconName::Mail),
            AccountKind::Dav => ("account-kind-dav", "account-kind-dav-hint", IconName::Calendar),
        }
    }

    /// The kinds of account, one row each with what it keeps in step.
    fn render_kinds(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let current = self.flow.kind();
        let advanced = self.show_advanced || AccountKind::ADVANCED.contains(&current);
        let kinds = AccountKind::ALL.into_iter().chain(AccountKind::ADVANCED.into_iter().filter(|_| advanced));
        let rows = kinds.map(|kind| {
            let (title, hint, icon) = Self::kind_keys(kind);
            let active = current == kind;
            let available = kind.is_available();
            div()
                .id(SharedString::from(format!("account-kind-{}", kind.id())))
                .pressable(cx)
                .role(Role::RadioButton)
                .test_support()
                .aria_label(t(cx, title))
                .aria_selected(active)
                .flex()
                .items_start()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .border_1()
                .when(active, |el| el.border_color(theme.primary).bg(theme.accent))
                .when(!active, |el| el.border_color(theme.border))
                .when(available && !active, |el| el.cursor_pointer().hover(|el| el.bg(theme.secondary)))
                .when(!available, |el| el.opacity(0.5))
                .child(Icon::new(icon).text_color(if active { theme.primary } else { theme.muted_foreground }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t(cx, title)))
                        .child(div().text_smallest(cx).text_color(theme.muted_foreground).child(t(cx, hint))),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.flow.choose_kind(kind);
                    cx.notify();
                }))
                .into_any_element()
        });
        let mut rows: Vec<AnyElement> = rows.collect();
        let toggle = Button::new("account-kinds-advanced")
            .ghost()
            .small()
            .icon(Icon::new(if advanced { IconName::ChevronDown } else { IconName::ChevronRight }))
            .label(t(cx, "account-kind-advanced"))
            .aria_expanded(advanced)
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_advanced = !this.show_advanced;
                cx.notify();
            }))
            .access_key(t(cx, "account-kind-advanced"));
        rows.insert(AccountKind::ALL.len(), div().child(toggle).into_any_element());
        div()
            .id("account-kinds")
            .role(Role::RadioGroup)
            .test_support()
            .aria_label(t(cx, "account-kind-label"))
            .flex()
            .flex_col()
            .gap_1p5()
            .children(rows)
    }

    fn render_ticks(ticks: &Ticks, cx: &App) -> impl IntoElement {
        let theme = cx.theme().clone();
        let items = [
            (ticks.mail, "feature-mail"),
            (ticks.push, "feature-push"),
            (ticks.calendars, "feature-calendars"),
            (ticks.contacts, "feature-contacts"),
            (ticks.filters, "feature-filters"),
            (ticks.server_undo_send, "feature-undo-send"),
        ];
        div().flex().flex_wrap().gap_x_3().gap_y_1().children(items.into_iter().map(|(on, key)| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .text_smallest(cx)
                .text_color(if on { theme.foreground } else { theme.muted_foreground })
                .child(Icon::new(if on { IconName::Check } else { IconName::Close }).size_3())
                .child(t(cx, key))
        }))
    }

    fn offer_keys(offer: &Offer) -> (&'static str, &'static str) {
        match offer {
            Offer::Jmap(_) => ("offer-jmap", "offer-jmap-hint"),
            Offer::Imap(_) => ("offer-imap", "offer-imap-hint"),
            Offer::Microsoft => ("offer-microsoft", "offer-microsoft-hint"),
            Offer::Pop3 => ("offer-pop3", "offer-pop3-hint"),
        }
    }

    fn render_offers(&self, offers: &[Offer], selected: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let report = self.flow.report().cloned().unwrap_or_default();
        let cards = offers.iter().enumerate().map(|(index, offer)| {
            let (title, hint) = Self::offer_keys(offer);
            let active = index == selected;
            let available = offer.is_available();
            let features = offer.features(&report);
            let ticks = Ticks {
                mail: features.mail,
                push: features.push,
                calendars: features.calendars,
                contacts: features.contacts,
                filters: features.filters,
                server_undo_send: features.server_undo_send,
            };
            let recommended = available && index == 0 && matches!(offer, Offer::Jmap(_));
            let host = offer.host().map(|host| {
                // Hosts outside the address's domain stand out: autoconfig is unsigned.
                let foreign = self.flow.step().email().is_some_and(|email| {
                    let domain = email.domain();
                    host != domain && !host.ends_with(&format!(".{domain}"))
                });
                div()
                    .text_smallest(cx)
                    .when(foreign, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .text_color(if foreign { theme.foreground } else { theme.muted_foreground })
                    .child(t_args(cx, "offer-host", &[("host", host)]))
            });
            div()
                .id(SharedString::from(format!("offer-{index}")))
                .pressable(cx)
                .role(Role::RadioButton)
                .test_support()
                .aria_label(t(cx, title))
                .aria_selected(active)
                .flex()
                .flex_col()
                .gap_1p5()
                .p_3()
                .rounded(theme.radius)
                .border_1()
                .when(active, |el| el.border_color(theme.primary).bg(theme.accent))
                .when(!active, |el| el.border_color(theme.border))
                .when(available && !active, |el| el.cursor_pointer().hover(|el| el.bg(theme.secondary)))
                .when(!available, |el| el.opacity(0.55))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(t(cx, title)))
                        .children(recommended.then(|| {
                            div()
                                .id(SharedString::from(format!("offer-{index}-recommended")))
                                .px_1p5()
                                .rounded_sm()
                                .bg(theme.primary)
                                .text_smallest(cx)
                                .text_color(theme.primary_foreground)
                                .child(t(cx, "offer-recommended"))
                        })),
                )
                .child(div().text_smallest(cx).text_color(theme.muted_foreground).child(t(cx, hint)))
                .children(host)
                .child(Self::render_ticks(&ticks, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.flow.select_offer(index);
                    cx.notify();
                }))
        });
        let provider = report.provider_name.clone().map(|name| {
            div().text_sm().text_color(theme.muted_foreground).child(t_args(cx, "offer-provider", &[("name", &name)]))
        });
        div()
            .id("offers")
            .role(Role::RadioGroup)
            .test_support()
            .aria_label(t(cx, "offer-choose"))
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_sm().child(t(cx, "offer-choose")))
            .children(provider)
            .children(cards)
    }

    fn render_progress(answered: &[(Probe, bool)], cx: &App) -> impl IntoElement {
        let theme = cx.theme().clone();
        div().id("probes").flex().flex_col().gap_1().children(Probe::ALL.map(|probe| {
            let key = match probe {
                Probe::ProviderConfig => "probe-provider-config",
                Probe::Jmap => "probe-jmap",
                Probe::Imap => "probe-imap",
                Probe::Dns => "probe-dns",
            };
            let answer = answered.iter().find(|(p, _)| *p == probe).map(|(_, found)| *found);
            let state = match answer {
                None => t(cx, "probe-running"),
                Some(true) => t(cx, "probe-found"),
                Some(false) => t(cx, "probe-none"),
            };
            div().flex().justify_between().gap_4().text_sm().child(t(cx, key)).child(
                div()
                    .text_color(if answer == Some(true) { theme.foreground } else { theme.muted_foreground })
                    .child(state),
            )
        }))
    }

    fn security_switch(&self, server: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let current = if server == "imap" { self.imap_security } else { self.smtp_security };
        let theme = cx.theme().clone();
        let button = |security: Security, label: &'static str| {
            Button::new(SharedString::from(format!("{server}-security-{}", label.to_ascii_lowercase())))
                .ghost()
                .small()
                .label(label)
                .selected(current == security)
                .aria_selected(current == security)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if server == "imap" {
                        this.imap_security = security;
                    } else {
                        this.smtp_security = security;
                    }
                    cx.notify();
                }))
                .access_key(label)
        };
        div()
            .flex()
            .p_0p5()
            .rounded(theme.radius)
            .bg(theme.secondary)
            .child(button(Security::Tls, "TLS"))
            .child(button(Security::StartTls, "STARTTLS"))
    }

    fn server_row(
        &self,
        label: SharedString,
        host: Entity<InputState>,
        port: Entity<InputState>,
        id: &'static str,
        port_id: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let port_label = t(cx, "add-account-port-label");
        let switch = self.security_switch(id, cx);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().child(label.clone()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&host).id(id).aria_label(label.clone()).access_field(label)),
                    )
                    .child(
                        div().w(sized(72.)).child(
                            Input::new(&port).id(port_id).aria_label(port_label.clone()).access_field(port_label),
                        ),
                    )
                    .child(switch),
            )
            .into_any_element()
    }

    fn render_summary(&self, account: &Account, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let checks = match &self.capabilities {
            Some(capabilities) => Self::render_ticks(
                &Ticks {
                    mail: account.has_mail(),
                    push: capabilities.push,
                    calendars: capabilities.calendars,
                    contacts: capabilities.contacts,
                    filters: capabilities.filters,
                    server_undo_send: capabilities.server_undo_send,
                },
                cx,
            )
            .into_any_element(),
            None => Self::status(t(cx, "summary-checking"), cx).into_any_element(),
        };
        let polls = POLL_CHOICES.map(|minutes| {
            let label = if minutes == 0 {
                t(cx, "sync-manual")
            } else {
                t_args(cx, "sync-minutes", &[("count", &minutes.to_string())])
            };
            Button::new(SharedString::from(format!("poll-{minutes}")))
                .ghost()
                .small()
                .label(label.clone())
                .selected(self.poll_minutes == minutes)
                .aria_selected(self.poll_minutes == minutes)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.poll_minutes = minutes;
                    cx.notify();
                }))
                .access_key(label)
        });
        let core = cx.global::<AppState>().core.clone();
        let google = core.offers_google_dav(account).then(|| {
            let (status, waiting) = match &self.google {
                GoogleState::Idle => (t(cx, "google-dav-not-connected"), false),
                GoogleState::Waiting => (t(cx, "google-dav-waiting"), true),
                GoogleState::Connected => (t(cx, "google-dav-connected"), true),
                GoogleState::Failed(error) => (error.clone(), false),
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t(cx, "google-dav-title")))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div().flex_1().min_w_0().text_smallest(cx).text_color(theme.muted_foreground).child(status),
                        )
                        .child(
                            Button::new("google-dav-connect")
                                .outline()
                                .small()
                                .label(t(cx, "google-dav-connect"))
                                .disabled(waiting)
                                .on_click(cx.listener(|this, _, _, cx| this.connect_google(cx)))
                                .access_key(t(cx, "google-dav-connect"))
                                .available(!waiting),
                        ),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(Self::status(t_args(cx, "summary-ready", &[("account", &account.email.to_string())]), cx))
            .child(checks)
            .child(Self::field(t(cx, "summary-name-label"), &self.account_name, "account-name"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().child(t(cx, "sync-interval-label")))
                    .child(
                        div()
                            .id("poll-minutes")
                            .role(Role::RadioGroup)
                            .test_support()
                            .aria_label(t(cx, "sync-interval-label"))
                            .flex()
                            .flex_wrap()
                            .p_0p5()
                            .rounded(theme.radius)
                            .bg(theme.secondary)
                            .children(polls),
                    )
                    .child(
                        div().text_smallest(cx).text_color(theme.muted_foreground).child(t(cx, "sync-interval-hint")),
                    ),
            )
            .children(google)
            .child(
                Button::new("finish")
                    .primary()
                    .label(t(cx, "summary-finish"))
                    .on_click(cx.listener(|this, _, _, cx| this.finish(cx)))
                    .access_key(t(cx, "summary-finish")),
            )
            .into_any_element()
    }

    fn render_step(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let body = div().flex().flex_col().gap_3();
        let provider = self.flow.provider();
        match self.flow.step().clone() {
            Step::Email { error } => body
                .child(self.render_kinds(cx))
                .child(Self::field(t(cx, "add-account-email-label"), &self.email, "email"))
                .children(Self::error_banner(error.as_ref(), cx))
                .child(
                    Button::new("continue")
                        .primary()
                        .label(t(cx, "add-account-continue"))
                        .on_click(cx.listener(|this, _, window, cx| this.submit_email(window, cx)))
                        .access_key(t(cx, "add-account-continue")),
                )
                .into_any_element(),
            Step::Discovering { email, answered } => body
                .child(Self::status(t_args(cx, "add-account-searching", &[("domain", email.domain())]), cx))
                .child(Self::render_progress(&answered, cx))
                .into_any_element(),
            Step::ChooseProtocol { offers, selected, .. } => {
                let can_continue = offers.get(selected).is_some_and(Offer::is_available);
                body.child(self.render_offers(&offers, selected, cx))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("use-offer")
                                    .primary()
                                    .label(t(cx, "add-account-continue"))
                                    .disabled(!can_continue)
                                    .on_click(cx.listener(|this, _, window, cx| this.use_selected_offer(window, cx)))
                                    .access_key(t(cx, "add-account-continue"))
                                    .available(can_continue),
                            )
                            .child(
                                Button::new("edit-servers")
                                    .ghost()
                                    .label(t(cx, "add-account-edit-servers"))
                                    .on_click(cx.listener(|this, _, window, cx| this.edit_servers(window, cx)))
                                    .access_key(t(cx, "add-account-edit-servers")),
                            ),
                    )
                    .into_any_element()
            }
            Step::Manual { error, .. } => body
                .child(match provider {
                    Some(provider) => Self::provider_box(provider, false, cx),
                    None => div().text_sm().child(t(cx, "add-account-manual-hint")).into_any_element(),
                })
                .child(Self::field(t(cx, "add-account-server-label"), &self.server, "server"))
                .children(Self::error_banner(error.as_ref().filter(|_| provider.is_none()), cx))
                .child(
                    Button::new("check-server")
                        .primary()
                        .label(t(cx, "add-account-check-server"))
                        .on_click(cx.listener(|this, _, _, cx| this.submit_server(cx)))
                        .access_key(t(cx, "add-account-check-server")),
                )
                .child(
                    Button::new("enter-imap")
                        .ghost()
                        .label(t(cx, "add-account-imap-button"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.flow.enter_imap();
                            cx.notify();
                        }))
                        .access_key(t(cx, "add-account-imap-button")),
                )
                .into_any_element(),
            Step::ManualImap { error, .. } => {
                let label = t(cx, "add-account-imap-label");
                let imap = self.server_row(label, self.imap.clone(), self.imap_port.clone(), "imap", "imap-port", cx);
                let label = t(cx, "add-account-smtp-label");
                let smtp = self.server_row(label, self.smtp.clone(), self.smtp_port.clone(), "smtp", "smtp-port", cx);
                body.children(provider.map(|provider| Self::provider_box(provider, false, cx)))
                    .child(div().text_sm().child(t(cx, "add-account-imap-hint")))
                    .child(imap)
                    .child(smtp)
                    .children(Self::error_banner(error.as_ref().filter(|_| provider.is_none()), cx))
                    .child(
                        Button::new("use-imap")
                            .primary()
                            .label(t(cx, "add-account-continue"))
                            .on_click(cx.listener(|this, _, _, cx| this.submit_imap(cx)))
                            .access_key(t(cx, "add-account-continue")),
                    )
                    .into_any_element()
            }
            Step::ChooseSignIn { discovery, .. } => body
                .child(Self::status(
                    t_args(
                        cx,
                        "add-account-found-jmap",
                        &[("host", discovery.session_url.host_str().unwrap_or_default())],
                    ),
                    cx,
                ))
                .child(div().text_sm().child(t(cx, "add-account-oauth-hint")))
                .child(
                    Button::new("oauth")
                        .primary()
                        .label(t(cx, "add-account-oauth-button"))
                        .on_click(cx.listener(|this, _, _, cx| this.sign_in_with_oauth(cx)))
                        .access_key(t(cx, "add-account-oauth-button")),
                )
                .child(
                    Button::new("use-password")
                        .ghost()
                        .label(t(cx, "add-account-use-password"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.flow.use_password();
                            cx.notify();
                        }))
                        .access_key(t(cx, "add-account-use-password")),
                )
                .into_any_element(),
            Step::Password { error, server, .. } => {
                let found = match &server {
                    Found::Imap(settings) => t_args(cx, "add-account-found-imap", &[("host", settings.host())]),
                    Found::Jmap(discovery) => t_args(
                        cx,
                        "add-account-found-jmap",
                        &[("host", discovery.session_url.host_str().unwrap_or_default())],
                    ),
                };
                let refused = error == Some(FlowError::Unauthorized);
                body.child(Self::status(found, cx))
                    .children(provider.map(|provider| Self::provider_box(provider, refused, cx)))
                    .child(Self::field(t(cx, "add-account-username-label"), &self.username, "username"))
                    .child(Self::field(t(cx, "add-account-password-label"), &self.password, "password"))
                    .children(Self::error_banner(error.as_ref().filter(|_| !(refused && provider.is_some())), cx))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("sign-in")
                                    .primary()
                                    .label(t(cx, "add-account-sign-in"))
                                    .on_click(cx.listener(|this, _, _, cx| this.sign_in_with_password(cx)))
                                    .access_key(t(cx, "add-account-sign-in")),
                            )
                            .child(
                                Button::new("edit-servers")
                                    .ghost()
                                    .label(t(cx, "add-account-edit-servers"))
                                    .on_click(cx.listener(|this, _, window, cx| this.edit_servers(window, cx)))
                                    .access_key(t(cx, "add-account-edit-servers")),
                            ),
                    )
                    .into_any_element()
            }
            Step::Dav { error, .. } => body
                .child(div().text_sm().child(t(cx, "add-account-dav-hint")))
                .child(Self::field(t(cx, "connection-caldav"), &self.dav_calendars, "dav-calendars"))
                .child(Self::field(t(cx, "connection-carddav"), &self.dav_contacts, "dav-contacts"))
                .child(Self::field(t(cx, "add-account-username-label"), &self.username, "username"))
                .child(Self::field(t(cx, "add-account-password-label"), &self.password, "password"))
                .children(Self::error_banner(error.as_ref(), cx))
                .child(
                    Button::new("sign-in")
                        .primary()
                        .label(t(cx, "add-account-sign-in"))
                        .on_click(cx.listener(|this, _, _, cx| this.sign_in_dav(cx)))
                        .access_key(t(cx, "add-account-sign-in")),
                )
                .into_any_element(),
            Step::SigningInDav { .. } => {
                body.child(Self::status(t(cx, "add-account-signing-in"), cx)).into_any_element()
            }
            Step::WaitingForBrowser { .. } => {
                body.child(Self::status(t(cx, "add-account-oauth-waiting"), cx)).into_any_element()
            }
            Step::Microsoft { error, .. } => body
                .child(div().text_sm().child(t(cx, "microsoft-sign-in-hint")))
                .child(
                    div()
                        .text_smallest(cx)
                        .text_color(cx.theme().muted_foreground)
                        .child(t(cx, "microsoft-admin-hint")),
                )
                .children(Self::error_banner(error.as_ref(), cx))
                .child(
                    Button::new("microsoft-sign-in")
                        .primary()
                        .label(t(cx, "microsoft-sign-in-button"))
                        .on_click(cx.listener(|this, _, _, cx| this.sign_in_with_microsoft(cx)))
                        .access_key(t(cx, "microsoft-sign-in-button")),
                )
                .into_any_element(),
            Step::WaitingForMicrosoft { .. } => {
                body.child(Self::status(t(cx, "microsoft-waiting"), cx)).into_any_element()
            }
            Step::SigningIn { .. } => body.child(Self::status(t(cx, "add-account-signing-in"), cx)).into_any_element(),
            Step::Summary { account } => self.render_summary(&account, cx),
            Step::Done { .. } => body.into_any_element(),
        }
    }
}

impl Render for AddAccountView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let can_go_back = matches!(
            self.flow.step(),
            Step::Manual { .. }
                | Step::ManualImap { .. }
                | Step::Dav { .. }
                | Step::ChooseProtocol { .. }
                | Step::ChooseSignIn { .. }
                | Step::Microsoft { .. }
                | Step::Password { .. }
        );
        // The account exists once signed in: the summary only finishes it.
        let in_summary = matches!(self.flow.step(), Step::Summary { .. });
        let step = self.render_step(cx);
        let theme = cx.theme();
        div()
            .id("add-account")
            .role(Role::Dialog)
            .test_support()
            .aria_label(t(cx, "add-account-title"))
            .w(sized(480.))
            .max_h(gpui_kit::relative(0.92))
            .overflow_y_scroll()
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
            .children((!in_summary).then(|| {
                div()
                    .flex()
                    .justify_between()
                    .child(
                        Button::new("back")
                            .ghost()
                            .label(t(cx, "add-account-back"))
                            .disabled(!can_go_back)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.flow.back();
                                cx.notify();
                            }))
                            .access_key(t(cx, "add-account-back"))
                            .available(can_go_back),
                    )
                    .child(
                        Button::new("cancel")
                            .ghost()
                            .label(t(cx, "add-account-cancel"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(AddAccountEvent::Cancelled)))
                            .access_key(t(cx, "add-account-cancel")),
                    )
            }))
    }
}
