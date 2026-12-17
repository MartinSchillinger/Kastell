//! Settings of one account: sender identities with their signatures, what
//! AI assistants may do through MCP, and removing the account from Kastell.

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement, Render, Role,
    SharedString, Styled, TestSupportExt, Window, div, prelude::*, px,
};
use kastell_core::account::{Account, AccountId, EmailAddress};
use kastell_core::jmap::Identity;
use kastell_core::mcp::Access;

use crate::i18n::{t, t_args};
use crate::state::AppState;

#[derive(Debug, Clone)]
pub enum SettingsEvent {
    Closed,
    RemoveAccount(AccountId),
}

struct IdentityRow {
    identity: Identity,
    name: Entity<InputState>,
    signature: Entity<TextareaState>,
    busy: bool,
    saved: bool,
}

pub struct AccountSettingsView {
    account: Account,
    rows: Vec<IdentityRow>,
    loading: bool,
    error: Option<SharedString>,
    new_email: Entity<InputState>,
    confirm_remove: bool,
    mcp_access: Access,
    config_copied: bool,
}

impl EventEmitter<SettingsEvent> for AccountSettingsView {}

impl AccountSettingsView {
    pub fn new(account: Account, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = SharedString::from(account.email.to_string());
        let new_email = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let mcp_access = cx.global::<AppState>().core.mcp_access(account.id).unwrap_or_default();
        let mut this = Self {
            account,
            rows: Vec::new(),
            loading: true,
            error: None,
            new_email,
            confirm_remove: false,
            mcp_access,
            config_copied: false,
        };
        this.load(window, cx);
        this
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn identities(&self) -> Vec<&Identity> {
        self.rows.iter().map(|r| &r.identity).collect()
    }

    pub fn mcp_access(&self) -> Access {
        self.mcp_access
    }

    /// Changes what assistants may do with this account. Takes effect at
    /// once, also for a running MCP server.
    pub fn set_mcp_access(&mut self, access: Access, cx: &mut Context<Self>) {
        match cx.global::<AppState>().core.set_mcp_access(self.account.id, access) {
            Ok(()) => self.mcp_access = access,
            Err(error) => self.error = Some(t_args(cx, "error-generic", &[("details", &error.to_string())])),
        }
        cx.notify();
    }

    fn render_mcp(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, muted, code_bg) = (theme.border, theme.muted_foreground, theme.muted);
        let options = Access::ALL.map(|access| {
            let key = format!("mcp-access-{}", access.as_str());
            Button::new(SharedString::from(key.clone()))
                .label(t(cx, &key))
                .tooltip(t(cx, &format!("{key}-hint")))
                .toggled(self.mcp_access == access)
                .when(self.mcp_access == access, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| this.set_mcp_access(access, cx)))
        });
        let description = t(cx, &format!("mcp-access-{}-hint", self.mcp_access.as_str()));
        let setup = (self.mcp_access != Access::Off).then(|| {
            let config = mcp_config();
            let copied = self.config_copied.then(|| div().text_sm().text_color(muted).child(t(cx, "mcp-copied")));
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().text_color(muted).child(t(cx, "mcp-setup-hint")))
                .child(
                    div()
                        .id("mcp-config")
                        .test_support()
                        .aria_label(SharedString::from(config.clone()))
                        .p_2()
                        .rounded_md()
                        .bg(code_bg)
                        .font_family("monospace")
                        .text_sm()
                        .child(config.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Button::new("mcp-copy-config").label(t(cx, "mcp-copy")).on_click(cx.listener(
                            move |this, _, _, cx| {
                                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(config.clone()));
                                this.config_copied = true;
                                cx.notify();
                            },
                        )))
                        .children(copied),
                )
        });
        div()
            .id("mcp-settings")
            .role(Role::Group)
            .test_support()
            .aria_label(t(cx, "mcp-title"))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(t(cx, "mcp-title")))
            .child(div().text_sm().text_color(muted).child(t(cx, "mcp-intro")))
            .child(div().flex().gap_2().children(options))
            .child(
                div()
                    .id("mcp-access-description")
                    .test_support()
                    .aria_label(description.clone())
                    .text_sm()
                    .child(description),
            )
            .children(setup)
            .into_any_element()
    }

    pub fn is_busy(&self) -> bool {
        self.loading || self.rows.iter().any(|r| r.busy)
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.identities(&account).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match result {
                    Ok(identities) => {
                        this.rows = identities.into_iter().map(|i| Self::row(i, window, cx)).collect();
                    }
                    Err(error) => this.error = Some(t_args(cx, "error-load", &[("details", &error.to_string())])),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn row(identity: Identity, window: &mut Window, cx: &mut Context<Self>) -> IdentityRow {
        let name = identity.name.clone();
        let signature = identity.text_signature.clone().unwrap_or_default();
        IdentityRow {
            name: cx.new(|cx| InputState::new(window, cx).default_value(name)),
            signature: cx.new(|cx| TextareaState::new(window, cx).default_value(signature)),
            identity,
            busy: false,
            saved: false,
        }
    }

    /// Saves name and signature of the identity in row `index`.
    pub fn save(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(index) else { return };
        let mut identity = row.identity.clone();
        identity.name = row.name.read(cx).value().trim().to_owned();
        let signature = row.signature.read(cx).value().to_string();
        identity.text_signature = Some(signature);
        row.busy = true;
        row.saved = false;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.save_identity(&account, &identity).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(row) = this.rows.get_mut(index) {
                    row.busy = false;
                    match result {
                        Ok(identity) => {
                            row.identity = identity;
                            row.saved = true;
                            this.error = None;
                        }
                        Err(error) => {
                            this.error = Some(t_args(cx, "error-generic", &[("details", &error.to_string())]))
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

    /// Adds a sender address. The server decides which addresses are allowed.
    pub fn add_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.new_email.read(cx).value().trim().to_owned();
        let Ok(email) = EmailAddress::parse(&input) else {
            self.error = Some(t(cx, "error-invalid-email"));
            cx.notify();
            return;
        };
        let identity = Identity {
            id: String::new(),
            name: self.rows.first().map(|r| r.identity.name.clone()).unwrap_or_default(),
            email: email.to_string(),
            reply_to: None,
            bcc: None,
            text_signature: None,
            html_signature: None,
            may_delete: true,
        };
        self.loading = true;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.save_identity(&account, &identity).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match result {
                    Ok(identity) => {
                        this.rows.push(Self::row(identity, window, cx));
                        this.new_email.update(cx, |state, cx| state.set_value("", window, cx));
                        this.error = None;
                    }
                    Err(error) => this.error = Some(t_args(cx, "error-generic", &[("details", &error.to_string())])),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn delete_identity(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(index) else { return };
        row.busy = true;
        let id = row.identity.id.clone();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run({
            let id = id.clone();
            async move { core.delete_identity(&account, &id).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.rows.retain(|r| r.identity.id != id),
                    Err(error) => {
                        if let Some(row) = this.rows.iter_mut().find(|r| r.identity.id == id) {
                            row.busy = false;
                        }
                        this.error = Some(t_args(cx, "error-generic", &[("details", &error.to_string())]));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_row(&self, index: usize, row: &IdentityRow, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let name_label = t(cx, "settings-name");
        let saved = row.saved.then(|| div().text_sm().text_color(muted).child(t(cx, "settings-saved")));
        let delete = row.identity.may_delete.then(|| {
            Button::new(SharedString::from(format!("identity-delete-{index}")))
                .ghost()
                .label(t(cx, "settings-delete-identity"))
                .disabled(row.busy || self.rows.len() < 2)
                .on_click(cx.listener(move |this, _, _, cx| this.delete_identity(index, cx)))
        });
        div()
            .id(SharedString::from(format!("identity-{index}")))
            .role(Role::Group)
            .test_support()
            .aria_label(SharedString::from(row.identity.email.clone()))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(row.identity.email.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(100.)).flex_none().text_sm().text_color(muted).child(name_label.clone()))
                    .child(
                        div().flex_1().child(
                            Input::new(&row.name)
                                .id(SharedString::from(format!("identity-name-{index}")))
                                .aria_label(name_label),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().w(px(100.)).flex_none().text_sm().text_color(muted).child(t(cx, "settings-signature")))
                    .child(
                        div()
                            .id(SharedString::from(format!("identity-signature-{index}")))
                            .test_support()
                            .flex_1()
                            .h(px(96.))
                            .child(Textarea::new(&row.signature).aria_label(t(cx, "settings-signature")).h_full()),
                    ),
            )
            .child(
                div().flex().items_center().justify_end().gap_2().children(saved).children(delete).child(
                    Button::new(SharedString::from(format!("identity-save-{index}")))
                        .primary()
                        .label(t(cx, "settings-save"))
                        .disabled(row.busy)
                        .on_click(cx.listener(move |this, _, _, cx| this.save(index, cx))),
                ),
            )
            .into_any_element()
    }
}

impl Render for AccountSettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (danger, muted) = (theme.danger, theme.muted_foreground);
        let title = t_args(cx, "settings-title", &[("account", &self.account.email.to_string())]);
        let rows: Vec<AnyElement> = (0..self.rows.len()).map(|i| self.render_row(i, &self.rows[i], cx)).collect();
        let error = self.error.clone().map(|text| {
            div()
                .id("settings-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(danger)
                .child(text)
        });
        let loading =
            (self.loading && self.rows.is_empty()).then(|| div().text_color(muted).child(t(cx, "compose-loading")));
        let remove = if self.confirm_remove {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_sm().child(t(cx, "settings-remove-confirm-text")))
                .child(Button::new("remove-account-confirm").danger().label(t(cx, "settings-remove-confirm")).on_click(
                    cx.listener(|this, _, _, cx| {
                        cx.emit(SettingsEvent::RemoveAccount(this.account.id));
                    }),
                ))
                .child(Button::new("remove-account-cancel").ghost().label(t(cx, "add-account-cancel")).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.confirm_remove = false;
                        cx.notify();
                    }),
                ))
                .into_any_element()
        } else {
            Button::new("remove-account")
                .ghost()
                .label(t(cx, "settings-remove-account"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.confirm_remove = true;
                    cx.notify();
                }))
                .into_any_element()
        };
        div()
            .id("account-settings")
            .role(Role::Group)
            .test_support()
            .aria_label(title.clone())
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        Button::new("settings-close")
                            .label(t(cx, "compose-close"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Closed))),
                    ),
            )
            .child(div().font_weight(FontWeight::SEMIBOLD).child(t(cx, "settings-identities")))
            .child(div().text_sm().text_color(muted).child(t(cx, "settings-identities-hint")))
            .children(loading)
            .children(rows)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(
                        Input::new(&self.new_email).id("new-identity-email").aria_label(t(cx, "settings-new-identity")),
                    ))
                    .child(
                        Button::new("add-identity")
                            .label(t(cx, "settings-add-identity"))
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, window, cx| this.add_identity(window, cx))),
                    ),
            )
            .children(error)
            .child(div().pt_4().child(self.render_mcp(cx)))
            .child(div().pt_4().child(remove))
    }
}

/// Where `kastell-mcp` is: next to the running Kastell program.
pub fn mcp_program() -> std::path::PathBuf {
    let name = if cfg!(windows) { "kastell-mcp.exe" } else { "kastell-mcp" };
    std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join(name))).unwrap_or_else(|| name.into())
}

/// The entry for an assistant's MCP configuration, for example Claude
/// Desktop's `claude_desktop_config.json`.
pub fn mcp_config() -> String {
    let config = serde_json::json!({
        "mcpServers": { "kastell": { "command": mcp_program().to_string_lossy() } }
    });
    serde_json::to_string_pretty(&config).expect("JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_points_to_the_mcp_program() {
        let config: serde_json::Value = serde_json::from_str(&mcp_config()).unwrap();
        let command = config["mcpServers"]["kastell"]["command"].as_str().unwrap();
        assert!(std::path::Path::new(command).file_stem().is_some_and(|s| s == "kastell-mcp"), "{command}");
        assert_eq!(std::path::Path::new(command).parent(), std::env::current_exe().unwrap().parent());
    }
}
