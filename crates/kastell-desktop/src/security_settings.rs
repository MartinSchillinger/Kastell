//! The security page of an account's settings: the password Kastell signs
//! in with, two-factor sign-in with one-time codes, and app passwords for
//! other programs. The last two need Stalwart (1.0 or newer) over JMAP;
//! other servers only get the first card.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon};
use gpui_kit::{
    AnyElement, AppContext, ClipboardItem, Context, Entity, EventEmitter, FontWeight, Image, ImageFormat, IntoElement,
    ParentElement, Render, Role, SharedString, Styled, TestSupportExt, Window, div, img, prelude::*,
};
use kastell_core::account::{Account, AuthMethod};
use kastell_core::jmap::AppPassword;
use kastell_core::totp::Secret;

use crate::access_keys::AccessKeys as _;
use crate::account_settings::settings_card;
use crate::i18n::{self, t, t_args};
use crate::mail_rules::load_failed;
use crate::settings_change::{SettingChange, announce};
use crate::state::{AppState, CoreTask};
use crate::text_size::{SmallestText as _, sized};
use crate::toast;

/// The account changed (Kastell signs in with an app password now).
pub struct AccountChanged(pub Account);

/// Two-factor sign-in as far as the page knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwoFactor {
    Loading,
    /// The server did not answer.
    Failed(SharedString),
    /// The server cannot do it, or not for Kastell.
    Unsupported,
    Off,
    /// Being set up: the secret the QR code shows.
    SettingUp(Secret),
    On,
}

pub struct SecurityView {
    account: Account,
    two_factor: TwoFactor,
    app_passwords: Vec<AppPassword>,
    /// The secret of the app password just created, shown this once.
    new_secret: Option<(String, String)>,
    busy: bool,
    error: Option<SharedString>,
    /// The account's real password, for turning two-factor on or off.
    password: Entity<InputState>,
    code: Entity<InputState>,
    /// A new password for Kastell's own sign-in.
    replacement: Entity<InputState>,
    description: Entity<InputState>,
    copied: bool,
}

impl EventEmitter<AccountChanged> for SecurityView {}

/// The name of this computer, for the app password Kastell makes itself.
fn device_name() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty());
    match host {
        Some(host) => format!("Kastell ({host})"),
        None => "Kastell".into(),
    }
}

