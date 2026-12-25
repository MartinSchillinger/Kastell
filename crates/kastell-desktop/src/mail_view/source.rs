//! What the reader shows of a message beyond its body: the context menu,
//! the details in the header, the source and the page for the browser.

use std::sync::Arc;

use gpui_kit::base::{SelectableText, TextSelection};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::{ClipboardItem, WeakEntity};
use kastell_core::source::MessageSource;

use super::*;
use crate::incoming;
use crate::text_size::sized;

/// The source of a message, as far as it is loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceState {
    Loading,
    Loaded(Arc<MessageSource>),
    Failed(String),
}

/// What the source dialog shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceTab {
    /// The HTML of the message as the sender wrote it.
    Html,
    /// The whole message as it came from the server.
    Raw,
}

/// The source of one message, shown over the mail view.
pub struct SourceDialog {
    email_id: String,
    subject: String,
    tab: SourceTab,
    editor: Entity<EditorState>,
    /// What the editor holds: the tab and whether the source had arrived.
    shown: Option<(SourceTab, bool)>,
}

impl SourceDialog {
    pub fn tab(&self) -> SourceTab {
        self.tab
    }

    /// The text the dialog shows.
    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).value().to_string()
    }
}

/// One row of the details: a Fluent key and the value.
type DetailRow = (&'static str, String);

/// What a context menu item of a message does to the mail view.
type WindowAction = Box<dyn Fn(&mut MailView, &mut Window, &mut Context<MailView>)>;

impl MailView {
    /// The email at `message` of the open conversation, as the reader shows it.
    pub(super) fn shown_at(&self, message: usize) -> Option<Email> {
        let thread = self.thread.as_ref()?;
        Some(thread.shown_email(thread.emails.get(message)?))
    }

    /// Shows or hides the details in the header of a message. They always
    /// open without the advanced ones.
    pub fn toggle_details(&mut self, message: usize, cx: &mut Context<Self>) {
        let Some(thread) = &mut self.thread else { return };
        let Some(id) = thread.emails.get(message).map(|e| e.id.clone()) else { return };
        thread.advanced_details.remove(&id);
        if !thread.details.remove(&id) {
            thread.details.insert(id);
        }
        cx.notify();
    }

    /// Shows or hides the advanced details: the keywords and every header
    /// field, which come from the raw message.
    pub fn toggle_advanced_details(&mut self, message: usize, cx: &mut Context<Self>) {
        let Some(thread) = &mut self.thread else { return };
        let Some(id) = thread.emails.get(message).map(|e| e.id.clone()) else { return };
        if !thread.advanced_details.remove(&id) {
            thread.advanced_details.insert(id);
            self.load_source(message, cx);
        }
        cx.notify();
    }

    /// Whether the details of a message include the advanced ones.
    pub fn shows_advanced_details(&self, message: usize) -> bool {
        self.thread.as_ref().is_some_and(|t| t.emails.get(message).is_some_and(|e| t.advanced_details.contains(&e.id)))
    }

    /// Whether the header of a message shows the details.
    pub fn shows_details(&self, message: usize) -> bool {
        self.thread.as_ref().is_some_and(|t| t.emails.get(message).is_some_and(|e| t.details.contains(&e.id)))
    }

    /// The source of a message of the open conversation, as far as loaded.
    pub fn source(&self, message: usize) -> Option<&SourceState> {
        let thread = self.thread.as_ref()?;
        thread.sources.get(&thread.emails.get(message)?.id)
    }

    /// Downloads the raw message, unless it is there or on its way.
    fn load_source(&mut self, message: usize, cx: &mut Context<Self>) {
        let Some(thread) = &mut self.thread else { return };
        let Some(email) = thread.emails.get(message).cloned() else { return };
        if matches!(thread.sources.get(&email.id), Some(SourceState::Loading | SourceState::Loaded(_))) {
            return;
        }
        thread.sources.insert(email.id.clone(), SourceState::Loading);
        let (account, key) = (thread.account.clone(), thread.key.clone());
        cx.core_task(
            move |core| async move { core.message_source(&account, &email).await.map(|s| (email.id, s)) },
            move |this, result, cx| {
                let Some(thread) = this.thread.as_mut().filter(|t| t.key == key) else { return };
                match result {
                    Ok((id, source)) => {
                        thread.sources.insert(id, SourceState::Loaded(Arc::new(source)));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not load the source of a message");
                        let text = toast::error_text(&error, cx).to_string();
                        for state in thread.sources.values_mut() {
                            if *state == SourceState::Loading {
                                *state = SourceState::Failed(text.clone());
                            }
                        }
                    }
                }
                cx.notify();
            },
        );
    }

    /// Opens the source of a message over the mail view.
    pub fn show_source(&mut self, message: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(email) = self.shown_at(message) else { return };
        let editor = cx.new(|cx| EditorState::new(window, cx).soft_wrap(true));
        // Keys go to the source at once: arrows, search, Escape to close.
        window.focus(&editor.focus_handle(cx), cx);
        self.source_dialog = Some(SourceDialog {
            email_id: email.id.clone(),
            subject: email.subject.clone().unwrap_or_default(),
            tab: SourceTab::Html,
            editor,
            shown: None,
        });
        self.load_source(message, cx);
        cx.notify();
    }

    /// The source dialog, while it is open.
    pub fn source_dialog(&self) -> Option<&SourceDialog> {
        self.source_dialog.as_ref()
    }

    pub fn set_source_tab(&mut self, tab: SourceTab, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.source_dialog {
            dialog.tab = tab;
            cx.notify();
        }
    }

    pub fn close_source(&mut self, cx: &mut Context<Self>) {
        self.source_dialog = None;
        cx.notify();
    }

    /// The text of a tab of the source dialog: the HTML (of a decrypted
    /// message, from memory), or the raw message once it is loaded.
    fn source_text(&self, dialog: &SourceDialog, cx: &App) -> (String, bool) {
        let thread = self.thread.as_ref();
        let email = thread.and_then(|t| t.emails.iter().find(|e| e.id == dialog.email_id));
        let shown = thread.zip(email).map(|(t, e)| t.shown_email(e));
        let state = thread.and_then(|t| t.sources.get(&dialog.email_id));
        let loaded = match state {
            Some(SourceState::Loaded(source)) => Some(source.clone()),
            _ => None,
        };
        let pending = |key: &str| match state {
            Some(SourceState::Failed(error)) => t_args(cx, "source-failed", &[("details", error)]).to_string(),
            _ => t(cx, key).to_string(),
        };
        let decrypted = shown.as_ref().is_some_and(|e| e.has_keyword(reader::DECRYPTED));
        match dialog.tab {
            SourceTab::Html => {
                // The body of a decrypted message is not in the raw one.
                if decrypted && let Some(html) = shown.as_ref().and_then(Email::html) {
                    return (html, true);
                }
                match loaded {
                    Some(source) => match &source.html {
                        Some(html) => (html.clone(), true),
                        None => (t(cx, "source-no-html").to_string(), true),
                    },
                    None => (pending("source-loading"), false),
                }
            }
            SourceTab::Raw => match loaded {
                Some(source) if source.truncated => {
                    let size = format::file_size(source.size as u64, cx.global::<I18n>().language());
                    let note = t_args(cx, "source-truncated", &[("size", &size)]);
                    (format!("{}\n\n[{note}]", source.raw), true)
                }
                Some(source) => (source.raw.clone(), true),
                None => (pending("source-loading"), false),
            },
        }
    }

    /// Writes a message as a page of its own and opens it in the browser.
    pub fn open_in_browser(&mut self, message: usize, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let Some(email) = self.shown_at(message) else { return };
        let html = match (email.html(), email.text()) {
            (Some(html), _) => html,
            (None, Some(text)) => kastell_core::html::text_to_html(&text),
            (None, None) => kastell_core::html::text_to_html(&email.preview),
        };
        let subject = email.subject.clone().unwrap_or_default();
        let images = reader::remote_images_of(&email, thread.remote_images);
        let page = kastell_core::html::browser_page(&html, &subject, images, &thread.inline_images);
        match open_files::write_page(&format!("{}.html", safe_file_name(&email.id)), &page, cx) {
            Ok(path) => {
                cx.open_with_system(&path);
                self.last_browser_page = Some(path);
            }
            Err(error) => toast::error(t_args(cx, "error-generic", &[("details", &error.to_string())]), cx),
        }
    }

    /// The page last written for the browser.
    pub fn last_browser_page(&self) -> Option<&std::path::Path> {
        self.last_browser_page.as_deref()
    }

    /// The rendered body of a message, kept so that its text can be
    /// selected from the context menu. The text follows `html`.
    pub(super) fn body_state(&mut self, email_id: &str, html: &str, cx: &mut Context<Self>) -> Entity<TextViewState> {
        if let Some(state) = self.bodies.get(email_id) {
            state.update(cx, |state, cx| state.set_text(html, cx));
            return state.clone();
        }
        let state = cx.new(|cx| TextViewState::html(html, cx));
        self.bodies.insert(email_id.to_owned(), state.clone());
        state
    }

    /// The rendered body of a message of the open conversation.
    pub fn body(&self, message: usize) -> Option<&Entity<TextViewState>> {
        self.bodies.get(&self.thread.as_ref()?.emails.get(message)?.id)
    }

    /// Selects the whole body of a message, so that it can be copied.
    pub fn select_body(&mut self, message: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.thread.as_ref().and_then(|t| t.emails.get(message)).map(|e| e.id.clone()) else { return };
        let Some(state) = self.bodies.get(&id).cloned() else { return };
        TextSelection::clear(window, cx);
        state.update(cx, |state, cx| {
            state.select_all(cx);
            window.focus(&state.focus_handle().clone(), cx);
        });
        cx.notify();
    }

    /// The details of a message, in the order the header lists them,
    /// without the advanced ones.
    pub(super) fn detail_rows(&self, email: &Email, cx: &App) -> Vec<DetailRow> {
        let language = cx.global::<I18n>().language();
        let tz = TimeZone::system();
        let addresses = |list: Option<&Vec<Address>>| format::address_list(list);
        let ids = |list: Option<&Vec<String>>| {
            list.map(|ids| ids.iter().map(|id| format!("<{id}>")).collect::<Vec<_>>().join(" ")).unwrap_or_default()
        };
        let account = self.thread.as_ref().and_then(|thread| self.folder(thread.account.id));
        let mailboxes = account.map(|folder| folder.mailboxes.as_slice()).unwrap_or_default();
        let folders = email
            .mailbox_ids
            .iter()
            .filter(|(_, on)| **on)
            .map(|(id, _)| match mailboxes.iter().find(|m| &m.id == id) {
                Some(mailbox) => folder_name(mailbox, mailboxes, cx),
                None => id.clone().into(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let rows: [DetailRow; 12] = [
            ("reader-from", addresses(email.from.as_ref())),
            ("details-reply-to", addresses(email.reply_to.as_ref())),
            ("reader-to", addresses(email.to.as_ref())),
            ("reader-cc", addresses(email.cc.as_ref())),
            ("details-bcc", addresses(email.bcc.as_ref())),
            ("details-sent", email.sent_at.as_deref().map(|d| format::full_date(d, language, &tz)).unwrap_or_default()),
            ("details-received", format::full_date(&email.received_at, language, &tz)),
            ("details-message-id", ids(email.message_id.as_ref())),
            ("details-in-reply-to", ids(email.in_reply_to.as_ref())),
            ("details-references", ids(email.references.as_ref())),
            ("details-size", if email.size > 0 { format::file_size(email.size, language) } else { String::new() }),
            ("details-folders", folders),
        ];
        rows.into_iter().filter(|(_, value)| !value.is_empty()).collect()
    }

    /// The details of a message, below its header.
    pub(super) fn render_details(&self, email: &Email, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let rows = self.detail_rows(email, cx);
        let row = |id: String, label: SharedString, value: String| {
            div()
                .id(SharedString::from(id.clone()))
                .test_support()
                .aria_label(SharedString::from(format!("{label}: {value}")))
                .flex()
                .gap_3()
                .text_sm()
                .min_w_0()
                .child(div().w(sized(150.)).flex_none().text_color(theme.muted_foreground).child(label))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(SelectableText::new(SharedString::from(format!("{id}-text")), value)),
                )
        };
        let mut list = div()
            .id(SharedString::from(format!("details-{index}")))
            .role(Role::Group)
            .test_support()
            .aria_label(t(cx, "details-title"))
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded(theme.radius)
            .bg(theme.muted);
        for (key, value) in rows {
            list = list.child(row(format!("details-{index}-{key}"), t(cx, key), value));
        }
        let advanced = self.shows_advanced_details(index);
        let toggle = Button::new(SharedString::from(format!("details-advanced-{index}")))
            .ghost()
            .small()
            .icon(Icon::new(if advanced { IconName::ChevronDown } else { IconName::ChevronRight }))
            .label(t(cx, "details-advanced"))
            .aria_expanded(advanced)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_advanced_details(index, cx)))
            .access_key(t(cx, "details-advanced"));
        // Moved left by its padding, so that its arrow lines up with the labels.
        list = list.child(div().flex().ml_neg_2().child(toggle));
        if !advanced {
            return list.into_any_element();
        }
        let keywords =
            email.keywords.iter().filter(|(k, on)| **on && !k.starts_with("$kastell")).map(|(k, _)| k.as_str());
        let keywords = keywords.collect::<Vec<_>>().join(", ");
        if !keywords.is_empty() {
            let key = "details-keywords";
            list = list.child(row(format!("details-{index}-{key}"), t(cx, key), keywords));
        }
        let headers: AnyElement = match self.source(index) {
            Some(SourceState::Loaded(source)) => div()
                .flex()
                .flex_col()
                .gap_1()
                .children(source.headers.iter().enumerate().map(|(i, header)| {
                    row(format!("header-{index}-{i}"), SharedString::from(header.name.clone()), header.value.clone())
                }))
                .into_any_element(),
            Some(SourceState::Failed(error)) => {
                let text = t_args(cx, "source-failed", &[("details", error)]);
                div()
                    .id(SharedString::from(format!("details-headers-error-{index}")))
                    .role(Role::Alert)
                    .test_support()
                    .aria_label(text.clone())
                    .text_sm()
                    .text_color(theme.danger)
                    .child(text)
                    .into_any_element()
            }
            _ => div().text_sm().text_color(theme.muted_foreground).child(t(cx, "source-loading")).into_any_element(),
        };
        list.child(
            div()
                .pt_2()
                .mt_1()
                .border_t_1()
                .border_color(theme.border)
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(t(cx, "details-headers")),
        )
        .child(headers)
        .into_any_element()
    }

    /// The source dialog over the mail view, while it is open.
    pub(super) fn render_source_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.source_dialog.as_ref()?;
        let (text, loaded) = self.source_text(dialog, cx);
        let (tab, editor) = (dialog.tab, dialog.editor.clone());
        if dialog.shown != Some((tab, loaded)) {
            editor.update(cx, |editor, cx| editor.set_value(text, window, cx));
            if let Some(dialog) = &mut self.source_dialog {
                dialog.shown = Some((tab, loaded));
            }
        }
        let dialog = self.source_dialog.as_ref()?;
        let theme = cx.theme().clone();
        let title = t_args(cx, "source-title", &[("subject", &dialog.subject)]);
        let tab_button = |id: &'static str, key: &str, value: SourceTab, cx: &mut Context<Self>| {
            let button = Button::new(id)
                .small()
                .label(t(cx, key))
                .on_click(cx.listener(move |this, _, _, cx| this.set_source_tab(value, cx)));
            if tab == value { button.primary() } else { button.ghost() }.access_key(t(cx, key))
        };
        Some(
            crate::modal::backdrop(cx)
                .child(
                    div()
                        .id("source-dialog")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(title.clone())
                        .key_context("SourceDialog")
                        .on_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, _, cx| {
                            if event.keystroke.key == "escape" {
                                this.close_source(cx);
                                cx.stop_propagation();
                            }
                        }))
                        .w(gpui_kit::relative(0.9))
                        .h(gpui_kit::relative(0.9))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title),
                                )
                                .child(tab_button("source-tab-html", "source-html", SourceTab::Html, cx))
                                .child(tab_button("source-tab-raw", "source-raw", SourceTab::Raw, cx))
                                .child(
                                    Button::new("source-close")
                                        .ghost()
                                        .small()
                                        .icon(Icon::new(IconName::Close))
                                        .tooltip(t(cx, "dialog-close"))
                                        .on_click(cx.listener(|this, _, _, cx| this.close_source(cx)))
                                        .access_key(t(cx, "dialog-close")),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .font_family(theme.mono_font_family.clone())
                                .text_sm()
                                .child(Editor::new(&editor).readonly(true).h_full().aria_label(t(cx, "source-text"))),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// The context menu of a message in the reader.
pub(super) fn message_menu(
    menu: PopupMenu,
    view: &WeakEntity<MailView>,
    message: usize,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = view.upgrade() else { return menu };
    let this = entity.read(cx);
    let Some(email) = this.shown_at(message) else { return menu };
    let details = this.shows_details(message);
    // Taken now: a click into the menu may clear the selection.
    let selected = TextSelection::selected_text(window, cx).trim().to_string();
    let item = |key: &str, icon: IconName, cx: &App| PopupMenuItem::new(t(cx, key)).icon(Icon::new(icon));
    let act = {
        let view = view.clone();
        move |f: WindowAction| {
            let view = view.clone();
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| f(this, window, cx)).ok();
            }
        }
    };
    let compose = |mode: ComposeMode| -> WindowAction { Box::new(move |this, _, cx| this.compose(mode.clone(), cx)) };
    if let Some(link) = entity.read(cx).link_for_menu(message, window) {
        return super::links::link_menu(menu, view, link, selected, cx);
    }
    let mut menu = menu.accessibility_label(t(cx, "message-menu"));
    if let Some(code) = reader::security_code(&email) {
        menu = menu
            .item(item("code-copy", IconName::Copy, cx).on_click(
                move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| incoming::copy_code(&code, cx),
            ));
    }
    menu = menu
        .item(item("menu-copy", IconName::Copy, cx).disabled(selected.is_empty()).on_click(
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                cx.write_to_clipboard(ClipboardItem::new_string(selected.clone()));
            },
        ))
        .item(
            item("menu-select-all", IconName::ScanText, cx)
                .on_click(act(Box::new(move |this, window, cx| this.select_body(message, window, cx)))),
        )
        .separator();
    let boxed = Box::new(email.clone());
    if email.has_keyword(keyword::DRAFT) {
        menu = menu.item(
            item("reader-edit-draft", IconName::SquarePen, cx)
                .on_click(act(compose(ComposeMode::SavedDraft(boxed.clone(), Vec::new())))),
        );
    } else {
        menu = menu
            .item(
                item("reader-reply", IconName::Reply, cx)
                    .on_click(act(compose(ComposeMode::Reply { original: boxed.clone(), all: false }))),
            )
            .item(
                item("reader-reply-all", IconName::ReplyAll, cx)
                    .on_click(act(compose(ComposeMode::Reply { original: boxed.clone(), all: true }))),
            )
            .item(
                item("reader-forward", IconName::Forward, cx)
                    .on_click(act(compose(ComposeMode::Forward(boxed, Vec::new())))),
            );
    }
    menu.separator()
        .item(
            item(if details { "details-hide" } else { "details-show" }, IconName::Info, cx)
                .on_click(act(Box::new(move |this, _, cx| this.toggle_details(message, cx)))),
        )
        .item(
            item("menu-source", IconName::CodeXml, cx)
                .on_click(act(Box::new(move |this, window, cx| this.show_source(message, window, cx)))),
        )
        .item(
            item("menu-browser", IconName::Globe, cx)
                .on_click(act(Box::new(move |this, _, cx| this.open_in_browser(message, cx)))),
        )
        .item(
            item("print", IconName::Printer, cx)
                .on_click(act(Box::new(move |this, _, cx| this.print_message(message, cx)))),
        )
}
