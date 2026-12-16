//! Writing a message: new, reply, reply all, forward, or a saved draft.
//!
//! Drafts are saved on the server a few seconds after the last change.
//! Sending hands the message to the server, which holds it back for
//! [`UNDO_SECS`] seconds so that the main window can offer "Undo".

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, Focusable, FontWeight, IntoElement, ParentElement,
    PathPromptOptions, Render, Role, SharedString, Styled, Subscription, Task, TestSupportExt, Window, div, prelude::*,
    px,
};
use jiff::tz::TimeZone;
use kastell_core::account::Account;
use kastell_core::compose::{Draft, QuoteTexts, parse_addresses};
use kastell_core::jmap::{Address, Email, Identity, SentMessage, format_addresses};

use crate::format;
use crate::i18n::{I18n, t, t_args};
use crate::state::AppState;

/// Seconds the server holds a sent message, during which it can be undone.
pub const UNDO_SECS: u32 = 10;

/// How long after the last change a draft is saved.
pub const AUTOSAVE_DELAY: Duration = Duration::from_secs(3);

/// What the window starts from.
#[derive(Debug, Clone)]
pub enum ComposeMode {
    New,
    Reply {
        original: Box<Email>,
        all: bool,
    },
    Forward(Box<Email>),
    /// Continue a draft saved on the server.
    SavedDraft(Box<Email>),
    /// Back from "Undo send": the message as it was sent.
    Restore(Box<Draft>),
}

