//! The encryption settings of an account: the own OpenPGP key (create,
//! import, back up, remove), the public keys of correspondents, and the
//! same for S/MIME (certificate from a .p12 file, certificates of others,
//! CAs to trust), and letting the server store incoming mail encrypted
//! with the own key.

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
use kastell_core::crypto::smime::SmimeCertificate;
use kastell_core::jmap::StorageEncryption;
use kastell_core::service::StorageKey;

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
    smime: Option<SmimeCertificate>,
    /// S/MIME certificates of others and trusted CAs (the flag).
    smime_certificates: Vec<(SmimeCertificate, Source, bool)>,
    confirm_remove_smime: bool,
    /// The password of a .p12 file to import.
    smime_password: Entity<InputState>,
    /// Whether the server stores mail encrypted; `None` until it answered.
    storage: Option<StorageEncryption>,
    /// The key chosen for storage encryption, waiting for confirmation.
    confirm_storage: Option<StorageKey>,
    storage_busy: bool,
    /// A key was just made or imported while the server stores mail
    /// unencrypted: the card suggests using it.
    suggest_storage: bool,
}

impl EncryptionView {
    pub fn new(account: Account, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let import_passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));
        let backup_passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));
        let smime_password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let mut this = Self {
            account,
            key: None,
            certificates: Vec::new(),
            busy: false,
            confirm_remove: false,
            notice: None,
            import_passphrase,
            backup_passphrase,
            smime: None,
            smime_certificates: Vec::new(),
            confirm_remove_smime: false,
            smime_password,
            storage: None,
            confirm_storage: None,
            storage_busy: false,
            suggest_storage: false,
        };
        this.reload(cx);
        this.load_storage(cx);
        this
    }

    pub fn storage(&self) -> Option<&StorageEncryption> {
        self.storage.as_ref()
    }

    pub fn is_storage_busy(&self) -> bool {
        self.storage_busy
    }

    /// Asks the server whether it stores the account's mail encrypted.
    fn load_storage(&mut self, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.storage_encryption(&account).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.storage_busy = false;
                match result {
                    Ok(storage) => this.storage = Some(storage),
                    Err(error) => {
                        tracing::warn!(%error, "could not read the storage encryption");
                        this.storage = Some(StorageEncryption::Unsupported);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Lets the server encrypt stored mail with the own key, after a
    /// second click: without the secret key that mail is lost.
    pub fn enable_storage(&mut self, key: StorageKey, cx: &mut Context<Self>) {
        if self.confirm_storage != Some(key) {
            self.confirm_storage = Some(key);
            cx.notify();
            return;
        }
        self.confirm_storage = None;
        self.suggest_storage = false;
        self.change_storage(Some(key), cx);
    }

    pub fn disable_storage(&mut self, cx: &mut Context<Self>) {
        self.change_storage(None, cx);
    }

    /// Turns encryption at rest on again with the key Kastell used, after
    /// the server turned it off.
    pub fn restore_storage(&mut self, cx: &mut Context<Self>) {
        let Ok(Some(key)) = cx.global::<AppState>().core.storage_key(&self.account) else { return };
        self.change_storage(Some(key), cx);
    }

    fn change_storage(&mut self, key: Option<StorageKey>, cx: &mut Context<Self>) {
        if self.storage_busy {
            return;
        }
        self.storage_busy = true;
        self.notice = None;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move {
            match key {
                Some(key) => core.enable_storage_encryption(&account, key).await,
                None => core.disable_storage_encryption(&account).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let done = if key.is_some() { "storage-enabled" } else { "storage-disabled" };
                if let Err(error) = &result {
                    this.storage_busy = false;
                    this.notice = Some(Notice::Failed(t_args(cx, "error-generic", &[("details", &error.to_string())])));
                } else {
                    this.notice = Some(Notice::Done(t(cx, done)));
                    this.load_storage(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let had_key = self.key.is_some() || self.smime.is_some();
        let core = cx.global::<AppState>().core.clone();
        self.key = core.openpgp_key(self.account.id).unwrap_or_default();
        let own = self.key.as_ref().map(Certificate::fingerprint);
        self.certificates = core
            .certificates_with_source()
            .unwrap_or_default()
            .into_iter()
            .filter(|(certificate, _)| Some(certificate.fingerprint()) != own)
            .collect();
        self.smime = core.smime_identity(self.account.id).unwrap_or_default();
        let own = self.smime.as_ref().map(SmimeCertificate::fingerprint);
        self.smime_certificates = core
            .smime_certificates()
            .unwrap_or_default()
            .into_iter()
            .filter(|(certificate, source, _)| *source != Source::Own && Some(certificate.fingerprint()) != own)
            .collect();
        if !had_key && (self.key.is_some() || self.smime.is_some()) {
            self.suggest_storage = matches!(self.storage, Some(StorageEncryption::Disabled));
        }
        cx.notify();
    }

    pub fn suggests_storage(&self) -> bool {
        self.suggest_storage
    }

    pub fn smime(&self) -> Option<&SmimeCertificate> {
        self.smime.as_ref()
    }

    pub fn smime_certificates(&self) -> &[(SmimeCertificate, Source, bool)] {
        &self.smime_certificates
    }

    /// Imports the S/MIME certificate and key from a .p12 file, unlocked
    /// with the password field.
    pub fn import_smime_from(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let password = self.smime_password.read(cx).value().to_string();
        let core = cx.global::<AppState>().core.clone();
        let result = std::fs::read(&path)
            .map_err(kastell_core::Error::from)
            .and_then(|data| core.import_smime_identity(self.account.id, &data, &password))
            .map(|_| t(cx, "smime-imported"));
        self.finish(result, cx);
    }

    /// Removes the own S/MIME certificate and key after a second click.
    pub fn remove_smime(&mut self, cx: &mut Context<Self>) {
        let Some(certificate) = &self.smime else { return };
        if !self.confirm_remove_smime {
            self.confirm_remove_smime = true;
            cx.notify();
            return;
        }
        self.confirm_remove_smime = false;
        let fingerprint = certificate.fingerprint();
        let result = cx.global::<AppState>().core.remove_smime_identity(&fingerprint).map(|()| t(cx, "crypto-removed"));
        self.finish(result, cx);
    }

    /// Imports certificates of others, or CAs to trust, from files.
    pub fn import_smime_certificates_from(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        let mut count = 0usize;
        let mut result = Ok(());
        for path in paths {
            match std::fs::read(&path)
                .map_err(kastell_core::Error::from)
                .and_then(|data| core.import_smime_certificates(&data))
            {
                Ok(imported) => count += imported.len(),
                Err(error) => result = Err(error),
            }
        }
        let result = result.map(|()| t_args(cx, "crypto-certificates-imported", &[("count", &count.to_string())]));
        self.finish(result, cx);
    }

    pub fn remove_smime_certificate(&mut self, fingerprint: &str, cx: &mut Context<Self>) {
        let result =
            cx.global::<AppState>().core.remove_smime_certificate(fingerprint).map(|()| t(cx, "crypto-removed"));
        self.finish(result, cx);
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

impl EncryptionView {
    fn render_smime(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let language = cx.global::<crate::i18n::I18n>().language().to_owned();
        let content = match &self.smime {
            None => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, "smime-none")))
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, "smime-password")))
                                .child(
                                    Input::new(&self.smime_password)
                                        .id("smime-password")
                                        .aria_label(t(cx, "smime-password")),
                                ),
                        )
                        .child(Button::new("smime-import").label(t(cx, "smime-import")).disabled(self.busy).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.pick(false, cx, |this, mut paths, cx| {
                                    if let Some(path) = paths.pop() {
                                        this.import_smime_from(path, cx);
                                    }
                                })
                            }),
                        )),
                )
                .into_any_element(),
            Some(certificate) => {
                let expires = jiff::Timestamp::from_second(certificate.not_after())
                    .map(|ts| {
                        crate::calendar_view::format_date(
                            ts.to_zoned_datetime(jiff::tz::TimeZone::UTC).date(),
                            &language,
                        )
                    })
                    .unwrap_or_default();
                let details =
                    t_args(cx, "smime-details", &[("issuer", &certificate.issuer_name()), ("expires", &expires)]);
                let fingerprint = format_fingerprint(&certificate.fingerprint());
                let remove_label =
                    t(cx, if self.confirm_remove_smime { "crypto-remove-confirm" } else { "smime-remove" });
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(Icon::new(IconName::ShieldCheck).text_color(theme.success))
                            .child(
                                div()
                                    .id("smime-subject")
                                    .test_support()
                                    .aria_label(SharedString::from(certificate.emails().join(", ")))
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(div().font_weight(FontWeight::MEDIUM).truncate().child(format!(
                                        "{} <{}>",
                                        certificate.name(),
                                        certificate.emails().join(", ")
                                    )))
                                    .child(div().text_sm().text_color(theme.muted_foreground).child(details))
                                    .child(
                                        div()
                                            .font_family("monospace")
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(fingerprint),
                                    ),
                            ),
                    )
                    .child(
                        div().child(
                            Button::new("smime-remove")
                                .danger()
                                .small()
                                .label(remove_label)
                                .on_click(cx.listener(|this, _, _, cx| this.remove_smime(cx))),
                        ),
                    )
                    .into_any_element()
            }
        };
        settings_card("smime-identity", t(cx, "smime-card"), Some(t(cx, "smime-intro")), content, cx).into_any_element()
    }

    fn render_smime_certificates(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let rows: Vec<AnyElement> = self
            .smime_certificates
            .iter()
            .enumerate()
            .map(|(i, (certificate, source, trusted))| {
                let label = if *trusted {
                    t_args(cx, "smime-trusted-ca", &[("name", &certificate.name())]).to_string()
                } else {
                    format!("{} <{}>", certificate.name(), certificate.emails().join(", "))
                };
                let source =
                    t_args(cx, "crypto-source", &[("source", &t(cx, &format!("crypto-source-{}", source.as_str())))]);
                let issuer = t_args(cx, "smime-issuer", &[("issuer", &certificate.issuer_name())]);
                let fingerprint = certificate.fingerprint();
                div()
                    .id(SharedString::from(format!("smime-certificate-{i}")))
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
                            .child(div().text_xs().text_color(theme.muted_foreground).child(issuer))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(source)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("smime-certificate-remove-{i}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Trash))
                            .tooltip(t(cx, "crypto-remove-certificate"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_smime_certificate(&fingerprint, cx)),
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
                Button::new("smime-import-certificates")
                    .icon(Icon::new(IconName::Plus))
                    .label(t(cx, "smime-import-certificates"))
                    .on_click(cx.listener(|this, _, _, cx| this.pick(true, cx, Self::import_smime_certificates_from))),
            ),
        );
        settings_card(
            "smime-certificates",
            t(cx, "smime-certificates-card"),
            Some(t(cx, "smime-certificates-intro")),
            content,
            cx,
        )
        .into_any_element()
    }
}

impl EncryptionView {
    /// Whether the key the server encrypts with is one Kastell holds.
    fn holds_key(&self, fingerprints: &[String]) -> bool {
        let own =
            [self.key.as_ref().map(Certificate::fingerprint), self.smime.as_ref().map(SmimeCertificate::fingerprint)];
        fingerprints.iter().any(|f| own.iter().flatten().any(|o| o.eq_ignore_ascii_case(f)))
    }

    fn render_storage(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let storage = self.storage.as_ref()?;
        let theme = cx.theme().clone();
        let busy = self.storage_busy;
        let muted = |text: SharedString| div().text_sm().text_color(theme.muted_foreground).child(text);
        let content = match storage {
            StorageEncryption::Unsupported => return None,
            StorageEncryption::Enabled { fingerprints, key_type } => {
                let fingerprint = fingerprints.first().map(|f| format_fingerprint(f)).unwrap_or_default();
                let status = t_args(cx, "storage-on", &[("key", key_type), ("fingerprint", &fingerprint)]);
                let foreign = (!self.holds_key(fingerprints)).then(|| {
                    let text = t(cx, "storage-foreign-key");
                    div()
                        .id("storage-foreign-key")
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
                    .gap_4()
                    .child(
                        div()
                            .id("storage-status")
                            .role(Role::Status)
                            .test_support()
                            .aria_label(status.clone())
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(Icon::new(IconName::Lock).text_color(theme.success))
                            .child(div().text_sm().child(status)),
                    )
                    .children(foreign)
                    .child(muted(t(cx, "storage-off-hint")))
                    .child(
                        div().child(
                            Button::new("storage-disable")
                                .label(t(cx, "storage-disable"))
                                .loading(busy)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.disable_storage(cx))),
                        ),
                    )
                    .into_any_element()
            }
            StorageEncryption::TurnedOff => {
                let text = t(cx, "storage-turned-off");
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .id("storage-turned-off")
                            .role(Role::Alert)
                            .test_support()
                            .aria_label(text.clone())
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_sm()
                            .text_color(theme.danger)
                            .child(Icon::new(IconName::TriangleAlert))
                            .child(text),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("storage-restore")
                                    .primary()
                                    .icon(Icon::new(IconName::Lock))
                                    .label(t(cx, "storage-restore"))
                                    .loading(busy)
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.restore_storage(cx))),
                            )
                            .child(
                                Button::new("storage-leave-off")
                                    .ghost()
                                    .label(t(cx, "storage-leave-off"))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.disable_storage(cx))),
                            ),
                    )
                    .into_any_element()
            }
            StorageEncryption::Disabled => {
                let mut choices: Vec<(StorageKey, &'static str)> = Vec::new();
                if self.key.is_some() {
                    choices.push((StorageKey::OpenPgp, "storage-enable-openpgp"));
                }
                if self.smime.is_some() {
                    choices.push((StorageKey::Smime, "storage-enable-smime"));
                }
                let body = if let Some(key) = self.confirm_storage {
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .id("storage-confirm-text")
                                .role(Role::Alert)
                                .test_support()
                                .aria_label(t(cx, "storage-confirm-text"))
                                .text_sm()
                                .child(t(cx, "storage-confirm-text")),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("storage-confirm")
                                        .primary()
                                        .label(t(cx, "storage-confirm"))
                                        .loading(busy)
                                        .disabled(busy)
                                        .on_click(cx.listener(move |this, _, _, cx| this.enable_storage(key, cx))),
                                )
                                .child(
                                    Button::new("storage-cancel").ghost().label(t(cx, "add-account-cancel")).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.confirm_storage = None;
                                            cx.notify();
                                        }),
                                    ),
                                ),
                        )
                        .into_any_element()
                } else if choices.is_empty() {
                    muted(t(cx, "storage-needs-key")).into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(choices.into_iter().map(|(key, id)| {
                            Button::new(id)
                                .icon(Icon::new(IconName::Lock))
                                .label(t(cx, id))
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| this.enable_storage(key, cx)))
                        }))
                        .into_any_element()
                };
                let suggestion = self.suggest_storage.then(|| {
                    let text = t(cx, "storage-suggest");
                    div()
                        .id("storage-suggest")
                        .role(Role::Status)
                        .test_support()
                        .aria_label(text.clone())
                        .flex()
                        .items_center()
                        .gap_3()
                        .p_3()
                        .rounded(theme.radius)
                        .bg(theme.secondary)
                        .text_sm()
                        .child(Icon::new(IconName::Lock).text_color(theme.primary))
                        .child(text)
                });
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .children(suggestion)
                    .child(muted(t(cx, "storage-caveats")))
                    .child(body)
                    .into_any_element()
            }
        };
        Some(
            settings_card(
                "storage-encryption",
                t(cx, "storage-encryption-card"),
                Some(t(cx, "storage-intro")),
                content,
                cx,
            )
            .into_any_element(),
        )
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
        div()
            .flex()
            .flex_col()
            .gap_6()
            .children(notice)
            .child(self.render_key(cx))
            .child(self.render_certificates(cx))
            .child(self.render_smime(cx))
            .child(self.render_smime_certificates(cx))
            .children(self.render_storage(cx))
    }
}
