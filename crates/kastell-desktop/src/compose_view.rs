//! Writing a message: new, reply, reply all, forward, or a saved draft.
//!
//! Drafts are saved a few seconds after the last change: on this device
//! first and then on the server. Leaving the pane, however that happens,
//! saves the draft too.
//! Sending holds the message back for [`UNDO_SECS`] seconds, on the server
//! or in Kastell, so that the main window can offer "Undo".

mod dropping;

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable, Icon, Selectable, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, ExternalPaths, Focusable, IntoElement, ParentElement,
    PathPromptOptions, Render, Role, SharedString, Styled, Subscription, Task, TestSupportExt, Window, div, prelude::*,
    px,
};
use jiff::tz::TimeZone;
use kastell_core::account::Account;
use kastell_core::compose::{Attachment, Draft, QuoteTexts};
use kastell_core::mailto::MailtoLink;
use kastell_core::model::{Address, Email, FileNode, Identity, SentMessage, format_addresses};
use kastell_core::service::KeptDraft;

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys;
use crate::format;
use crate::i18n::{I18n, t, t_args};
use crate::mail_view::BAR_HEIGHT;
use crate::recipient_field::{RecipientField, RecipientsChanged};
use crate::rich_text::{RichTextEditor, RichTextEvent};
use crate::state::{AppState, CoreTask};
use crate::text_size::sized;
use crate::{toast, undelivered};

pub use dropping::DropChoice;

/// Seconds a sent message is held back, during which it can be undone.
pub const UNDO_SECS: u32 = 10;

/// How long after the last change a draft is saved.
pub const AUTOSAVE_DELAY: Duration = Duration::from_secs(3);

/// How long after the last change the recipients' keys are looked up.
pub const KEY_CHECK_DELAY: Duration = Duration::from_millis(300);

/// How long after a failed save Kastell tries again.
const RETRY_DELAY: Duration = Duration::from_secs(30);

/// What the window starts from.
#[derive(Debug, Clone)]
pub enum ComposeMode {
    New,
    /// A new message to these recipients, for example from a contact.
    To(Vec<Address>),
    /// What a `mailto:` link asks to write.
    Mailto(MailtoLink),
    Reply {
        original: Box<Email>,
        all: bool,
    },
    /// The files are those of an opened (encrypted) message, which are on no
    /// server.
    Forward(Box<Email>, Vec<Attachment>),
    /// Continue a draft saved on the server, with files like a forward.
    SavedDraft(Box<Email>, Vec<Attachment>),
    /// Back from "Undo send": the message as it was sent.
    Restore(Box<Draft>),
    /// A draft that only this device has in its latest version.
    Kept(Box<KeptDraft>),
}

#[derive(Debug, Clone)]
pub enum ComposeEvent {
    Sent {
        account: Box<Account>,
        sent: SentMessage,
    },
    /// The message was not sent. The pane says why and has it still.
    NotSent,
    Closed,
    /// Pick files from the account's file storage to attach.
    PickFiles,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Loading,
    Editing,
    Sending,
    Done,
}

pub struct ComposeView {
    account: Account,
    mode: Option<ComposeMode>,
    identities: Vec<Identity>,
    /// Everything that is not in an input field: sender, threading headers,
    /// attachments and the id of the saved copy.
    draft: Draft,
    /// What the core knows the draft by.
    key: String,
    status: Status,
    error: Option<SharedString>,
    show_cc: bool,
    uploading: usize,
    embed_question: Option<dropping::EmbedQuestion>,
    saving: bool,
    saved: bool,
    /// The last save reached only this device.
    only_here: bool,
    /// Why the last save did not even reach this device.
    save_error: Option<SharedString>,
    /// The pane was left; it stays until its attachments are uploaded.
    leaving: bool,
    /// Bumped on every change, so a save knows whether it is still current.
    revision: u64,
    autosave: Option<Task<()>>,
    /// How to protect the message, until the keys of the account are read.
    protection: Option<Protection>,
    /// Whether the account has an OpenPGP key to sign and decrypt with.
    has_pgp: bool,
    /// Whether the account has an S/MIME certificate with its key.
    has_smime: bool,
    /// Whether the account keeps files on the server to attach from.
    files: bool,
    /// Recipients without a public key, while encryption is on.
    missing_keys: Vec<String>,
    /// Looks for missing keys once nothing was typed for a moment.
    key_check: Option<Task<()>>,
    /// Whether keys are being looked up on the web right now.
    finding_keys: bool,
    to: Entity<RecipientField>,
    cc: Entity<RecipientField>,
    bcc: Entity<RecipientField>,
    subject: Entity<InputState>,
    body: Entity<RichTextEditor>,
    _subscriptions: Vec<Subscription>,
}

/// What decides how a message is protected at first.
struct Protection {
    /// The draft has it already.
    restored: bool,
    answers_smime: bool,
    answers_encrypted: bool,
}