#[derive(Debug, Clone)]
pub enum ComposeEvent {
    Sent { account: Box<Account>, sent: SentMessage },
    Closed,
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
    status: Status,
    error: Option<SharedString>,
    show_cc: bool,
    uploading: usize,
    saving: bool,
    saved: bool,
    /// Bumped on every change, so a save knows whether it is still current.
    revision: u64,
    autosave: Option<Task<()>>,
    to: Entity<InputState>,
    cc: Entity<InputState>,
    bcc: Entity<InputState>,
    subject: Entity<InputState>,
    body: Entity<TextareaState>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComposeEvent> for ComposeView {}

impl ComposeView {
    pub fn new(account: Account, mode: ComposeMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let to = cx.new(|cx| InputState::new(window, cx));
        let cc = cx.new(|cx| InputState::new(window, cx));
        let bcc = cx.new(|cx| InputState::new(window, cx));
        let subject = cx.new(|cx| InputState::new(window, cx));
        let body = cx.new(|cx| TextareaState::new(window, cx));
        let mut subscriptions: Vec<Subscription> = [&to, &cc, &bcc, &subject]
            .into_iter()
            .map(|input| cx.subscribe(input, |this, _, event: &InputEvent, cx| this.on_input(event, cx)))
            .collect();
        subscriptions.push(cx.subscribe(&body, |this, _, event: &InputEvent, cx| this.on_input(event, cx)));
        let mut this = Self {
            account,
            mode: Some(mode),
            identities: Vec::new(),
            draft: Draft::default(),
            status: Status::Loading,
            error: None,
            show_cc: false,
            uploading: 0,
            saving: false,
            saved: false,
            revision: 0,
            autosave: None,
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

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    /// The message as currently entered. Invalid addresses are left out.
    pub fn current_draft(&self, cx: &App) -> Draft {
        let addresses = |input: &Entity<InputState>| -> Vec<Address> {
            let text = input.read(cx).value();
            parse_addresses(&text).unwrap_or_else(|_| {
                text.split([',', ';']).filter_map(|part| parse_addresses(part).ok()).flatten().collect()
            })
        };
        Draft {
            to: addresses(&self.to),
            cc: addresses(&self.cc),
            bcc: addresses(&self.bcc),
            subject: self.subject.read(cx).value().to_string(),
            body: self.body.read(cx).value().to_string(),
            ..self.draft.clone()
        }
    }

    fn load_identities(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.identities(&account).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(identities) if !identities.is_empty() => {
                        this.identities = identities;
                        this.start(window, cx);
                    }
                    Ok(_) => this.error = Some(t(cx, "error-no-identity")),
                    Err(error) => this.error = Some(t_args(cx, "error-load", &[("details", &error.to_string())])),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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
        let draft = match self.mode.take().unwrap_or(ComposeMode::New) {
            ComposeMode::New => Draft::new(&identity),
            ComposeMode::Reply { original, all } => {
                let date = format::long_date(&original.received_at, language, &TimeZone::system());
                Draft::reply(&original, &identity, all, &texts, &date)
            }
            ComposeMode::Forward(original) => Draft::forward(&original, &identity, &texts),
            ComposeMode::SavedDraft(email) => {
                Draft::from_saved(&email, &self.identities).unwrap_or_else(|| Draft::new(&identity))
            }
            ComposeMode::Restore(draft) => *draft,
        };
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
        let body = draft.body.clone();
        self.body.update(cx, |state, cx| state.set_value(body, window, cx));
        self.draft = draft;
        self.status = Status::Editing;
        let focus = if self.draft.to.is_empty() { self.to.focus_handle(cx) } else { self.body.focus_handle(cx) };
        window.focus(&focus, cx);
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
        self.revision += 1;
        self.saved = false;
        let timer = cx.background_executor().timer(AUTOSAVE_DELAY);
        self.autosave = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| this.save(cx)).ok();
        }));
        cx.notify();
    }

    /// Saves the draft on the server now, unless a save is running.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.status != Status::Editing || self.saving {
            return;
        }
        self.autosave = None;
        self.saving = true;
        let revision = self.revision;
        let draft = self.current_draft(cx);
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.save_draft(&account, &draft).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(id) if this.status == Status::Editing => {
                        this.draft.saved_as = Some(id);
                        this.saved = this.revision == revision;
                        if !this.saved {
                            this.changed(cx);
                        }
                    }
                    // Sent or discarded meanwhile: this copy is not needed.
                    Ok(id) => this.discard_on_server(id, cx),
                    Err(error) => tracing::warn!(%error, "could not save draft"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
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
        self.error = None;
        self.status = Status::Sending;
        self.autosave = None;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let sending = draft.clone();
        let task = state.run(async move { core.send(&account, &sending, UNDO_SECS).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(sent) => {
                        this.status = Status::Done;
                        this.draft = draft;
                        cx.emit(ComposeEvent::Sent { account: Box::new(this.account.clone()), sent });
                    }
                    Err(error) => {
                        this.status = Status::Editing;
                        let details = match error {
                            kastell_core::Error::NotSent { draft_id, source } => {
                                this.draft.saved_as = Some(draft_id);
                                source.to_string()
                            }
                            other => other.to_string(),
                        };
                        this.error = Some(t_args(cx, "error-send", &[("details", &details)]));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Closes the window and keeps the draft, saving unsaved changes.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.status == Status::Editing && !self.saved && self.revision > 0 {
            let draft = self.current_draft(cx);
            let state = cx.global::<AppState>().clone();
            let core = state.core.clone();
            let account = self.account.clone();
            // Runs on after the window is gone.
            drop(state.run(async move {
                if let Err(error) = core.save_draft(&account, &draft).await {
                    tracing::warn!(%error, "could not save draft on close");
                }
            }));
        }
        self.status = Status::Done;
        self.autosave = None;
        cx.emit(ComposeEvent::Closed);
    }

    /// Closes the window and deletes the saved draft.
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.draft.saved_as.take() {
            self.discard_on_server(id, cx);
        }
        self.status = Status::Done;
        self.autosave = None;
        cx.emit(ComposeEvent::Closed);
    }

    fn discard_on_server(&self, id: String, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        drop(state.run(async move {
            if let Err(error) = core.discard_draft(&account, &id).await {
                tracing::warn!(%error, "could not delete draft");
            }
        }));
    }

    pub fn choose_identity(&mut self, identity_id: &str, cx: &mut Context<Self>) {
        let Some(identity) = self.identities.iter().find(|i| i.id == identity_id) else { return };
        self.draft.identity_id = identity.id.clone();
        self.draft.from = Some(identity.address());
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
            let task = state.run(async move { core.attach_file(&account, &path).await });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    this.uploading -= 1;
                    match result {
                        Ok(attachment) => {
                            this.draft.attachments.push(attachment);
                            this.changed(cx);
                        }
                        Err(error) => {
                            this.error = Some(t_args(cx, "error-generic", &[("details", &error.to_string())]))
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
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
        let status_key = match self.status {
            Status::Loading => Some("compose-loading"),
            Status::Sending => Some("compose-sending"),
            _ if self.saving => Some("compose-saving"),
            _ if self.saved => Some("compose-saved"),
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
                .child(self.field("compose-bcc", "compose-bcc", &self.bcc, cx))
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
            .children(cc_fields)
            .child(self.field("compose-subject", "compose-subject", &self.subject, cx))
            .child(
                div()
                    .id("compose-body")
                    .test_support()
                    .flex_1()
                    .min_h(px(160.))
                    .border_t_1()
                    .border_color(border)
                    .pt_2()
                    .child(
                        Textarea::new(&self.body)
                            .accessibility_id("compose-body-text")
                            .aria_label(t(cx, "compose-body"))
                            .h_full(),
                    ),
            )
            .children(self.render_attachments(cx))
            .children(error)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("compose-attach")
                            .label(t(cx, "compose-attach"))
                            .disabled(!editing)
                            .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))),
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