impl SecurityView {
    pub fn new(account: Account, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let masked =
            |window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).masked(true));
        let password = masked(window, cx);
        let replacement = masked(window, cx);
        let code = cx.new(|cx| InputState::new(window, cx).placeholder("123456"));
        let description =
            cx.new(|cx| i18n::placeholder(InputState::new(window, cx), "security-app-description-hint", window, cx));
        let mut this = Self {
            account,
            two_factor: TwoFactor::Loading,
            app_passwords: Vec::new(),
            new_secret: None,
            busy: false,
            error: None,
            password,
            code,
            replacement,
            description,
            copied: false,
        };
        this.reload(cx);
        this
    }

    pub fn two_factor(&self) -> &TwoFactor {
        &self.two_factor
    }

    pub fn app_passwords(&self) -> &[AppPassword] {
        &self.app_passwords
    }

    /// The secret of the app password created last, while it is shown.
    pub fn new_secret(&self) -> Option<&str> {
        self.new_secret.as_ref().map(|(_, secret)| secret.as_str())
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Asks the server whether two-factor is on and for the app passwords.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let account = self.account.clone();
        cx.core_task(
            move |core| async move {
                if !core.supports_account_security(&account).await? {
                    return Ok(None);
                }
                let enabled = core.two_factor_enabled(&account).await?;
                let passwords = core.app_passwords(&account).await?;
                Ok::<_, kastell_core::Error>(Some((enabled, passwords)))
            },
            move |this, result, cx| {
                match result {
                    Ok(None) => this.two_factor = TwoFactor::Unsupported,
                    Ok(Some((enabled, passwords))) => {
                        if !matches!(this.two_factor, TwoFactor::SettingUp(_)) || enabled {
                            this.two_factor = if enabled { TwoFactor::On } else { TwoFactor::Off };
                        }
                        this.app_passwords = passwords;
                    }
                    // What is typed for a new device stays.
                    Err(error) if matches!(this.two_factor, TwoFactor::SettingUp(_)) => {
                        this.error = Some(toast::load_failed(&error, cx));
                    }
                    Err(error) => this.two_factor = TwoFactor::Failed(toast::load_failed(&error, cx)),
                }
                cx.notify();
            },
        );
    }

    /// Runs a change on the server, then reloads; `done` is what the
    /// notice says.
    fn run<T: Send + 'static>(
        &mut self,
        done: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl Future<Output = kastell_core::Result<T>> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.busy = true;
        self.error = None;
        let task = cx.global::<AppState>().clone().run(work);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(value) => {
                        then(this, value, window, cx);
                        announce(SettingChange::for_good().saying(done, cx), cx);
                        this.reload(cx);
                    }
                    Err(error) => {
                        let key = match error {
                            kastell_core::Error::InvalidCode => "security-wrong-code",
                            _ => "security-failed",
                        };
                        toast::failed(key, &error, cx);
                        this.error = Some(t_args(cx, key, &[("details", &toast::error_text(&error, cx))]));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn set_account(&mut self, account: Account) {
        self.account = account;
    }

    /// Whether the page can be made anew: nothing is under way, and no
    /// secret waits to be typed into another device.
    pub fn is_idle(&self) -> bool {
        !self.busy && !matches!(self.two_factor, TwoFactor::SettingUp(_))
    }

    /// Typed passwords do not wait here while the user is elsewhere.
    pub fn forget_passwords(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.password, &self.replacement] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn take(input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) -> String {
        let value = input.read(cx).value().trim().to_owned();
        input.update(cx, |state, cx| state.set_value("", window, cx));
        value
    }

    pub fn start_setup(&mut self, cx: &mut Context<Self>) {
        self.two_factor = TwoFactor::SettingUp(Secret::generate());
        self.error = None;
        cx.notify();
    }

    pub fn cancel_setup(&mut self, cx: &mut Context<Self>) {
        self.two_factor = TwoFactor::Off;
        cx.notify();
    }

    /// Turns two-factor on with the secret shown, once the code matches.
    pub fn enable(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let TwoFactor::SettingUp(secret) = self.two_factor.clone() else { return };
        let password = self.password.read(cx).value().to_string();
        let code = self.code.read(cx).value().trim().to_owned();
        self.code.update(cx, |state, cx| state.set_value("", window, cx));
        let core = cx.global::<AppState>().core.clone();
        let account = self.account.clone();
        let device = device_name();
        self.run(
            "security-two-factor-enabled",
            window,
            cx,
            async move { core.enable_two_factor(&account, &password, &secret, &code, &device).await },
            move |this, account, window, cx| {
                this.password.update(cx, |state, cx| state.set_value("", window, cx));
                this.two_factor = TwoFactor::On;
                this.account = account.clone();
                cx.emit(AccountChanged(account));
            },
        );
    }

    pub fn disable(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = Self::take(&self.password, window, cx);
        let code = Self::take(&self.code, window, cx);
        let core = cx.global::<AppState>().core.clone();
        let account = self.account.clone();
        self.run(
            "security-two-factor-disabled",
            window,
            cx,
            async move { core.disable_two_factor(&account, &password, &code).await },
            |this, (), _, _| this.two_factor = TwoFactor::Off,
        );
    }

    pub fn create_app_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let description = Self::take(&self.description, window, cx);
        if description.is_empty() {
            self.error = Some(t(cx, "security-app-description-missing"));
            cx.notify();
            return;
        }
        let core = cx.global::<AppState>().core.clone();
        let account = self.account.clone();
        self.run(
            "security-app-created",
            window,
            cx,
            async move { core.create_app_password(&account, &description, None).await },
            |this, created, _, _| {
                this.copied = false;
                this.new_secret = Some((created.password.description, created.secret));
            },
        );
    }

    pub fn delete_app_password(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        let account = self.account.clone();
        self.run(
            "security-app-deleted",
            window,
            cx,
            async move { core.delete_app_password(&account, &id).await },
            |_, (), _, _| {},
        );
    }

    /// Replaces the password Kastell signs in with.
    pub fn replace_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let password = Self::take(&self.replacement, window, cx);
        if password.is_empty() {
            return;
        }
        let core = cx.global::<AppState>().core.clone();
        let account = self.account.clone();
        self.run(
            "security-password-replaced",
            window,
            cx,
            async move { core.replace_password(&account, &password).await },
            |_, (), _, _| {},
        );
    }

    fn render_sign_in(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !matches!(self.account.auth, AuthMethod::Password { .. }) {
            return None;
        }
        let theme = cx.theme().clone();
        let status = if self.account.app_password_id.is_some() {
            t(cx, "security-sign-in-app")
        } else {
            t(cx, "security-sign-in-password")
        };
        let label = t(cx, "security-replace-label");
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(status))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().child(
                            Input::new(&self.replacement)
                                .id("security-replace")
                                .aria_label(label.clone())
                                .access_field(label),
                        ),
                    )
                    .child(
                        Button::new("security-replace-save")
                            .label(t(cx, "security-replace"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.replace_password(window, cx)))
                            .access_key(t(cx, "security-replace"))
                            .available(!self.busy),
                    ),
            );
        Some(
            settings_card(
                "security-sign-in",
                t(cx, "security-sign-in"),
                Some(t(cx, "security-sign-in-hint")),
                content,
                cx,
            )
            .into_any_element(),
        )
    }

    fn render_two_factor(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let muted = |text: SharedString| div().text_sm().text_color(theme.muted_foreground).child(text);
        let password_label = t(cx, "security-current-password");
        let code_label = t(cx, "security-code");
        let field = |id: &'static str, label: SharedString, input: &Entity<InputState>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(sized(160.)).flex_none().text_sm().child(label.clone()))
                .child(div().flex_1().child(Input::new(input).id(id).aria_label(label.clone()).access_field(label)))
        };
        let content = match &self.two_factor {
            TwoFactor::Loading => muted(t(cx, "compose-loading")).into_any_element(),
            TwoFactor::Failed(why) => {
                let retry = Button::new("two-factor-retry").on_click(cx.listener(|this, _, _, cx| {
                    this.two_factor = TwoFactor::Loading;
                    this.reload(cx);
                    cx.notify();
                }));
                load_failed("two-factor-error", Some(why), retry, cx)
            }
            TwoFactor::Unsupported => muted(t(cx, "security-unsupported")).into_any_element(),
            TwoFactor::Off => div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(muted(t(cx, "security-two-factor-off")))
                .child(
                    Button::new("two-factor-setup")
                        .primary()
                        .icon(Icon::new(IconName::ShieldCheck))
                        .label(t(cx, "security-two-factor-setup"))
                        .on_click(cx.listener(|this, _, _, cx| this.start_setup(cx)))
                        .access_key(t(cx, "security-two-factor-setup")),
                )
                .into_any_element(),
            TwoFactor::SettingUp(secret) => {
                let url = secret.url(self.account.email.domain(), &self.account.email.to_string());
                let svg = kastell_core::totp::qr_svg(&url);
                let qr = Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()));
                let lockout = matches!(self.account.auth, AuthMethod::Password { .. })
                    .then(|| muted(t(cx, "security-two-factor-app-password")));
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(muted(t(cx, "security-two-factor-scan")))
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .items_center()
                            .child(
                                div()
                                    .id("two-factor-qr")
                                    .role(Role::Image)
                                    .test_support()
                                    .aria_label(t(cx, "security-two-factor-qr"))
                                    .bg(gpui_kit::white())
                                    .p_2()
                                    .rounded(theme.radius)
                                    .child(img(qr).size(sized(176.))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(muted(t(cx, "security-two-factor-manual")))
                                    .child(
                                        div()
                                            .id("two-factor-secret")
                                            .test_support()
                                            .aria_label(SharedString::from(secret.grouped()))
                                            .font_family("monospace")
                                            .child(secret.grouped()),
                                    ),
                            ),
                    )
                    .children(lockout)
                    .child(field("two-factor-password", password_label, &self.password))
                    .child(field("two-factor-code", code_label, &self.code))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("two-factor-cancel")
                                    .ghost()
                                    .label(t(cx, "add-account-cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_setup(cx)))
                                    .access_key(t(cx, "add-account-cancel"))
                                    .minor(),
                            )
                            .child(
                                Button::new("two-factor-enable")
                                    .primary()
                                    .label(t(cx, "security-two-factor-enable"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| this.enable(window, cx)))
                                    .access_key(t(cx, "security-two-factor-enable"))
                                    .available(!self.busy),
                            ),
                    )
                    .into_any_element()
            }
            TwoFactor::On => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .id("two-factor-on")
                        .role(Role::Status)
                        .test_support()
                        .aria_label(t(cx, "security-two-factor-on"))
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .child(Icon::new(IconName::ShieldCheck).text_color(theme.success))
                        .child(t(cx, "security-two-factor-on")),
                )
                .child(field("two-factor-password", password_label, &self.password))
                .child(field("two-factor-code", code_label, &self.code))
                .child(
                    div().flex().justify_end().child(
                        Button::new("two-factor-disable")
                            .outline()
                            .label(t(cx, "security-two-factor-disable"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.disable(window, cx)))
                            .access_key(t(cx, "security-two-factor-disable"))
                            .available(!self.busy),
                    ),
                )
                .into_any_element(),
        };
        settings_card("two-factor", t(cx, "security-two-factor"), Some(t(cx, "security-two-factor-hint")), content, cx)
            .into_any_element()
    }

    fn render_app_passwords(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if matches!(self.two_factor, TwoFactor::Loading | TwoFactor::Unsupported) {
            return None;
        }
        let failed = matches!(self.two_factor, TwoFactor::Failed(_));
        if failed && self.new_secret.is_none() {
            return None;
        }
        let theme = cx.theme().clone();
        let language = cx.global::<crate::i18n::I18n>().language().to_owned();
        let mut list = div()
            .id("app-passwords")
            .role(Role::List)
            .test_support()
            .aria_label(t(cx, "security-app"))
            .flex()
            .flex_col()
            .gap_2();
        if self.app_passwords.is_empty() {
            list = list.child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, "security-app-none")));
        }
        for password in &self.app_passwords {
            let own = self.account.app_password_id.as_deref() == Some(password.id.as_str());
            let created = password
                .created_at
                .as_deref()
                .map(|c| crate::format::long_date(c, &language, &jiff::tz::TimeZone::system()))
                .unwrap_or_default();
            let mut details = t_args(cx, "security-app-created-at", &[("date", &created)]).to_string();
            if own {
                details = format!("{details} · {}", t(cx, "security-app-own"));
            }
            let id = password.id.clone();
            let delete = (!own).then(|| {
                Button::new(SharedString::from(format!("app-password-delete-{}", password.id)))
                    .ghost()
                    .icon(Icon::new(IconName::Trash))
                    .label(t(cx, "security-app-delete"))
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.delete_app_password(id.clone(), window, cx)))
                    .access_key(t(cx, "security-app-delete"))
                    .minor()
                    .available(!self.busy)
            });
            list = list.child(
                div()
                    .id(SharedString::from(format!("app-password-{}", password.id)))
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(SharedString::from(password.description.clone()))
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .rounded(theme.radius_lg)
                    .bg(theme.sidebar)
                    .child(Icon::new(IconName::KeyRound).text_color(theme.muted_foreground))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::MEDIUM).truncate().child(password.description.clone()))
                            .child(div().text_smallest(cx).text_color(theme.muted_foreground).child(details)),
                    )
                    .children(delete),
            );
        }
        let new_secret = self.new_secret.as_ref().map(|(description, secret)| {
            let secret = secret.clone();
            let copy_label = if self.copied { t(cx, "security-app-copied") } else { t(cx, "security-app-copy") };
            div()
                .id("app-password-new")
                .role(Role::Alert)
                .test_support()
                .aria_label(t_args(cx, "security-app-new", &[("name", description)]))
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.warning)
                .child(div().text_sm().child(t_args(cx, "security-app-new", &[("name", description)])))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().font_family("monospace").child(secret.clone()))
                        .child(
                            Button::new("app-password-copy")
                                .outline()
                                .label(copy_label.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(secret.clone()));
                                    this.copied = true;
                                    cx.notify();
                                }))
                                .access_key(copy_label),
                        )
                        .child(
                            Button::new("app-password-done")
                                .ghost()
                                .label(t(cx, "security-app-done"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.new_secret = None;
                                    cx.notify();
                                }))
                                .access_key(t(cx, "security-app-done"))
                                .minor(),
                        ),
                )
        });
        let label = t(cx, "security-app-description");
        let add = div()
            .flex()
            .items_center()
            .gap_2()
            .pt_4()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div().flex_1().child(
                    Input::new(&self.description)
                        .id("app-password-description")
                        .aria_label(label.clone())
                        .access_field(label),
                ),
            )
            .child(
                Button::new("app-password-create")
                    .icon(Icon::new(IconName::Plus))
                    .label(t(cx, "security-app-create"))
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.create_app_password(window, cx)))
                    .access_key(t(cx, "security-app-create"))
                    .available(!self.busy),
            );
        // Which ones there are is not known then, but a new one is shown only
        // this once.
        let rest = (!failed).then(|| div().flex().flex_col().gap_3().child(list).child(add));
        let content = div().flex().flex_col().gap_3().children(new_secret).children(rest);
        Some(
            settings_card("app-passwords-card", t(cx, "security-app"), Some(t(cx, "security-app-hint")), content, cx)
                .into_any_element(),
        )
    }
}

impl Render for SecurityView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let error = self.error.clone().map(|text| {
            div()
                .id("security-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(theme.danger)
                .child(text)
        });
        div()
            .flex()
            .flex_col()
            .gap_6()
            .children(error)
            .children(self.render_sign_in(cx))
            .child(self.render_two_factor(cx))
            .children(self.render_app_passwords(cx))
    }
}
