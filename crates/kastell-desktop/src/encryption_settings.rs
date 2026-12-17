//! The OpenPGP settings of an account: the own key (create, import,
//! back up, remove) and the public keys of correspondents.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, PathPromptOptions, Render,
    Role, SharedString, Styled, TestSupportExt, Window, div, prelude::*,
};
use kastell_core::account::Account;
use kastell_core::crypto::keys::Source;
use kastell_core::crypto::openpgp::Certificate;

use crate::account_settings::settings_card;
use crate::i18n::{t, t_args};
use crate::reader::format_fingerprint;
use crate::state::AppState;

/// What the page reports after an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Done(SharedString),
    Failed(SharedString),
}

pub struct EncryptionView {
    account: Account,
    key: Option<Certificate>,
    certificates: Vec<(Certificate, Source)>,
    busy: bool,
    confirm_remove: bool,
    notice: Option<Notice>,
    /// The passphrase of a key backup to import.
    import_passphrase: Entity<InputState>,
    /// The passphrase that will lock an exported backup.
    backup_passphrase: Entity<InputState>,
}

impl EncryptionView {
    pub fn new(account: Account, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let import_passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));
        let backup_passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));
        let mut this = Self {
            account,
            key: None,
            certificates: Vec::new(),
            busy: false,
            confirm_remove: false,
            notice: None,
            import_passphrase,
            backup_passphrase,
        };
        this.reload(cx);
        this
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        self.key = core.openpgp_key(self.account.id).unwrap_or_default();
        let own = self.key.as_ref().map(Certificate::fingerprint);
        self.certificates = core
            .certificates_with_source()
            .unwrap_or_default()
            .into_iter()
            .filter(|(certificate, _)| Some(certificate.fingerprint()) != own)
            .collect();
        cx.notify();
    }

    pub fn key(&self) -> Option<&Certificate> {
        self.key.as_ref()
    }

    pub fn certificates(&self) -> &[(Certificate, Source)] {
        &self.certificates
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    fn finish(&mut self, result: kastell_core::Result<SharedString>, cx: &mut Context<Self>) {
        self.busy = false;
        self.notice = Some(match result {
            Ok(done) => Notice::Done(done),
            Err(error) => Notice::Failed(t_args(cx, "error-generic", &[("details", &error.to_string())])),
        });
        self.reload(cx);
    }

    /// Creates a new key for the account. Takes a moment, so it runs in the
    /// background.
    pub fn create_key(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.notice = None;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.create_openpgp_key(&account) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let result = result.map(|_| t(cx, "crypto-key-created"));
                this.finish(result, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn pick(&mut self, multiple: bool, cx: &mut Context<Self>, then: fn(&mut Self, Vec<PathBuf>, &mut Context<Self>)) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple,
            prompt: Some(t(cx, "crypto-choose-file")),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update(cx, |this, cx| then(this, paths, cx)).ok();
            }
        })
        .detach();
    }

    fn save_as(&mut self, name: String, cx: &mut Context<Self>, then: fn(&mut Self, PathBuf, &mut Context<Self>)) {
        let folder = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
        let chosen = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = chosen.await {
                this.update(cx, |this, cx| then(this, path, cx)).ok();
            }
        })
        .detach();
    }

    fn file_name(&self, suffix: &str) -> String {
        let email = self.account.email.to_string().replace('@', "-at-");
        crate::mail_view::safe_file_name(&format!("{email}-{suffix}.asc"))
    }

    /// Imports a key backup from a file, unlocked with the passphrase field.
    pub fn import_key_from(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let passphrase = self.import_passphrase.read(cx).value().to_string();
        let core = cx.global::<AppState>().core.clone();
        let result = std::fs::read(&path)
            .map_err(kastell_core::Error::from)
            .and_then(|data| core.import_openpgp_key(self.account.id, &data, &passphrase))
            .map(|_| t(cx, "crypto-key-imported"));
        self.finish(result, cx);
    }

    /// Writes the own public key to a file, to hand it to others.
    pub fn export_public_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(key) = &self.key else { return };
        let result = key
            .armored()
            .and_then(|armored| std::fs::write(&path, armored).map_err(Into::into))
            .map(|()| t_args(cx, "crypto-exported", &[("path", &path.display().to_string())]));
        self.finish(result, cx);
    }

    /// Writes a backup of the own secret key, locked with the passphrase field.
    pub fn export_backup_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let passphrase = self.backup_passphrase.read(cx).value().to_string();
        let core = cx.global::<AppState>().core.clone();
        let result = core
            .export_openpgp_key(self.account.id, &passphrase)
            .and_then(|armored| std::fs::write(&path, armored).map_err(Into::into))
            .map(|()| t_args(cx, "crypto-exported", &[("path", &path.display().to_string())]));
        self.finish(result, cx);
    }

    /// Imports public keys of correspondents from files.
    pub fn import_certificates_from(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        let mut count = 0usize;
        let mut result = Ok(());
        for path in paths {
            match std::fs::read(&path)
                .map_err(kastell_core::Error::from)
                .and_then(|data| core.import_certificates(&data))
            {
                Ok(imported) => count += imported.len(),
                Err(error) => result = Err(error),
            }
        }
        let result = result.map(|()| t_args(cx, "crypto-certificates-imported", &[("count", &count.to_string())]));
        self.finish(result, cx);
    }

    pub fn remove_certificate(&mut self, fingerprint: &str, cx: &mut Context<Self>) {
        let result = cx.global::<AppState>().core.remove_certificate(fingerprint).map(|()| t(cx, "crypto-removed"));
        self.finish(result, cx);
    }

    /// Removes the own key after a second click.
    pub fn remove_key(&mut self, cx: &mut Context<Self>) {
        let Some(key) = &self.key else { return };
        if !self.confirm_remove {
            self.confirm_remove = true;
            cx.notify();
            return;
        }
        self.confirm_remove = false;
        let fingerprint = key.fingerprint();
        let result = cx
            .global::<AppState>()
            .core
            .remove_openpgp_key(self.account.id, &fingerprint)
            .map(|()| t(cx, "crypto-removed"));
        self.finish(result, cx);
    }

    fn render_key(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let busy = self.busy;
        let field = |id: &'static str, key: &str, input: &Entity<InputState>, cx: &App| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, key)))
                .child(Input::new(input).id(id).aria_label(t(cx, key)))
        };
        let content = match &self.key {
            None => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, "crypto-no-key")))
                .child(
                    div().flex().gap_2().child(
                        Button::new("crypto-create-key")
                            .primary()
                            .icon(Icon::new(IconName::KeyRound))
                            .label(t(cx, "crypto-create-key"))
                            .loading(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.create_key(cx))),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap_2()
                        .child(field(
                            "crypto-import-passphrase",
                            "crypto-import-passphrase",
                            &self.import_passphrase,
                            cx,
                        ))
                        .child(
                            Button::new("crypto-import-key").label(t(cx, "crypto-import-key")).disabled(busy).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.pick(false, cx, |this, mut paths, cx| {
                                        if let Some(path) = paths.pop() {
                                            this.import_key_from(path, cx);
                                        }
                                    })
                                }),
                            ),
                        ),
                )
                .into_any_element(),
            Some(key) => {
                let fingerprint = format_fingerprint(&key.fingerprint());
                let user_ids = key.user_ids().join(", ");
                let remove_label =
                    t(cx, if self.confirm_remove { "crypto-remove-confirm" } else { "crypto-remove-key" });
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(Icon::new(IconName::KeyRound).text_color(theme.success))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(div().font_weight(FontWeight::MEDIUM).truncate().child(user_ids))
                                    .child(
                                        div()
                                            .id("crypto-fingerprint")
                                            .test_support()
                                            .role(Role::Code)
                                            .aria_label(SharedString::from(fingerprint.clone()))
                                            .font_family("monospace")
                                            .text_sm()
                                            .text_color(theme.muted_foreground)
                                            .child(fingerprint),
                                    ),
                            ),
                    )
                    .child(div().flex().flex_wrap().gap_2().child(
                        Button::new("crypto-export-public").label(t(cx, "crypto-export-public")).on_click(cx.listener(
                            |this, _, _, cx| {
                                let name = this.file_name("public");
                                this.save_as(name, cx, Self::export_public_to);
                            },
                        )),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_2()
                            .child(field(
                                "crypto-backup-passphrase",
                                "crypto-backup-passphrase",
                                &self.backup_passphrase,
                                cx,
                            ))
                            .child(Button::new("crypto-export-backup").label(t(cx, "crypto-export-backup")).on_click(
                                cx.listener(|this, _, _, cx| {
                                    let name = this.file_name("secret");
                                    this.save_as(name, cx, Self::export_backup_to);
                                }),
                            )),
                    )
                    .child(
                        div().child(
                            Button::new("crypto-remove-key")
                                .danger()
                                .small()
                                .label(remove_label)
                                .on_click(cx.listener(|this, _, _, cx| this.remove_key(cx))),
                        ),
                    )
                    .into_any_element()
            }
        };
        settings_card("crypto-key", t(cx, "crypto-key-card"), Some(t(cx, "crypto-key-intro")), content, cx)
            .into_any_element()
    }

    fn render_certificates(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let rows: Vec<AnyElement> = self
            .certificates
            .iter()
            .enumerate()
            .map(|(i, (certificate, source))| {
                let fingerprint = certificate.fingerprint();
                let label = certificate.user_ids().join(", ");
                let source =
                    t_args(cx, "crypto-source", &[("source", &t(cx, &format!("crypto-source-{}", source.as_str())))]);
                let remove_fingerprint = fingerprint.clone();
                div()
                    .id(SharedString::from(format!("certificate-{i}")))
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(SharedString::from(label.clone()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(div().truncate().child(label))
                            .child(
                                div()
                                    .font_family("monospace")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format_fingerprint(&fingerprint)),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(source)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("certificate-remove-{i}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Trash))
                            .tooltip(t(cx, "crypto-remove-certificate"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_certificate(&remove_fingerprint, cx)),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        let empty = rows
            .is_empty()
            .then(|| div().text_sm().text_color(theme.muted_foreground).child(t(cx, "crypto-no-certificates")));
        let content = div().flex().flex_col().gap_3().children(empty).children(rows).child(
            div().child(
                Button::new("crypto-import-certificates")
                    .icon(Icon::new(IconName::Plus))
                    .label(t(cx, "crypto-import-certificates"))
                    .on_click(cx.listener(|this, _, _, cx| this.pick(true, cx, Self::import_certificates_from))),
            ),
        );
        settings_card(
            "crypto-certificates",
            t(cx, "crypto-certificates-card"),
            Some(t(cx, "crypto-certificates-intro")),
            content,
            cx,
        )
        .into_any_element()
    }
}

impl Render for EncryptionView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let notice = self.notice.clone().map(|notice| {
            let (text, danger) = match notice {
                Notice::Done(text) => (text, false),
                Notice::Failed(text) => (text, true),
            };
            div()
                .id("crypto-notice")
                .role(if danger { Role::Alert } else { Role::Status })
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(if danger { theme.danger } else { theme.muted_foreground })
                .child(text)
        });
        div().flex().flex_col().gap_6().children(notice).child(self.render_key(cx)).child(self.render_certificates(cx))
    }
}