impl EventEmitter<ComposeEvent> for ComposeView {}

impl ComposeView {
    pub fn new(account: Account, mode: ComposeMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let to = cx.new(|cx| RecipientField::new("compose-to", "compose-to", window, cx));
        let cc = cx.new(|cx| RecipientField::new("compose-cc", "compose-cc", window, cx));
        let bcc = cx.new(|cx| RecipientField::new("compose-bcc", "compose-bcc", window, cx));
        let subject = cx.new(|cx| InputState::new(window, cx));
        let body = cx.new(|cx| RichTextEditor::new("compose-body-text", "compose-body", window, cx));
        let mut subscriptions: Vec<Subscription> = [&to, &cc, &bcc]
            .into_iter()
            .map(|field| cx.subscribe(field, |this, _, _: &RecipientsChanged, cx| this.changed(cx)))
            .collect();
        subscriptions.push(cx.subscribe(&subject, |this, _, event: &InputEvent, cx| this.on_input(event, cx)));
        subscriptions.push(cx.subscribe(&body, |this, _, _: &RichTextEvent, cx| this.changed(cx)));
        subscriptions.push(cx.observe_self(|this, cx| this.show_status(cx)));
        let core = cx.global::<AppState>().core.clone();
        let key = match &mode {
            ComposeMode::Kept(kept) => kept.key.clone(),
            _ => uuid::Uuid::new_v4().to_string(),
        };
        core.begin_draft(&key);
        // However the pane goes, the draft must not count as open for good.
        cx.on_release(|this, cx| cx.global::<AppState>().core.leave_draft(&this.key)).detach();
        let mut this = Self {
            account,
            key,
            mode: Some(mode),
            identities: Vec::new(),
            draft: Draft::default(),
            status: Status::Loading,
            error: None,
            show_cc: false,
            uploading: 0,
            embed_question: None,
            saving: false,
            saved: false,
            only_here: false,
            save_error: None,
            leaving: false,
            revision: 0,
            autosave: None,
            protection: None,
            has_pgp: false,
            has_smime: false,
            files: false,
            missing_keys: Vec::new(),
            key_check: None,
            finding_keys: false,
            to,
            cc,
            bcc,
            subject,
            body,
            _subscriptions: subscriptions,
        };
        this.show_status(cx);
        this.load_identities(window, cx);
        this
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    pub fn identities(&self) -> &[Identity] {
        &self.identities
    }

    /// The editor with the text.
    pub fn body(&self) -> &Entity<RichTextEditor> {
        &self.body
    }

    /// What went wrong last, as the pane shows it.
    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }

    /// The message as currently entered. Invalid addresses are left out.
    pub fn current_draft(&self, cx: &App) -> Draft {
        let body = self.body.read(cx);
        Draft {
            to: self.to.read(cx).addresses(cx),
            cc: self.cc.read(cx).addresses(cx),
            bcc: self.bcc.read(cx).addresses(cx),
            subject: self.subject.read(cx).value().to_string(),
            body: body.text(),
            // Plain text goes as plain text; formatting makes it HTML mail.
            html: (!body.is_plain()).then(|| body.html()),
            attachments: self.current_attachments(cx),
            ..self.draft.clone()
        }
    }

    fn load_identities(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let account = self.account.clone();
        cx.core_task_in(
            window,
            move |core| async move { core.sender_identities(&account).await },
            move |this, result, window, cx| {
                match result {
                    Ok(identities) if !identities.is_empty() => {
                        this.identities = identities;
                        this.start(window, cx);
                    }
                    Ok(_) => this.error = Some(t(cx, "error-no-identity")),
                    Err(error) => this.error = Some(toast::load_failed(&error, cx)),
                }
                cx.notify();
            },
        );
    }

