//! Message list and reader for one mailbox.

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::text::TextView;
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement, Render, Role,
    SharedString, Styled, Subscription, TestSupportExt, Window, div, prelude::*, px,
};
use jiff::{Timestamp, tz::TimeZone};
use kastell_core::account::Account;
use kastell_core::html::RemoteImages;
use kastell_core::jmap::{Email, Mailbox, MailboxRole, keyword};
use kastell_core::store::ListingEntry;

use crate::compose_view::ComposeMode;
use crate::format;
use crate::i18n::{I18n, t, t_args};
use crate::reader::{self, Body, MessageView};
use crate::state::AppState;

/// How many conversations are loaded per mailbox.
pub const PAGE_SIZE: usize = 100;

/// An open conversation.
pub struct OpenThread {
    pub thread_id: String,
    pub emails: Vec<Email>,
    pub remote_images: RemoteImages,
}

/// Requests for the main window.
#[derive(Debug, Clone)]
pub enum MailViewEvent {
    Compose(ComposeMode),
    /// Messages were moved, deleted or marked; unread counts may differ.
    Changed,
}

pub struct MailView {
    account: Account,
    mailbox_id: String,
    mailboxes: Vec<Mailbox>,
    listing: Vec<ListingEntry>,
    loading: bool,
    error: Option<String>,
    thread: Option<OpenThread>,
    search: Entity<InputState>,
    /// The search shown instead of the mailbox, if any.
    searching: Option<String>,
    choosing_folder: bool,
    _search_subscription: Subscription,
}

impl EventEmitter<MailViewEvent> for MailView {}

