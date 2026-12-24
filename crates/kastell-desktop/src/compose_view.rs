//! Writing a message: new, reply, reply all, forward, or a saved draft.
//!
//! Drafts are saved a few seconds after the last change: on this device
//! first and then on the server. Leaving the pane, however that happens,
//! saves the draft too.
//! Sending holds the message back for [`UNDO_SECS`] seconds, on the server
//! or in Kastell, so that the main window can offer "Undo".

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, Focusable, FontWeight, IntoElement, ParentElement,
    PathPromptOptions, Render, Role, SharedString, Styled, Subscription, Task, TestSupportExt, Window, div, prelude::*,
    px,
};
use jiff::tz::TimeZone;
use kastell_core::account::Account;
use kastell_core::compose::{
    Attachment, Draft, QuoteTexts, last_address_start, parse_addresses, parse_valid_addresses,
};
use kastell_core::mailto::MailtoLink;
use kastell_core::model::{Address, Email, FileNode, Identity, SentMessage, format_addresses};
use kastell_core::service::KeptDraft;

use crate::a11y::Pressable;
use crate::format;
use crate::i18n::{I18n, t, t_args};
use crate::rich_text::{RichTextEditor, RichTextEvent};
use crate::state::{AppState, CoreTask};
use crate::{toast, undelivered};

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

/// A recipient field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    To,
    Cc,
    Bcc,
}

/// How many contacts are suggested while typing a recipient.
const SUGGESTIONS: usize = 6;

/// The part of a recipient field after the last separator, which the user
/// is typing now.
pub fn current_token(text: &str) -> &str {
    text[last_address_start(text)..].trim_start()
}