    /// Builds the draft once the identities are known and fills the fields.
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let own = self.account.email.to_string().to_ascii_lowercase();
        let identity =
            self.identities.iter().find(|i| i.email.to_ascii_lowercase() == own).unwrap_or(&self.identities[0]).clone();
        let i18n = cx.global::<I18n>();
        let texts = QuoteTexts {
            reply_header: i18n.t_args("compose-reply-header", &[("date", "{date}"), ("name", "{name}")]),
            forward_header: i18n.t("compose-forward-header"),
        };
        let language = i18n.language();
        let core = cx.global::<AppState>().core.clone();
        let answers_smime = matches!(
            &self.mode,
            Some(ComposeMode::Reply { original, .. } | ComposeMode::Forward(original, _))
                if original.has_keyword(crate::reader::SMIME)
        );
        let answers_encrypted = matches!(
            &self.mode,
            Some(ComposeMode::Reply { original, .. } | ComposeMode::Forward(original, _))
                if original.has_keyword(crate::reader::DECRYPTED)
        );
        let mut draft = match self.mode.take().unwrap_or(ComposeMode::New) {
            ComposeMode::New => Draft::new(&identity),
            ComposeMode::To(recipients) => Draft { to: recipients, ..Draft::new(&identity) },
            ComposeMode::Mailto(link) => {
                let mut draft = Draft::new(&identity);
                // The link's text goes above the signature.
                draft.prepend_text(&link.body);
                Draft { to: link.to, cc: link.cc, bcc: link.bcc, subject: link.subject, ..draft }
            }
            ComposeMode::Reply { original, all } => {
                let date = format::long_date(&original.received_at, language, &TimeZone::system());
                Draft::reply(&original, &identity, all, &texts, &date)
            }
            ComposeMode::Forward(original, files) => {
                let mut draft = Draft::forward(&original, &identity, &texts);
                draft.take_files(files);
                draft
            }
            ComposeMode::SavedDraft(email, files) => {
                let mut draft = Draft::from_saved(&email, &self.identities).unwrap_or_else(|| Draft::new(&identity));
                draft.take_files(files);
                draft
            }
            ComposeMode::Restore(draft) => *draft,
            ComposeMode::Kept(kept) => {
                // The server does not have it like this yet.
                self.revision = 1;
                self.only_here = true;
                match core.reopen_draft(&self.key) {
                    Ok(Some(draft)) => draft,
                    Ok(None) => kept.draft,
                    Err(error) => {
                        tracing::warn!(%error, "could not read the draft again");
                        kept.draft
                    }
                }
            }
        };
        core.share_files(&self.account, &mut draft);
        let restored = draft.saved_as.is_some() || draft.sign || draft.encrypt;
        self.show_cc = !draft.cc.is_empty() || !draft.bcc.is_empty();
        for (field, addresses) in [(&self.to, &draft.to), (&self.cc, &draft.cc), (&self.bcc, &draft.bcc)] {
            field.update(cx, |field, cx| field.fill(addresses, cx));
        }
        self.subject.update(cx, |state, cx| state.set_value(draft.subject.clone(), window, cx));
        self.body.update(cx, |editor, cx| match &draft.html {
            Some(html) => editor.set_html_with(html, &Self::embeddable(&draft.attachments), cx),
            None => editor.set_text(&draft.body, cx),
        });
        self.draft = draft;
        self.show_images(cx);
        self.protection = Some(Protection { restored, answers_smime, answers_encrypted });
        self.choose_protection(cx);
        self.status = Status::Editing;
        let focus = if self.draft.to.is_empty() { self.to.focus_handle(cx) } else { self.body.focus_handle(cx) };
        window.focus(&focus, cx);
    }

    /// Reads which keys the account has and protects the message as fits.
    /// Returns whether that worked: until then the message is not sent, since
    /// it might have to be encrypted. The pane says what is wrong.
    fn choose_protection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(protection) = &self.protection else { return true };
        let core = &cx.global::<AppState>().core;
        let keys = core.openpgp_key(self.account.id).and_then(|pgp| Ok((pgp, core.smime_identity(self.account.id)?)));
        let (pgp, smime) = match keys {
            Ok(keys) => keys,
            Err(error) => {
                tracing::warn!(%error, "could not read the keys of the account");
                self.error = Some(t_args(cx, "compose-keys-unread", &[("details", &toast::error_text(&error, cx))]));
                cx.notify();
                return false;
            }
        };
        (self.has_pgp, self.has_smime) = (pgp.is_some(), smime.is_some());
        if !protection.restored {
            // S/MIME when that is all the account has, or the original used it.
            self.draft.smime = self.has_smime && (!self.has_pgp || protection.answers_smime);
        }
        if protection.answers_encrypted && self.has_key() {
            // An encrypted message is answered encrypted.
            self.draft.sign = true;
            self.draft.encrypt = true;
        }
        self.protection = None;
        true
    }

    fn on_input(&mut self, event: &InputEvent, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::Change) {
            self.changed(cx);
        }
    }

    /// Notes a change and saves the draft after [`AUTOSAVE_DELAY`].
    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.status != Status::Editing {
            return;
        }
        self.check_keys_later(cx);
        self.revision += 1;
        self.saved = false;
        self.save_after(AUTOSAVE_DELAY, cx);
        cx.notify();
    }

    /// Whether something is typed that the server does not have.
    fn is_unsaved(&self) -> bool {
        self.status == Status::Editing && !self.saved && self.revision > 0
    }

    /// Whether the user wrote or attached anything since the pane opened.
    pub fn is_changed(&self) -> bool {
        self.status == Status::Editing && (self.revision > 0 || self.uploading > 0 || self.is_asking())
    }

    /// Saves the draft now, here and on the server, unless a save is running.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.status != Status::Editing || self.saving {
            return;
        }
        self.autosave = None;
        self.saving = true;
        let revision = self.revision;
        let draft = self.current_draft(cx);
        let (account, key) = (self.account.clone(), self.key.clone());
        cx.core_task(
            move |core| async move {
                core.keep_draft(&account, &key, revision, &draft)?;
                Ok(core.upload_draft(&account, &key).await)
            },
            move |this, result, cx| {
                this.saving = false;
                this.save_error = None;
                match result {
                    Ok(Ok(id)) => {
                        if id.is_some() {
                            this.draft.saved_as = id;
                        }
                        this.only_here = false;
                        if this.status == Status::Editing {
                            this.saved = this.revision == revision;
                            if !this.saved {
                                this.changed(cx);
                            }
                        }
                    }
                    Ok(Err(error)) => {
                        tracing::warn!(%error, "could not save the draft on the server");
                        this.only_here = true;
                        this.save_after(RETRY_DELAY, cx);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not save the draft on this device");
                        let details = toast::error_text(&error, cx);
                        this.save_error = Some(t_args(cx, "draft-error-save", &[("details", &details)]));
                        this.only_here = false;
                        this.save_after(RETRY_DELAY, cx);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn save_after(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(delay);
        self.autosave = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| this.save(cx)).ok();
        }));
    }

    /// Whether there is a key for the chosen scheme (OpenPGP or S/MIME).
    pub fn has_key(&self) -> bool {
        self.key_for(self.draft.smime)
    }

    fn key_for(&self, smime: bool) -> bool {
        if smime { self.has_smime } else { self.has_pgp }
    }

    /// Switches between S/MIME and OpenPGP (when the account has both).
    pub fn set_smime(&mut self, smime: bool, cx: &mut Context<Self>) {
        self.draft.smime = smime && self.has_smime;
        if !self.has_key() {
            self.draft.sign = false;
            self.draft.encrypt = false;
        }
        self.changed(cx);
        self.check_keys(cx);
    }

    pub fn missing_keys(&self) -> &[String] {
        &self.missing_keys
    }

    /// Signs the message with the account's OpenPGP key, or not.
    pub fn set_sign(&mut self, sign: bool, cx: &mut Context<Self>) {
        self.draft.sign = sign && self.has_key();
        self.changed(cx);
    }

    /// Asks the recipients for a read receipt, or not.
    pub fn set_request_receipt(&mut self, request: bool, cx: &mut Context<Self>) {
        self.draft.request_receipt = request;
        self.changed(cx);
    }

    /// Encrypts the message to every recipient, or not. Encrypted messages
    /// are signed too.
    pub fn set_encrypt(&mut self, encrypt: bool, cx: &mut Context<Self>) {
        self.draft.encrypt = encrypt && self.has_key();
        if self.draft.encrypt {
            self.draft.sign = true;
        }
        self.changed(cx);
        self.check_keys(cx);
    }

    pub fn is_finding_keys(&self) -> bool {
        self.finding_keys
    }

    /// Looks for the missing keys in the recipients' Web Key Directories.
    pub fn find_keys(&mut self, cx: &mut Context<Self>) {
        if self.finding_keys || self.missing_keys.is_empty() {
            return;
        }
        self.finding_keys = true;
        let missing = self.missing_keys.clone();
        cx.core_task(
            move |core| async move { core.lookup_keys(&missing).await },
            move |this, result, cx| {
                this.finding_keys = false;
                if let Err(error) = result {
                    tracing::warn!(%error, "key lookup failed");
                }
                this.check_keys(cx);
                if !this.missing_keys.is_empty() {
                    this.error =
                        Some(t_args(cx, "crypto-keys-not-found", &[("addresses", &this.missing_keys.join(", "))]));
                } else {
                    this.error = None;
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// [`Self::check_keys`] once the user stops typing: it reads and parses
    /// the key of every recipient.
    fn check_keys_later(&mut self, cx: &mut Context<Self>) {
        self.key_check = self.draft.encrypt.then(|| {
            let timer = cx.background_executor().timer(KEY_CHECK_DELAY);
            cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| {
                    if this.status == Status::Editing {
                        this.check_keys(cx);
                        cx.notify();
                    }
                })
                .ok();
            })
        });
    }

    /// Looks up which recipients have no public key yet. Returns whether that
    /// is known; if not, a toast says why.
    fn check_keys(&mut self, cx: &mut Context<Self>) -> bool {
        self.key_check = None;
        let missing = if self.draft.encrypt {
            let draft = self.current_draft(cx);
            toast::stored(cx.global::<AppState>().core.missing_certificates(&draft), cx)
        } else {
            Some(Vec::new())
        };
        let known = missing.is_some();
        self.missing_keys = missing.unwrap_or_default();
        known
    }

    /// Checks the recipients and sends the message.
    pub fn send(&mut self, cx: &mut Context<Self>) {
        if self.status != Status::Editing || self.uploading > 0 || self.is_asking() {
            return;
        }
        if !self.choose_protection(cx) {
            return;
        }
        let invalid: Vec<String> =
            [&self.to, &self.cc, &self.bcc].into_iter().flat_map(|field| field.read(cx).invalid(cx)).collect();
        if !invalid.is_empty() {
            self.error = Some(t_args(cx, "error-invalid-recipients", &[("addresses", &invalid.join(", "))]));
            cx.notify();
            return;
        }
        let draft = self.current_draft(cx);
        if !draft.has_recipients() {
            self.error = Some(t(cx, "error-no-recipients"));
            cx.notify();
            return;
        }
        if !self.check_keys(cx) {
            return;
        }
        if !self.missing_keys.is_empty() {
            self.error = Some(t_args(cx, "crypto-missing-keys", &[("addresses", &self.missing_keys.join(", "))]));
            cx.notify();
            return;
        }
        self.error = None;
        self.status = Status::Sending;
        self.autosave = None;
        let (account, key, revision) = (self.account.clone(), self.key.clone(), self.revision);
        let sending = draft.clone();
        let state = cx.global::<AppState>();
        // Called here and not in the task: quitting has to know of it at once.
        let result = state.run_try(state.core.send_draft(&account, &key, revision, &sending, UNDO_SECS));
        let (id, subject) = (account.id, sending.subject);
        cx.spawn(async move |this, cx| {
            let result = result.await;
            if let (None, Err(error)) = (this.upgrade(), &result) {
                tracing::warn!(%error, ?error, "sending failed without a window");
                cx.update(|cx| undelivered::failed_without_pane(id, &subject, error, cx));
                return;
            }
            this.update(cx, |this, cx| {
                match result {
                    Ok(sent) => {
                        this.status = Status::Done;
                        this.draft = draft;
                        cx.emit(ComposeEvent::Sent { account: Box::new(this.account.clone()), sent });
                    }
                    Err(error) => {
                        this.status = Status::Editing;
                        tracing::warn!(%error, ?error, "sending failed");
                        let details = match error {
                            kastell_core::Error::NotSent { draft_id, source } => {
                                this.draft.saved_as = Some(draft_id);
                                toast::error_text(&source, cx)
                            }
                            other => toast::error_text(&other, cx),
                        };
                        this.error = Some(t_args(cx, "error-send", &[("details", &details)]));
                        // It is on this device now, and has to get to the
                        // server.
                        this.revision += 1;
                        this.saved = false;
                        this.only_here = true;
                        this.save_after(RETRY_DELAY, cx);
                        cx.emit(ComposeEvent::NotSent);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Whether the pane has work to finish that needs it: sending, or
    /// uploading attachments.
    pub fn is_busy(&self) -> bool {
        self.status == Status::Sending || (self.status == Status::Editing && self.uploading > 0)
    }

    /// Closes the pane and keeps the draft, saving unsaved changes.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.leave(cx);
        cx.emit(ComposeEvent::Closed);
    }

    /// Saves what is unsaved on this device at once. For when Kastell ends.
    pub fn keep(&self, cx: &App) -> kastell_core::Result<()> {
        if !self.is_unsaved() {
            return Ok(());
        }
        let core = &cx.global::<AppState>().core;
        core.keep_draft(&self.account, &self.key, self.revision, &self.current_draft(cx))
    }

    /// The pane is no longer shown: saves unsaved changes, on this device at
    /// once and on the server as soon as possible. While attachments are
    /// uploaded ([`Self::is_busy`]) it does so again at the end.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        if self.status == Status::Loading {
            core.leave_draft(&self.key);
        }
        if self.status != Status::Editing {
            return;
        }
        self.autosave = None;
        self.attach_unanswered(cx);
        self.leaving = self.uploading > 0;
        let kept = self.keep(cx);
        if let Err(error) = &kept {
            toast::failed("draft-error-save", error, cx);
        }
        if self.leaving {
            return;
        }
        core.leave_draft(&self.key);
        if kept.is_ok() && self.is_unsaved() {
            let upload = cx.global::<AppState>().run(core.upload_draft(&self.account, &self.key));
            // Runs on after the pane is gone.
            cx.spawn(async move |_, cx| {
                let result = upload.await;
                cx.update(|cx| {
                    if let Err(error) = result {
                        tracing::warn!(%error, "could not save the draft on the server");
                    }
                    // The window says which drafts are only on this device.
                    crate::update_main_window(cx, |main, cx| main.draft_left(cx));
                });
            })
            .detach();
        }
        self.status = Status::Done;
    }

    /// Closes the pane and deletes the draft, here and on the server.
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        self.status = Status::Done;
        self.autosave = None;
        let saved_as = self.draft.saved_as.take();
        let state = cx.global::<AppState>();
        // Called here and not in the task: quitting has to know of it at once.
        let discarded = state.run_try(state.core.discard_kept(&self.account, &self.key, saved_as));
        cx.spawn(async move |_, cx| {
            if let Err(error) = discarded.await {
                cx.update(|cx| toast::failed("draft-error-discard", &error, cx));
            }
        })
        .detach();
        cx.emit(ComposeEvent::Closed);
    }

    pub fn choose_identity(&mut self, identity_id: &str, cx: &mut Context<Self>) {
        let Some(identity) = self.identities.iter().find(|i| i.id == identity_id) else { return };
        self.draft.identity_id = identity.id.clone();
        self.draft.from = Some(identity.address());
        self.draft.reply_to = identity.reply_to.clone().unwrap_or_default();
        self.changed(cx);
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t(cx, "compose-attach")),
        });
        cx.spawn(async move |this, cx| {
            if let Some(paths) = toast::chosen(paths, cx).await {
                this.update(cx, |this, cx| this.attach(paths, cx)).ok();
            }
        })
        .detach();
    }

    /// Uploads files and adds them as attachments.
    pub fn attach(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        for path in paths {
            self.uploading += 1;
            let core = state.core.clone();
            let account = self.account.clone();
            let encrypted = self.draft.encrypt;
            let task = state.run_try(async move {
                match encrypted {
                    // The server only gets it encrypted.
                    true => core.attach_file_here(&path).await,
                    false => core.attach_file(&account, &path).await,
                }
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    this.uploading -= 1;
                    match result {
                        Ok(attachment) => {
                            this.draft.attachments.push(attachment);
                            this.attached(cx);
                        }
                        Err(error) => toast::failed("error-generic", &error, cx),
                    }
                    this.finish_leaving(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Closes the pane once nothing keeps it (see [`Self::leave`]).
    fn finish_leaving(&mut self, cx: &mut Context<Self>) {
        if self.leaving && self.uploading == 0 {
            self.close(cx);
        }
    }

    /// Shows "From files" next to "Attach file" when the account keeps
    /// files on the server.
    pub fn set_files(&mut self, files: bool, cx: &mut Context<Self>) {
        self.files = files;
        cx.notify();
    }

    pub fn has_files(&self) -> bool {
        self.files
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    /// Adds files of the account's storage as attachments: their content
    /// stays on the server.
    pub fn attach_files(&mut self, files: Vec<FileNode>, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        for file in files {
            match core.file_as_attachment(&file) {
                Ok(attachment) => self.draft.attachments.push(attachment),
                Err(error) => toast::failed("files-error", &error, cx),
            }
        }
        self.attached(cx);
        cx.notify();
    }

    /// Attachments were added.
    fn attached(&mut self, cx: &mut Context<Self>) {
        cx.global::<AppState>().core.share_files(&self.account, &mut self.draft);
        self.changed(cx);
    }

    pub fn remove_attachment(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.draft.attachments.len() {
            self.draft.attachments.remove(index);
            self.changed(cx);
        }
    }

    fn field(&self, id: &'static str, label_key: &str, input: &Entity<InputState>, cx: &App) -> AnyElement {
        let label = t(cx, label_key);
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div().w(sized(80.)).flex_none().text_sm().text_color(cx.theme().muted_foreground).child(label.clone()),
            )
            .child(
                div().flex_1().min_w_0().child(Input::new(input).id(id).aria_label(label.clone()).access_field(label)),
            )
            .into_any_element()
    }

    fn render_from(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.identities.len() < 2 {
            return None;
        }
        let theme = cx.theme();
        let mut row = div().flex().flex_wrap().gap_1();
        for identity in &self.identities {
            let selected = identity.id == self.draft.identity_id;
            let id = identity.id.clone();
            row = row.child(
                div()
                    .id(SharedString::from(format!("from-{}", identity.id)))
                    .pressable(cx)
                    .role(Role::RadioButton)
                    .test_support()
                    .aria_label(SharedString::from(identity.email.clone()))
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .text_sm()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.list_active))
                    .hover(|el| el.bg(theme.secondary))
                    .child(format_addresses(std::slice::from_ref(&identity.address())))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_identity(&id, cx)))
                    .access_key(identity.email.clone()),
            );
        }
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(sized(80.))
                        .flex_none()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "compose-from")),
                )
                .child(row)
                .into_any_element(),
        )
    }

    fn render_attachments(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // The images in the text are deleted there.
        let attached = || self.draft.attachments.iter().enumerate().filter(|(_, a)| a.cid.is_none());
        if attached().next().is_none() && self.uploading == 0 {
            return None;
        }
        let theme = cx.theme();
        let language = cx.global::<I18n>().language();
        let label = t(cx, "compose-attachments");
        let mut row = div().flex().flex_1().min_w_0().flex_wrap().items_center().gap_2();
        for (index, attachment) in attached() {
            let remove = t_args(cx, "compose-remove-attachment", &[("name", &attachment.name)]);
            row = row.child(
                div()
                    .id(SharedString::from(format!("attachment-{index}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .max_w_full()
                    .pl_2()
                    .rounded(theme.radius)
                    .bg(theme.secondary)
                    .child(Icon::new(IconName::Paperclip).xsmall().text_color(theme.muted_foreground))
                    .child(div().min_w_0().truncate().child(attachment.name.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .child(format::file_size(attachment.size, language)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("remove-attachment-{index}")))
                            .ghost()
                            .label("×")
                            .accessibility_label(remove.clone())
                            .tooltip(remove.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_attachment(index, cx)))
                            .access_key(remove),
                    ),
            );
        }
        if self.uploading > 0 {
            row = row.child(div().text_color(theme.muted_foreground).child(t(cx, "compose-attaching")));
        }
        Some(
            div()
                .id("compose-attachments")
                .role(Role::Group)
                .test_support()
                .aria_label(label.clone())
                .flex()
                .items_start()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_w(sized(80.))
                        .h(sized(28.))
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(row)
                .into_any_element(),
        )
    }
}

impl ComposeView {
    /// Where the message stands: being sent, saved, only on this device. The
    /// editor shows it beside the formatting buttons.
    fn show_status(&self, cx: &mut Context<Self>) {
        let status = match self.status {
            Status::Loading => Some("compose-loading"),
            Status::Sending => Some("compose-sending"),
            _ if self.saving => Some("compose-saving"),
            _ if self.saved => Some("compose-saved"),
            _ if self.only_here => Some("compose-only-here"),
            _ => None,
        };
        self.body.update(cx, |body, cx| body.set_status(status, cx));
    }

    fn render_errors(&self, cx: &App) -> Vec<impl IntoElement + use<>> {
        let danger = cx.theme().danger;
        let errors = [("compose-error", self.error.clone()), ("compose-save-error", self.save_error.clone())];
        errors
            .into_iter()
            .filter_map(|(id, text)| Some((id, text?)))
            .map(|(id, text)| {
                div()
                    .id(id)
                    .role(Role::Alert)
                    .test_support()
                    .aria_label(text.clone())
                    .text_sm()
                    .text_color(danger)
                    .child(text)
            })
            .collect()
    }

    /// Who cannot get the message encrypted, with a button to look for
    /// their keys.
    fn render_missing_keys(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        (!self.missing_keys.is_empty()).then(|| {
            let text = t_args(cx, "crypto-missing-keys", &[("addresses", &self.missing_keys.join(", "))]);
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id("compose-missing-keys")
                        .role(Role::Status)
                        .test_support()
                        .aria_label(text.clone())
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(cx.theme().warning)
                        .child(text),
                )
                // Web Key Directories only know OpenPGP keys.
                .when(!self.draft.smime, |el| {
                    el.child(
                        Button::new("compose-find-keys")
                            .small()
                            .label(t(cx, "compose-find-keys"))
                            .tooltip(t(cx, "compose-find-keys-hint"))
                            .loading(self.finding_keys)
                            .disabled(self.finding_keys)
                            .on_click(cx.listener(|this, _, _, cx| this.find_keys(cx)))
                            .access_key(t(cx, "compose-find-keys"))
                            .available(!self.finding_keys),
                    )
                })
        })
    }

    /// Every action for the message, in one bar on top: send, attach and
    /// protect on the left, discard and close on the right. Where the names
    /// do not fit in one row, the left side wraps.
    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let border = theme.border;
        let separator = move || div().flex_none().w(px(1.)).h(sized(20.)).mx_1().bg(border);
        let editing = self.status == Status::Editing;
        let can_send = editing && self.uploading == 0;
        let can_leave = self.status != Status::Sending;
        let has_key = self.has_key();
        let left = div()
            .flex()
            .flex_wrap()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(
                Button::new("compose-send")
                    .primary()
                    .icon(IconName::Send)
                    .label(t(cx, "compose-send"))
                    .disabled(!can_send)
                    .on_click(cx.listener(|this, _, _, cx| this.send(cx)))
                    .access_key(t(cx, "compose-send"))
                    .available(can_send),
            )
            .child(separator())
            .child(
                Button::new("compose-attach")
                    .ghost()
                    .icon(IconName::Paperclip)
                    .label(t(cx, "compose-attach"))
                    .disabled(!editing)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx)))
                    .access_key(t(cx, "compose-attach"))
                    .available(editing),
            )
            .children(self.files.then(|| {
                Button::new("compose-attach-files")
                    .ghost()
                    .icon(IconName::FolderOpen)
                    .label(t(cx, "compose-attach-files"))
                    .tooltip(t(cx, "compose-attach-files-hint"))
                    .disabled(!editing)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ComposeEvent::PickFiles)))
                    .access_key(t(cx, "compose-attach-files"))
                    .available(editing)
            }))
            .child(separator())
            .child(
                Button::new("compose-sign")
                    .ghost()
                    .icon(IconName::ShieldCheck)
                    .label(t(cx, "compose-sign"))
                    .tooltip(t(cx, if has_key { "compose-sign-hint" } else { "compose-no-key" }))
                    .selected(self.draft.sign)
                    .toggled(self.draft.sign)
                    .disabled(!editing || !has_key || self.draft.encrypt)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let sign = !this.draft.sign;
                        this.set_sign(sign, cx);
                    }))
                    .access_key(t(cx, "compose-sign"))
                    .available(editing && has_key && !self.draft.encrypt),
            )
            .child(
                Button::new("compose-encrypt")
                    .ghost()
                    .icon(IconName::Lock)
                    .label(t(cx, "compose-encrypt"))
                    .tooltip(t(cx, if has_key { "compose-encrypt-hint" } else { "compose-no-key" }))
                    .selected(self.draft.encrypt)
                    .toggled(self.draft.encrypt)
                    .disabled(!editing || !has_key)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let encrypt = !this.draft.encrypt;
                        this.set_encrypt(encrypt, cx);
                    }))
                    .access_key(t(cx, "compose-encrypt"))
                    .available(editing && has_key),
            )
            .when(self.has_pgp && self.has_smime, |el| {
                el.child(
                    Button::new("compose-smime")
                        .ghost()
                        .label(t(cx, "compose-smime"))
                        .tooltip(t(cx, "compose-smime-hint"))
                        .selected(self.draft.smime)
                        .toggled(self.draft.smime)
                        .disabled(!editing)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let smime = !this.draft.smime;
                            this.set_smime(smime, cx);
                        }))
                        .access_key(t(cx, "compose-smime"))
                        .available(editing),
                )
            })
            .child(separator())
            .child(
                Button::new("compose-receipt")
                    .ghost()
                    .icon(IconName::MailCheck)
                    .label(t(cx, "compose-receipt"))
                    .tooltip(t(cx, "compose-receipt-hint"))
                    .selected(self.draft.request_receipt)
                    .toggled(self.draft.request_receipt)
                    .disabled(!editing)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let request = !this.draft.request_receipt;
                        this.set_request_receipt(request, cx);
                    }))
                    .access_key(t(cx, "compose-receipt"))
                    .available(editing),
            );
        let right = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .child(
                Button::new("compose-discard")
                    .ghost()
                    .icon(IconName::Trash)
                    .label(t(cx, "compose-discard"))
                    .disabled(!can_leave)
                    .on_click(cx.listener(|this, _, _, cx| this.discard(cx)))
                    .access_key(t(cx, "compose-discard"))
                    .available(can_leave),
            )
            .child(
                Button::new("compose-close")
                    .ghost()
                    .icon(IconName::Close)
                    .accessibility_label(t(cx, "compose-close"))
                    .tooltip(t(cx, "compose-close"))
                    .disabled(!can_leave)
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                    .access_key(t(cx, "compose-close"))
                    .available(can_leave),
            );
        div()
            .id("compose-actions")
            .role(Role::Toolbar)
            .test_support()
            .aria_label(t(cx, "compose-actions"))
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .min_h(BAR_HEIGHT)
            .px_4()
            .py_1()
            .border_b_1()
            .border_color(border)
            .child(left)
            .child(right)
    }
}