impl MailView {
    pub fn new(account: Account, mailbox_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let core = cx.global::<AppState>().core.clone();
        let listing = core.cached_listing(account.id, &mailbox_id, PAGE_SIZE).unwrap_or_default();
        let mailboxes = core.cached_mailboxes(account.id).unwrap_or_default();
        let placeholder = t(cx, "search-placeholder");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.run_search(cx);
            }
        });
        let mut this = Self {
            account,
            mailbox_id,
            mailboxes,
            loading: listing.is_empty(),
            listing,
            error: None,
            thread: None,
            search,
            searching: None,
            choosing_folder: false,
            _search_subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    pub fn is_searching(&self) -> bool {
        self.searching.is_some()
    }

    /// Searches the account for the text in the search field.
    pub fn run_search(&mut self, cx: &mut Context<Self>) {
        let text = self.search.read(cx).value().trim().to_owned();
        if text.is_empty() {
            self.clear_search_results(cx);
            return;
        }
        self.searching = Some(text.clone());
        self.loading = true;
        self.listing.clear();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let query = text.clone();
        let task = state.run(async move { core.search(&account, &query, PAGE_SIZE).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                // Ignore results of a search that was replaced meanwhile.
                if this.searching.as_deref() != Some(text.as_str()) {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(listing) => {
                        this.listing = listing;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| state.set_value("", window, cx));
        self.clear_search_results(cx);
    }

    fn clear_search_results(&mut self, cx: &mut Context<Self>) {
        self.searching = None;
        let core = cx.global::<AppState>().core.clone();
        self.listing = core.cached_listing(self.account.id, &self.mailbox_id, PAGE_SIZE).unwrap_or_default();
        self.refresh(cx);
    }

    fn mailbox_with_role(&self, role: MailboxRole) -> Option<&Mailbox> {
        self.mailboxes.iter().find(|m| m.role == Some(role))
    }

    /// The mailbox the open conversation is shown from: the current one, or
    /// for search results the mailbox of its newest message.
    fn source_mailbox(&self, thread: &OpenThread) -> String {
        if self.searching.is_none() {
            return self.mailbox_id.clone();
        }
        thread.emails.last().and_then(|e| e.mailbox_ids.keys().next().cloned()).unwrap_or_default()
    }

    /// Moves the open conversation to another mailbox.
    pub fn move_open_thread(&mut self, to: String, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let from = self.source_mailbox(thread);
        let thread_id = thread.thread_id.clone();
        self.run_thread_action(thread_id.clone(), cx, move |core, account| async move {
            core.move_threads(&account, &[thread_id], &from, &to).await
        });
    }

    /// Moves the open conversation to the trash, or deletes it in the trash.
    pub fn delete_open_thread(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let from = self.source_mailbox(thread);
        let thread_id = thread.thread_id.clone();
        self.run_thread_action(thread_id.clone(), cx, move |core, account| async move {
            core.delete_threads(&account, &[thread_id], &from).await
        });
    }

    /// Removes the conversation from the list right away and runs the action.
    fn run_thread_action<F, Fut>(&mut self, thread_id: String, cx: &mut Context<Self>, action: F)
    where
        F: FnOnce(std::sync::Arc<kastell_core::service::Kastell>, Account) -> Fut,
        Fut: std::future::Future<Output = kastell_core::Result<()>> + Send + 'static,
    {
        let state = cx.global::<AppState>().clone();
        let task = state.run(action(state.core.clone(), self.account.clone()));
        self.listing.retain(|e| e.email.thread_id != thread_id);
        self.thread = None;
        self.choosing_folder = false;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.error = Some(error.to_string());
                }
                this.refresh(cx);
                cx.emit(MailViewEvent::Changed);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Sets or clears a keyword on the open conversation, such as unread or flagged.
    pub fn set_open_thread_keyword(&mut self, keyword: &'static str, value: bool, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let thread_id = thread.thread_id.clone();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let ids = vec![thread_id.clone()];
        let task = state.run(async move { core.set_threads_keyword(&account, &ids, keyword, value).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(changed) => {
                        let apply = |email: &mut Email| {
                            if changed.contains(&email.id) {
                                if value {
                                    email.keywords.insert(keyword.into(), true);
                                } else {
                                    email.keywords.remove(keyword);
                                }
                            }
                        };
                        if let Some(thread) = this.thread.as_mut().filter(|t| t.thread_id == thread_id) {
                            thread.emails.iter_mut().for_each(apply);
                        }
                        this.listing.iter_mut().for_each(|e| apply(&mut e.email));
                        // Marking unread closes the conversation, like in other mail apps.
                        if keyword == keyword::SEEN && !value {
                            this.thread = None;
                        }
                        cx.emit(MailViewEvent::Changed);
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_toolbar(&self, thread: &OpenThread, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let flagged = thread.emails.iter().any(Email::is_flagged);
        let source = self.source_mailbox(thread);
        let archive = self.mailbox_with_role(MailboxRole::Archive).filter(|m| m.id != source).map(|m| {
            let id = m.id.clone();
            Button::new("thread-archive")
                .label(t(cx, "action-archive"))
                .on_click(cx.listener(move |this, _, _, cx| this.move_open_thread(id.clone(), cx)))
        });
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(archive)
            .child(
                Button::new("thread-delete")
                    .label(t(cx, "action-delete"))
                    .on_click(cx.listener(|this, _, _, cx| this.delete_open_thread(cx))),
            )
            .child(
                Button::new("thread-unread")
                    .label(t(cx, "action-unread"))
                    .on_click(cx.listener(|this, _, _, cx| this.set_open_thread_keyword(keyword::SEEN, false, cx))),
            )
            .child(
                Button::new("thread-flag")
                    .label(t(cx, if flagged { "action-unflag" } else { "action-flag" }))
                    .toggled(flagged)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_open_thread_keyword(keyword::FLAGGED, !flagged, cx)),
                    ),
            )
            .child(Button::new("thread-move").label(t(cx, "action-move")).toggled(self.choosing_folder).on_click(
                cx.listener(|this, _, _, cx| {
                    this.choosing_folder = !this.choosing_folder;
                    cx.notify();
                }),
            ));
        if self.choosing_folder {
            let mut folders = div()
                .id("move-targets")
                .role(Role::List)
                .test_support()
                .aria_label(t(cx, "action-move"))
                .flex()
                .flex_wrap()
                .gap_1()
                .p_2()
                .rounded_md()
                .bg(theme.secondary);
            for mailbox in self.mailboxes.iter().filter(|m| m.id != source) {
                let id = mailbox.id.clone();
                folders = folders.child(
                    Button::new(SharedString::from(format!("move-to-{}", mailbox.id)))
                        .ghost()
                        .label(mailbox.name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| this.move_open_thread(id.clone(), cx))),
                );
            }
            row = row.child(folders);
        }
        row.into_any_element()
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let clear = self.searching.is_some().then(|| {
            Button::new("search-clear")
                .ghost()
                .label(t(cx, "search-clear"))
                .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx)))
        });
        div()
            .flex()
            .items_center()
            .gap_1()
            .p_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().flex_1().child(Input::new(&self.search).id("search").aria_label(t(cx, "search-label"))))
            .children(clear)
    }

    pub fn mailbox_id(&self) -> &str {
        &self.mailbox_id
    }

    pub fn listing(&self) -> &[ListingEntry] {
        &self.listing
    }

    pub fn open_thread(&self) -> Option<&OpenThread> {
        self.thread.as_ref()
    }

    /// Fetches the newest conversations from the server.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.searching.is_some() {
            self.run_search(cx);
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let (account, mailbox) = (self.account.clone(), self.mailbox_id.clone());
        let task = state.run(async move { core.sync_listing(&account, &mailbox, PAGE_SIZE).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.searching.is_some() {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(listing) => {
                        this.listing = listing;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens a conversation and marks its unread messages as read.
    pub fn select_thread(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let id = thread_id.clone();
        let task = state.run(async move {
            let emails: Vec<Email> = core.open_thread(&account, &id).await?;
            let unread: Vec<String> = emails.iter().filter(|e| e.is_unread()).map(|e| e.id.clone()).collect();
            if !unread.is_empty() {
                // A failure here only means the message stays unread.
                if let Err(error) = core.set_read(&account, &unread, true).await {
                    tracing::warn!(%error, "could not mark as read");
                }
            }
            Ok((emails, unread))
        });
        cx.spawn(async move |this, cx| {
            let result: kastell_core::Result<(Vec<Email>, Vec<String>)> = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((mut emails, unread)) => {
                        for email in emails.iter_mut().filter(|e| unread.contains(&e.id)) {
                            email.keywords.insert(kastell_core::jmap::keyword::SEEN.into(), true);
                        }
                        for entry in this.listing.iter_mut().filter(|e| unread.contains(&e.email.id)) {
                            entry.email.keywords.insert(kastell_core::jmap::keyword::SEEN.into(), true);
                        }
                        this.thread = Some(OpenThread { thread_id, emails, remote_images: RemoteImages::Block });
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn load_remote_images(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = &mut self.thread {
            thread.remote_images = RemoteImages::Allow;
            cx.notify();
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let language = cx.global::<I18n>().language();
        let (now, tz) = (Timestamp::now(), TimeZone::system());
        let mut list = div().id("message-list").role(Role::List).flex().flex_col().size_full().overflow_y_scroll();

        if self.listing.is_empty() {
            let key = match (self.loading, self.searching.is_some()) {
                (true, _) => "list-loading",
                (false, true) => "search-empty",
                (false, false) => "list-empty",
            };
            list = list.child(div().p_4().text_color(theme.muted_foreground).child(t(cx, key)));
        }
        for entry in &self.listing {
            let email = &entry.email;
            let thread_id = email.thread_id.clone();
            let selected = self.thread.as_ref().is_some_and(|t| t.thread_id == email.thread_id);
            let sender = email.sender().map(|a| a.display().to_owned()).unwrap_or_default();
            let subject = email.subject.clone().filter(|s| !s.trim().is_empty());
            let subject: SharedString = subject.map(Into::into).unwrap_or_else(|| t(cx, "list-no-subject"));
            let weight = if email.is_unread() { FontWeight::BOLD } else { FontWeight::NORMAL };
            let count = (entry.thread_size > 1).then(|| {
                div()
                    .text_xs()
                    .px_1()
                    .rounded_sm()
                    .bg(theme.secondary)
                    .child(entry.thread_size.to_string())
                    .id(SharedString::from(format!("count-{}", email.id)))
                    .aria_label(t_args(cx, "list-thread-count", &[("count", &entry.thread_size.to_string())]))
            });
            list = list.child(
                div()
                    .id(SharedString::from(format!("thread-{}", email.thread_id)))
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(subject.clone())
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.list_active))
                    .hover(|el| el.bg(theme.secondary))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .font_weight(weight)
                                    .truncate()
                                    .children(email.is_flagged().then(|| div().text_color(theme.warning).child("★")))
                                    .child(sender)
                                    .children(count),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).child(format::short_date(
                                &email.received_at,
                                language,
                                now,
                                &tz,
                            ))),
                    )
                    .child(div().font_weight(weight).truncate().child(subject))
                    .child(div().text_sm().text_color(theme.muted_foreground).truncate().child(email.preview.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_thread(thread_id.clone(), cx))),
            );
        }
        list
    }

    fn render_actions(email: &Email, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let compose = |mode: ComposeMode| cx.listener(move |_, _, _, cx| cx.emit(MailViewEvent::Compose(mode.clone())));
        let boxed = Box::new(email.clone());
        let mut row = div().flex().flex_wrap().gap_2();
        if email.has_keyword(kastell_core::jmap::keyword::DRAFT) {
            row = row.child(
                Button::new(SharedString::from(format!("edit-draft-{index}")))
                    .label(t(cx, "reader-edit-draft"))
                    .on_click(compose(ComposeMode::SavedDraft(boxed))),
            );
            return row.into_any_element();
        }
        row.child(
            Button::new(SharedString::from(format!("reply-{index}")))
                .label(t(cx, "reader-reply"))
                .on_click(compose(ComposeMode::Reply { original: boxed.clone(), all: false })),
        )
        .child(
            Button::new(SharedString::from(format!("reply-all-{index}")))
                .label(t(cx, "reader-reply-all"))
                .on_click(compose(ComposeMode::Reply { original: boxed.clone(), all: true })),
        )
        .child(
            Button::new(SharedString::from(format!("forward-{index}")))
                .label(t(cx, "reader-forward"))
                .on_click(compose(ComposeMode::Forward(boxed))),
        )
        .into_any_element()
    }

    fn render_message(view: MessageView, email: &Email, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let actions = Self::render_actions(email, index, cx);
        let theme = cx.theme();
        let language = cx.global::<I18n>().language();
        let header_row = |label: SharedString, value: String| {
            (!value.is_empty()).then(|| {
                div()
                    .flex()
                    .gap_2()
                    .text_sm()
                    .child(div().text_color(theme.muted_foreground).w(px(48.)).child(label))
                    .child(div().flex_1().child(value))
            })
        };
        let body = match &view.body {
            Body::Html(html) => TextView::html(SharedString::from(format!("body-{}", view.id)), html.html.clone())
                .selectable(true)
                .into_any_element(),
            Body::Preview(text) => div().child(text.clone()).into_any_element(),
        };
        let attachments = (!view.attachments.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .text_sm()
                .child(div().text_color(theme.muted_foreground).child(t(cx, "reader-attachments")))
                .children(
                    view.attachments
                        .iter()
                        .map(|name| div().px_2().rounded_sm().bg(theme.secondary).child(name.clone())),
                )
        });
        div()
            .id(SharedString::from(format!("message-{index}")))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(header_row(t(cx, "reader-from"), view.from.clone()))
                    .children(header_row(t(cx, "reader-to"), view.to.clone()))
                    .children(header_row(t(cx, "reader-cc"), view.cc.clone()))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(format::long_date(
                        &view.received_at,
                        language,
                        &TimeZone::system(),
                    ))),
            )
            .children(attachments)
            .child(body)
            .child(actions)
            .into_any_element()
    }

    fn render_reader(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some(thread) = &self.thread else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(t(cx, "reader-empty"))
                .into_any_element();
        };
        let views: Vec<MessageView> =
            thread.emails.iter().map(|e| reader::message_view(e, thread.remote_images)).collect();
        let blocked: usize = views.iter().map(MessageView::blocked_images).sum();
        let banner = (blocked > 0).then(|| {
            let text = t_args(cx, "reader-images-blocked", &[("count", &blocked.to_string())]);
            div()
                .id("images-blocked")
                .role(Role::Status)
                .test_support()
                .aria_label(text.clone())
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .p_2()
                .rounded_md()
                .bg(theme.secondary)
                .text_sm()
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    Button::new("load-images")
                        .label(t(cx, "reader-load-images"))
                        .on_click(cx.listener(|this, _, _, cx| this.load_remote_images(cx))),
                )
        });
        let subject = reader::thread_subject(&thread.emails);
        let toolbar = self.render_toolbar(thread, cx);
        let emails = thread.emails.clone();
        let messages: Vec<AnyElement> = views
            .into_iter()
            .zip(&emails)
            .enumerate()
            .map(|(i, (view, email))| Self::render_message(view, email, i, cx))
            .collect();
        div()
            .id("reader")
            .role(Role::Article)
            .test_support()
            .aria_label(SharedString::from(subject.clone()))
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .overflow_y_scroll()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(subject))
            .child(toolbar)
            .children(banner)
            .children(messages)
            .into_any_element()
    }
}

impl Render for MailView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let danger = theme.danger;
        let error = self.error.clone().map(|details| {
            let text = t_args(cx, "error-load", &[("details", &details)]);
            div()
                .id("load-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .p_2()
                .text_color(danger)
                .child(text)
        });
        div()
            .size_full()
            .flex()
            .child(
                div()
                    .w(px(360.))
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(border)
                    .child(self.render_search(cx))
                    .children(error)
                    .child(self.render_list(cx)),
            )
            .child(div().flex_1().min_w_0().h_full().child(self.render_reader(cx)))
    }
}