/// The field text with the token being typed replaced by an address.
pub fn complete_token(text: &str, address: &Address) -> String {
    let start = last_address_start(text);
    let before = text[..start].trim_end();
    let formatted = format_addresses(std::slice::from_ref(address));
    if before.is_empty() { format!("{formatted}, ") } else { format!("{before} {formatted}, ") }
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
    /// Contacts matching what is typed in a recipient field.
    suggestions: Option<(Field, Vec<Address>)>,
    uploading: usize,
    saving: bool,
    saved: bool,
    /// The last save reached only this device.
    only_here: bool,
    /// The pane was left; it stays until its attachments are uploaded.
    leaving: bool,
    /// Bumped on every change, so a save knows whether it is still current.
    revision: u64,
    autosave: Option<Task<()>>,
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
    to: Entity<InputState>,
    cc: Entity<InputState>,
    bcc: Entity<InputState>,
    subject: Entity<InputState>,
    body: Entity<RichTextEditor>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComposeEvent> for ComposeView {}

impl ComposeView {
    pub fn new(account: Account, mode: ComposeMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let to = cx.new(|cx| InputState::new(window, cx));
        let cc = cx.new(|cx| InputState::new(window, cx));
        let bcc = cx.new(|cx| InputState::new(window, cx));
        let subject = cx.new(|cx| InputState::new(window, cx));
        let body = cx.new(|cx| RichTextEditor::new("compose-body-text", "compose-body", window, cx));
        let mut subscriptions: Vec<Subscription> = [(&to, Field::To), (&cc, Field::Cc), (&bcc, Field::Bcc)]
            .into_iter()
            .map(|(input, field)| {
                cx.subscribe_in(input, window, move |this, _, event: &InputEvent, window, cx| {
                    this.on_recipient_input(field, event, window, cx)
                })
            })
            .collect();
        subscriptions.push(cx.subscribe(&subject, |this, _, event: &InputEvent, cx| this.on_input(event, cx)));
        subscriptions.push(cx.subscribe(&body, |this, _, _: &RichTextEvent, cx| this.changed(cx)));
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
            suggestions: None,
            uploading: 0,
            saving: false,
            saved: false,
            only_here: false,
            leaving: false,
            revision: 0,
            autosave: None,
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

    /// What went wrong last, as the pane shows it.
    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    /// The message as currently entered. Invalid addresses are left out.
    pub fn current_draft(&self, cx: &App) -> Draft {
        let addresses = |input: &Entity<InputState>| -> Vec<Address> {
            let text = input.read(cx).value();
            parse_valid_addresses(&text)
        };
        let body = self.body.read(cx);
        Draft {
            to: addresses(&self.to),
            cc: addresses(&self.cc),
            bcc: addresses(&self.bcc),
            subject: self.subject.read(cx).value().to_string(),
            body: body.text(),
            // Plain text goes as plain text; formatting makes it HTML mail.
            html: (!body.is_plain()).then(|| body.html()),
            ..self.draft.clone()
        }
    }

    fn load_identities(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let account = self.account.clone();
        cx.core_task_in(
            window,
            move |core| async move { core.identities(&account).await },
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
        self.has_pgp = matches!(core.openpgp_key(self.account.id), Ok(Some(_)));
        self.has_smime = matches!(core.smime_identity(self.account.id), Ok(Some(_)));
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
        if !restored {
            // S/MIME when that is all the account has, or the original used it.
            draft.smime = self.has_smime && (!self.has_pgp || answers_smime);
        }
        if answers_encrypted && self.key_for(draft.smime) {
            // An encrypted message is answered encrypted.
            draft.sign = true;
            draft.encrypt = true;
        }
        self.show_cc = !draft.cc.is_empty() || !draft.bcc.is_empty();
        let fields = [
            (&self.to, format_addresses(&draft.to)),
            (&self.cc, format_addresses(&draft.cc)),
            (&self.bcc, format_addresses(&draft.bcc)),
            (&self.subject, draft.subject.clone()),
        ];
        for (input, value) in fields {
            input.update(cx, |state, cx| state.set_value(value, window, cx));
        }
        self.body.update(cx, |editor, cx| match &draft.html {
            Some(html) => editor.set_html(html, cx),
            None => editor.set_text(&draft.body, cx),
        });
        self.draft = draft;
        self.status = Status::Editing;
        let focus = if self.draft.to.is_empty() { self.to.focus_handle(cx) } else { self.body.focus_handle(cx) };
        window.focus(&focus, cx);
    }

    fn input(&self, field: Field) -> &Entity<InputState> {
        match field {
            Field::To => &self.to,
            Field::Cc => &self.cc,
            Field::Bcc => &self.bcc,
        }
    }

    pub fn suggestions(&self) -> Option<&(Field, Vec<Address>)> {
        self.suggestions.as_ref()
    }

    fn on_recipient_input(&mut self, field: Field, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                self.update_suggestions(field, cx);
                self.changed(cx);
            }
            InputEvent::PressEnter { .. } if self.suggestions.as_ref().is_some_and(|(f, _)| *f == field) => {
                self.accept_suggestion(0, window, cx);
            }
            InputEvent::Blur => {
                // Give a click on a suggestion time to land first.
                let timer = cx.background_executor().timer(Duration::from_millis(200));
                cx.spawn(async move |this, cx| {
                    timer.await;
                    this.update(cx, |this, cx| {
                        if this.suggestions.as_ref().is_some_and(|(f, _)| *f == field) {
                            this.suggestions = None;
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            _ => {}
        }
    }

    /// Looks up contacts for the address being typed in a field.
    pub fn update_suggestions(&mut self, field: Field, cx: &mut Context<Self>) {
        let text = self.input(field).read(cx).value().to_string();
        let token = current_token(&text);
        let found = if token.chars().count() < 2 || token.contains('<') {
            Vec::new()
        } else {
            let typed = text.to_lowercase();
            let earlier = &typed[..typed.len() - current_token(&typed).len()];
            cx.global::<AppState>()
                .core
                .suggest_recipients(token, SUGGESTIONS + 4)
                .unwrap_or_default()
                .into_iter()
                // Leave out addresses that are in the field already.
                .filter(|a| !earlier.contains(&a.email.to_lowercase()))
                .take(SUGGESTIONS)
                .collect()
        };
        let before = self.suggestions.take();
        self.suggestions = (!found.is_empty()).then_some((field, found));
        if before != self.suggestions {
            cx.notify();
        }
    }

    /// Puts a suggested address in place of what is being typed.
    pub fn accept_suggestion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((field, list)) = self.suggestions.take() else { return };
        let Some(address) = list.get(index) else { return };
        let input = self.input(field).clone();
        let value = complete_token(&input.read(cx).value(), address);
        input.update(cx, |state, cx| state.set_value(value, window, cx));
        window.focus(&input.focus_handle(cx), cx);
        self.changed(cx);
    }

    fn render_suggestions(&self, field: Field, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (shown_for, list) = self.suggestions.as_ref()?;
        if *shown_for != field {
            return None;
        }
        let theme = cx.theme().clone();
        let rows = list.iter().enumerate().map(|(index, address)| {
            let name = address.name.clone().unwrap_or_default();
            div()
                .id(SharedString::from(format!("suggestion-{index}")))
                .pressable(cx)
                .role(Role::ListItem)
                .test_support()
                .aria_label(SharedString::from(format_addresses(std::slice::from_ref(address))))
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|el| el.bg(theme.list_hover))
                .child(crate::main_window::avatar(
                    if name.is_empty() { &address.email } else { &name },
                    &address.email,
                    px(24.),
                    cx,
                ))
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(name))
                .child(div().text_sm().text_color(theme.muted_foreground).truncate().child(address.email.clone()))
                .on_click(cx.listener(move |this, _, window, cx| this.accept_suggestion(index, window, cx)))
        });
        Some(
            div()
                .ml(px(88.))
                .child(
                    div()
                        .id("suggestions")
                        .role(Role::List)
                        .test_support()
                        .aria_label(t(cx, "compose-suggestions"))
                        .flex()
                        .flex_col()
                        .p_1()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .shadow_md()
                        .children(rows),
                )
                .into_any_element(),
        )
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
                core.upload_draft(&account, &key).await
            },
            move |this, result, cx| {
                this.saving = false;
                match result {
                    Ok(id) => {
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
                    Err(error) => {
                        tracing::warn!(%error, "could not save the draft on the server");
                        this.only_here = true;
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

    pub fn uses_smime(&self) -> bool {
        self.draft.smime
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

    /// Looks up which recipients have no public key yet.
    fn check_keys(&mut self, cx: &mut Context<Self>) {
        self.key_check = None;
        self.missing_keys = if self.draft.encrypt {
            let draft = self.current_draft(cx);
            let missing = cx.global::<AppState>().core.missing_certificates(&draft);
            toast::stored(missing, cx).unwrap_or_default()
        } else {
            Vec::new()
        };
    }

    /// Checks the recipients and sends the message.
    pub fn send(&mut self, cx: &mut Context<Self>) {
        if self.status != Status::Editing || self.uploading > 0 {
            return;
        }
        let mut invalid = Vec::new();
        for input in [&self.to, &self.cc, &self.bcc] {
            if let Err(bad) = parse_addresses(&input.read(cx).value()) {
                invalid.extend(bad);
            }
        }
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
        self.check_keys(cx);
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
        let result = state.run(state.core.send_draft(&account, &key, revision, &sending, UNDO_SECS));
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
        let discarded = state.run(state.core.discard_kept(&self.account, &self.key, saved_as));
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
            if let Ok(Ok(Some(paths))) = paths.await {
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
            let task = state.run(async move {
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
                    if this.leaving && this.uploading == 0 {
                        this.close(cx);
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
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
            .child(div().w(px(80.)).flex_none().text_sm().text_color(cx.theme().muted_foreground).child(label.clone()))
            .child(div().flex_1().min_w_0().child(Input::new(input).id(id).aria_label(label)))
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
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_identity(&id, cx))),
            );
        }
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(80.))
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
        if self.draft.attachments.is_empty() && self.uploading == 0 {
            return None;
        }
        let theme = cx.theme();
        let mut row = div().flex().flex_wrap().gap_2().text_sm();
        for (index, attachment) in self.draft.attachments.iter().enumerate() {
            let remove = t_args(cx, "compose-remove-attachment", &[("name", &attachment.name)]);
            row = row.child(
                div()
                    .id(SharedString::from(format!("attachment-{index}")))
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .rounded_sm()
                    .bg(theme.secondary)
                    .child(attachment.name.clone())
                    .child(
                        Button::new(SharedString::from(format!("remove-attachment-{index}")))
                            .ghost()
                            .label("×")
                            .accessibility_label(remove.clone())
                            .tooltip(remove)
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_attachment(index, cx))),
                    ),
            );
        }
        if self.uploading > 0 {
            row = row.child(div().text_color(theme.muted_foreground).child(t(cx, "compose-attaching")));
        }
        Some(row.into_any_element())
    }
}

impl Render for ComposeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, danger, muted) = (theme.border, theme.danger, theme.muted_foreground);
        let editing = self.status == Status::Editing;
        let has_key = self.has_key();
        let status_key = match self.status {
            Status::Loading => Some("compose-loading"),
            Status::Sending => Some("compose-sending"),
            _ if self.saving => Some("compose-saving"),
            _ if self.saved => Some("compose-saved"),
            _ if self.only_here => Some("compose-only-here"),
            _ => None,
        };
        let status = status_key.map(|key| {
            let text = t(cx, key);
            div()
                .id("compose-status")
                .role(Role::Status)
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(muted)
                .child(text)
        });
        let error = self.error.clone().map(|text| {
            div()
                .id("compose-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(danger)
                .child(text)
        });
        let cc_fields = self.show_cc.then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.field("compose-cc", "compose-cc", &self.cc, cx))
                .children(self.render_suggestions(Field::Cc, cx))
                .child(self.field("compose-bcc", "compose-bcc", &self.bcc, cx))
                .children(self.render_suggestions(Field::Bcc, cx))
        });
        let to_suggestions = self.render_suggestions(Field::To, cx);
        let missing_keys = (!self.missing_keys.is_empty()).then(|| {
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
                            .on_click(cx.listener(|this, _, _, cx| this.find_keys(cx))),
                    )
                })
        });
        let cc_toggle = (!self.show_cc).then(|| {
            Button::new("compose-show-cc").ghost().label(t(cx, "compose-show-cc")).on_click(cx.listener(
                |this, _, _, cx| {
                    this.show_cc = true;
                    cx.notify();
                },
            ))
        });
        let subject = self.subject.read(cx).value();
        let title = if subject.trim().is_empty() { t(cx, "compose-title") } else { subject };

        div()
            .id("compose")
            .role(Role::Group)
            .test_support()
            .aria_label(title.clone())
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).truncate().child(title))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("compose-discard")
                                    .ghost()
                                    .label(t(cx, "compose-discard"))
                                    .disabled(self.status == Status::Sending)
                                    .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                            )
                            .child(
                                Button::new("compose-close")
                                    .label(t(cx, "compose-close"))
                                    .disabled(self.status == Status::Sending)
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            ),
                    ),
            )
            .children(self.render_from(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.field("compose-to", "compose-to", &self.to, cx)))
                    .children(cc_toggle),
            )
            .children(to_suggestions)
            .children(cc_fields)
            .child(self.field("compose-subject", "compose-subject", &self.subject, cx))
            .child(
                div()
                    .id("compose-body")
                    .test_support()
                    .role(Role::Group)
                    .flex_1()
                    .min_h(px(160.))
                    .border_t_1()
                    .border_color(border)
                    .pt_2()
                    .child(self.body.clone()),
            )
            .children(self.render_attachments(cx))
            .children(missing_keys)
            .children(error)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("compose-attach")
                                    .label(t(cx, "compose-attach"))
                                    .disabled(!editing)
                                    .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))),
                            )
                            .children(self.files.then(|| {
                                Button::new("compose-attach-files")
                                    .ghost()
                                    .icon(IconName::FolderOpen)
                                    .label(t(cx, "compose-attach-files"))
                                    .tooltip(t(cx, "compose-attach-files-hint"))
                                    .disabled(!editing)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ComposeEvent::PickFiles)))
                            }))
                            .child(
                                Button::new("compose-sign")
                                    .ghost()
                                    .icon(IconName::ShieldCheck)
                                    .label(t(cx, "compose-sign"))
                                    .tooltip(t(cx, if has_key { "compose-sign-hint" } else { "compose-no-key" }))
                                    .toggled(self.draft.sign)
                                    .disabled(!editing || !has_key || self.draft.encrypt)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let sign = !this.draft.sign;
                                        this.set_sign(sign, cx);
                                    })),
                            )
                            .child(
                                Button::new("compose-encrypt")
                                    .ghost()
                                    .icon(IconName::Lock)
                                    .label(t(cx, "compose-encrypt"))
                                    .tooltip(t(cx, if has_key { "compose-encrypt-hint" } else { "compose-no-key" }))
                                    .toggled(self.draft.encrypt)
                                    .disabled(!editing || !has_key)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let encrypt = !this.draft.encrypt;
                                        this.set_encrypt(encrypt, cx);
                                    })),
                            )
                            .when(self.has_pgp && self.has_smime, |el| {
                                el.child(
                                    Button::new("compose-smime")
                                        .ghost()
                                        .label(t(cx, "compose-smime"))
                                        .tooltip(t(cx, "compose-smime-hint"))
                                        .toggled(self.draft.smime)
                                        .disabled(!editing)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let smime = !this.draft.smime;
                                            this.set_smime(smime, cx);
                                        })),
                                )
                            }),
                    )
                    .child(
                        div().flex().items_center().gap_3().children(status).child(
                            Button::new("compose-send")
                                .primary()
                                .label(t(cx, "compose-send"))
                                .disabled(!editing || self.uploading > 0)
                                .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_token_being_typed() {
        assert_eq!(current_token("eri"), "eri");
        assert_eq!(current_token("a@b.de, Eri"), "Eri");
        assert_eq!(current_token("a@b.de; "), "");
        assert_eq!(current_token("\"Tews, Elena\" <e@b.de>, Eri"), "Eri");
    }

    #[test]
    fn completes_the_token_with_the_address() {
        let erika = Address { name: Some("Erika Muster".into()), email: "erika@example.com".into() };
        assert_eq!(complete_token("eri", &erika), "Erika Muster <erika@example.com>, ");
        assert_eq!(complete_token("a@b.de,  eri", &erika), "a@b.de, Erika Muster <erika@example.com>, ");
        let plain = Address { name: None, email: "x@y.de".into() };
        assert_eq!(complete_token("x", &plain), "x@y.de, ");
        let tews = Address { name: Some("Tews, Elena".into()), email: "e@b.de".into() };
        assert_eq!(complete_token("tew", &tews), "\"Tews, Elena\" <e@b.de>, ");
    }
}