impl Render for ComposeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let cc_fields =
            self.show_cc.then(|| div().flex().flex_col().gap_2().child(self.cc.clone()).child(self.bcc.clone()));
        let cc_toggle = (!self.show_cc).then(|| {
            Button::new("compose-show-cc")
                .ghost()
                .label(t(cx, "compose-show-cc"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_cc = true;
                    cx.notify();
                }))
                .access_key(t(cx, "compose-show-cc"))
        });
        let subject = self.subject.read(cx).value();
        let title = if subject.trim().is_empty() { t(cx, "compose-title") } else { subject };

        let drop_bg = cx.theme().drop_target;
        div()
            .id("compose")
            .role(Role::Group)
            .test_support()
            .aria_label(title)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when(self.status == Status::Editing, |el| {
                el.drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(drop_bg)).on_drop(cx.listener(
                    |this, paths: &ExternalPaths, window, cx| {
                        this.drop_files(paths.paths().to_vec(), window.mouse_position(), window, cx);
                    },
                ))
            })
            .child(self.render_actions(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .children(self.render_from(cx))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(self.to.clone()))
                            .children(cc_toggle),
                    )
                    .children(cc_fields)
                    .child(self.field("compose-subject", "compose-subject", &self.subject, cx))
                    .children(self.render_attachments(cx))
                    .children(self.render_missing_keys(cx))
                    .children(self.render_errors(cx))
                    .child(
                        div()
                            .id("compose-body")
                            .test_support()
                            .role(Role::Group)
                            .flex_1()
                            .min_h(sized(160.))
                            .border_t_1()
                            .border_color(border)
                            .pt_2()
                            .child(self.body.clone()),
                    ),
            )
            .children(self.render_embed_question(cx))
    }
}
