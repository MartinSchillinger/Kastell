//! Message list and reader for one mailbox.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, AppContext, Context, Entity, EventEmitter, Focusable, FontWeight,
    IntoElement, ParentElement, Pixels, Render, Role, ScrollHandle, SharedString, Styled, Subscription, Task,
    TestSupportExt, Window, div, ease_in_out, prelude::*,
};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use kastell_core::account::{Account, AccountId};
use kastell_core::compose::Attachment;
use kastell_core::crypto::pgp_mime::Opened;
use kastell_core::html::{InlineImages, RemoteImages};
use kastell_core::list_view::{ListOptions, QuickFilter};
use kastell_core::model::{Address, Contact, Email, Invitation, Mailbox, MailboxRole, Method, Reply, keyword};
use kastell_core::store::ListingEntry;

use crate::a11y::Pressable;
use crate::compose_view::ComposeMode;
use crate::folder_name::folder_name;
use crate::format;
use crate::i18n::{self, I18n, t, t_args};
use crate::list_selection::ListSelection;
use crate::list_settings::{Density, QuickAction, list_settings, update_list_settings};
use crate::loading;
use crate::main_window::avatar;
use crate::open_files;
use crate::reader::{self, Body, MessageView, message_view};
use crate::state::{AppState, CoreTask};
use crate::text_size::{SmallestText as _, sized};
use crate::theme;
use crate::toast;

mod actions;
mod bar;
mod inline_images;
mod links;
mod list;
mod printing;
mod selection;
mod source;
mod thread;
pub use actions::{ThreadAction, ThreadActionKind};
pub use selection::BulkAction;
pub use source::{SourceDialog, SourceState, SourceTab};

/// How many conversations are loaded per mailbox, and how many more each
/// time the list is scrolled to its end.
pub const PAGE_SIZE: usize = 100;

/// The most conversations a refresh of the list asks for, however far it
/// was scrolled (JMAP servers cap how many objects one call returns).
const MAX_REFRESH: usize = 500;

/// Whether older conversations can be loaded below the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Older {
    /// Perhaps: the last load was a full page.
    Maybe,
    Loading,
    /// The list shows all there is.
    None,
}

/// An open conversation.
pub struct OpenThread {
    pub thread_id: String,
    pub emails: Vec<Email>,
    pub remote_images: RemoteImages,
    /// The embedded (`cid:`) images of its messages, as far as loaded.
    pub inline_images: InlineImages,
    /// Signed or encrypted messages, by email id, as far as they are opened.
    pub protected: HashMap<String, Protected>,
    /// Meeting invitations, by email id, as far as they are read.
    pub invitations: HashMap<String, Invitation>,
    /// The email whose invitation is being answered.
    pub answering: Option<String>,
    /// The messages whose header shows the details, by email id.
    pub details: HashSet<String>,
    /// Those of them that also show the advanced details, by email id.
    pub advanced_details: HashSet<String>,
    /// The sources of messages (raw message, header fields), by email id,
    /// as far as asked for.
    pub sources: HashMap<String, SourceState>,
}

/// A signed or encrypted message of the open conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protected {
    Opening,
    Opened(Opened),
    Failed(String),
}

impl OpenThread {
    pub fn new(thread_id: String, emails: Vec<Email>) -> Self {
        Self {
            thread_id,
            emails,
            remote_images: RemoteImages::Block,
            inline_images: InlineImages::default(),
            protected: HashMap::new(),
            invitations: HashMap::new(),
            answering: None,
            details: HashSet::new(),
            advanced_details: HashSet::new(),
            sources: HashMap::new(),
        }
    }

    /// The emails as the reader shows them: opened messages decrypted.
    pub fn shown(&self) -> Vec<Email> {
        self.emails.iter().map(|email| self.shown_email(email)).collect()
    }

    fn shown_email(&self, email: &Email) -> Email {
        match self.protected.get(&email.id) {
            Some(Protected::Opened(opened)) => reader::with_opened(email, opened),
            _ => email.clone(),
        }
    }
}

/// Requests for the main window.
#[derive(Debug, Clone)]
pub enum MailViewEvent {
    Compose(ComposeMode),
    /// Move, delete or report conversations. The list no longer shows them.
    Act(ThreadAction),
    /// Messages were marked; unread counts may differ.
    Changed,
    /// Show the contact of this address, or start one.
    ShowContact(Address),
    /// An invitation was answered: the calendar changed.
    CalendarChanged,
    /// Search another account for the same text.
    SearchIn {
        account: AccountId,
        text: String,
    },
    /// Pick a folder of the file storage to save an attachment in.
    SaveToFiles {
        message: usize,
        index: usize,
    },
}

/// The cached list of a mailbox in the view shown, for showing something
/// right away while the server is asked.
fn cached_listing(
    core: &kastell_core::service::Kastell,
    account: &Account,
    mailbox_id: &str,
    options: ListOptions,
    limit: usize,
    cx: &mut App,
) -> Vec<ListingEntry> {
    let mut list = toast::stored(core.cached_view(account.id, mailbox_id, options, limit), cx).unwrap_or_default();
    // The cache keeps pages one after the other: see `MailView::sort_older`.
    newest_first(&mut list);
    core.without_leaving(account.id, Some(mailbox_id), Instant::now(), list)
}

fn newest_first(list: &mut [ListingEntry]) {
    list.sort_by(|a, b| b.email.received_at.cmp(&a.email.received_at));
}

/// The cached pinned conversations of a mailbox, like [`cached_listing`].
fn cached_pinned(
    core: &kastell_core::service::Kastell,
    account: &Account,
    mailbox_id: &str,
    options: ListOptions,
    cx: &mut App,
) -> Vec<ListingEntry> {
    let list = toast::stored(core.cached_pinned(account.id, mailbox_id, options.grouped), cx).unwrap_or_default();
    core.without_leaving(account.id, Some(mailbox_id), Instant::now(), list)
}

/// Whether two loads of a conversation hold the same messages.
fn same_messages(a: &[Email], b: &[Email]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.id == b.id)
}

/// What the reply items of the context menu write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyKind {
    Reply,
    ReplyAll,
    Forward,
}

/// An answer that waits until its conversation is loaded.
struct PendingReply {
    thread_id: String,
    /// The message to answer; `None` for the latest one.
    email_id: Option<String>,
    kind: ReplyKind,
}

/// What a context menu item does to the mail view.
type MenuAction = Box<dyn Fn(&mut MailView, &mut Context<MailView>)>;

/// The context menu of a row of the list (right click, or Shift+F10 and
/// the menu key on a focused row).
fn list_menu(
    menu: PopupMenu,
    view: &gpui_kit::WeakEntity<MailView>,
    thread_id: &str,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = view.upgrade() else { return menu };
    let this = entity.read(cx);
    let targets = this.menu_targets(thread_id);
    let entries: Vec<&ListingEntry> =
        this.rows().into_iter().map(|(e, _)| e).filter(|e| targets.contains(&e.email.thread_id)).collect();
    let any_unread = entries.iter().any(|e| e.email.is_unread());
    let all_flagged = !entries.is_empty() && entries.iter().all(|e| e.email.is_flagged());
    let all_pinned = !targets.is_empty() && targets.iter().all(|id| this.is_pinned(id));
    let source = if this.searching.is_none() { Some(this.mailbox_id.clone()) } else { None };
    let archive =
        this.mailbox_with_role(MailboxRole::Archive).filter(|m| Some(&m.id) != source.as_ref()).map(|m| m.id.clone());
    let in_junk = source.as_ref().is_some_and(|s| this.is_junk(s));
    let folders: Vec<(String, SharedString, Option<MailboxRole>)> = this
        .mailboxes
        .iter()
        .filter(|m| Some(&m.id) != source.as_ref())
        .map(|m| (m.id.clone(), folder_name(m, &this.mailboxes, cx), m.role))
        .collect();
    let item = |key: &str, icon: IconName, cx: &App| PopupMenuItem::new(t(cx, key)).icon(Icon::new(icon));
    let act = {
        let view = view.clone();
        move |f: MenuAction| {
            let view = view.clone();
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| f(this, cx)).ok();
            }
        }
    };
    let mut menu = menu.accessibility_label(t(cx, "list-menu"));
    if targets.len() == 1 {
        for (key, icon, kind) in [
            ("reader-reply", IconName::Reply, ReplyKind::Reply),
            ("reader-reply-all", IconName::ReplyAll, ReplyKind::ReplyAll),
            ("reader-forward", IconName::Forward, ReplyKind::Forward),
        ] {
            let id = thread_id.to_owned();
            menu = menu.item(
                item(key, icon, cx).on_click(act(Box::new(move |this, cx| this.answer_thread(id.clone(), kind, cx)))),
            );
        }
        menu = menu.separator();
    }
    let (read_key, read_value) = if any_unread { ("selection-read", true) } else { ("action-unread", false) };
    let ids = targets.clone();
    menu =
        menu.item(item(read_key, IconName::MailOpen, cx).on_click(act(Box::new(move |this, cx| {
            this.set_threads_keyword(ids.clone(), keyword::SEEN, read_value, cx)
        }))));
    let (flag_key, flag_value) = if all_flagged { ("action-unflag", false) } else { ("action-flag", true) };
    let ids = targets.clone();
    menu = menu.item(item(flag_key, IconName::Star, cx).on_click(act(Box::new(move |this, cx| {
        this.set_threads_keyword(ids.clone(), keyword::FLAGGED, flag_value, cx)
    }))));
    let (pin_key, pin_icon, pin_value) =
        if all_pinned { ("action-unpin", IconName::PinOff, false) } else { ("action-pin", IconName::Pin, true) };
    let ids = targets.clone();
    menu = menu.item(item(pin_key, pin_icon, cx).on_click(act(Box::new(move |this, cx| {
        this.set_threads_keyword(ids.clone(), keyword::PINNED, pin_value, cx)
    }))));
    menu = menu.separator();
    let move_ids = targets.clone();
    let move_act = act.clone();
    menu = menu.submenu_with_icon(
        Some(Icon::new(IconName::FolderInput)),
        t(cx, "selection-move"),
        window,
        cx,
        move |mut submenu, _, cx| {
            for (id, name, role) in &folders {
                let (to, ids) = (id.clone(), move_ids.clone());
                submenu = submenu.item(
                    PopupMenuItem::new(name.clone())
                        .icon(Icon::new(crate::main_window::mailbox_icon(*role)))
                        .on_click(move_act(Box::new(move |this, cx| this.move_threads(ids.clone(), to.clone(), cx)))),
                );
            }
            let _ = cx;
            submenu
        },
    );
    if let Some(to) = archive {
        let ids = targets.clone();
        menu = menu.item(
            item("action-archive", IconName::Archive, cx)
                .on_click(act(Box::new(move |this, cx| this.move_threads(ids.clone(), to.clone(), cx)))),
        );
    }
    let ids = targets.clone();
    menu = menu.item(
        item(
            if in_junk { "action-not-junk" } else { "action-junk" },
            if in_junk { IconName::ShieldCheck } else { IconName::ShieldAlert },
            cx,
        )
        .on_click(act(Box::new(move |this, cx| this.mark_junk(ids.clone(), !in_junk, cx)))),
    );
    let ids = targets;
    menu.item(
        item("action-delete", IconName::Trash, cx)
            .danger()
            .on_click(act(Box::new(move |this, cx| this.delete_threads(ids.clone(), cx)))),
    )
}

/// Conversations dragged from the list onto a folder.
#[derive(Debug, Clone)]
pub struct DraggedThreads {
    pub account: kastell_core::account::AccountId,
    pub thread_ids: Vec<String>,
    /// What the drag shows: the subject, or how many are dragged.
    pub label: SharedString,
}

/// The small card that follows the pointer while dragging.
pub struct DragPreview(pub SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_card(IconName::Mail, self.0.clone(), cx)
    }
}

pub(crate) fn drag_card(icon: IconName, label: SharedString, cx: &App) -> gpui_kit::Div {
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .gap_2()
        .max_w(sized(280.))
        .px_3()
        .py_1p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .text_sm()
        .shadow_md()
        .child(Icon::new(icon).small().text_color(theme.primary))
        .child(div().truncate().child(label))
}

/// A file name for an attachment that cannot leave the folder it is saved
/// in: no path separators, no control or invisible characters, never empty.
pub fn safe_file_name(name: &str) -> String {
    let cleaned: String =
        crate::incoming::without_hidden(name)
            .chars()
            .map(|c| {
                if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                    '_'
                } else {
                    c
                }
            })
            .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() { "attachment".to_owned() } else { cleaned.to_owned() }
}

/// The name an attachment is saved under.
/// What a message shows besides its header and body.
struct MessageParts {
    protection: Option<AnyElement>,
    invitation: Option<AnyElement>,
    attachments: Option<AnyElement>,
    /// The rendered body, if the message has one.
    body: Option<Entity<TextViewState>>,
    /// The details of the message, when the header shows them.
    details: Option<AnyElement>,
}

fn attachment_file_name(part: &kastell_core::model::BodyPart) -> String {
    safe_file_name(part.name.as_deref().unwrap_or_default())
}

/// The preview on one line: the server keeps the line breaks and blank
/// lines of the body (greetings, signatures), which made list rows tall.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The contact with this email address, if there is one.
pub fn contact_for<'a>(contacts: &'a [Contact], address: &str) -> Option<&'a Contact> {
    contacts.iter().find(|c| c.emails().iter().any(|e| e.address.eq_ignore_ascii_case(address)))
}

/// What the tooltip over a sender shows: the contact's details, or the
/// address with a hint that it is not a contact yet.
fn sender_tooltip(
    contact: Option<&Contact>,
    sender: &str,
    address: &str,
    hint: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyView {
    let (title, details): (String, Vec<String>) = match contact {
        Some(contact) => {
            let mut details: Vec<String> = contact.organization().into_iter().collect();
            details.extend(contact.emails().into_iter().map(|e| e.address));
            details.extend(contact.phones().into_iter().map(|p| p.number));
            (contact.display_name(), details)
        }
        None => (sender.to_owned(), vec![address.to_owned()]),
    };
    Tooltip::element(move |_, cx| {
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .max_w(sized(320.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
            .children(details.iter().map(|line| div().text_sm().child(line.clone())))
            .children(
                hint.clone().map(|hint| div().pt_1().text_smallest(cx).text_color(theme.muted_foreground).child(hint)),
            )
    })
    .build(window, cx)
}

pub struct MailView {
    account: Account,
    /// Whether the account keeps files on the server to save attachments in.
    files: bool,
    mailbox_id: String,
    mailboxes: Vec<Mailbox>,
    listing: Vec<ListingEntry>,
    /// The pinned conversations of the mailbox (or pinned messages, when
    /// the list shows every message on its own), shown above all others.
    pinned: Vec<ListingEntry>,
    loading: bool,
    /// How many conversations the list asks for: a page more each time it
    /// is scrolled to its end.
    limit: usize,
    older: Older,
    /// Counts pages added at the end, so that a refresh that started
    /// before one of them does not cut the list back.
    older_pages: u64,
    error: Option<String>,
    thread: Option<OpenThread>,
    /// The conversation being loaded from the server; the reader shows a
    /// placeholder until it arrives.
    opening: Option<String>,
    search: Entity<InputState>,
    /// The search shown instead of the mailbox, if any.
    searching: Option<String>,
    /// Matches of the search in the local index of the other accounts:
    /// account, its name, conversations found.
    elsewhere: Vec<(AccountId, String, usize)>,
    choosing_folder: bool,
    /// The account's contacts, for the details over a sender.
    contacts: Vec<Contact>,
    /// Quick filter and grouping of the list, as last chosen.
    options: ListOptions,
    density: Density,
    view_menu_open: bool,
    /// The message chosen in the list when it shows every message on its own.
    selected_email: Option<String>,
    last_attachment: Option<std::path::PathBuf>,
    /// The attachment that could start a program and is only opened after
    /// another click: email id, attachment index.
    risky_attachment: Option<(String, usize)>,
    /// The conversations chosen for an action on all of them.
    checked: ListSelection,
    /// An answer asked for from the context menu, written once the
    /// conversation is loaded.
    pending_reply: Option<PendingReply>,
    /// The row under the mouse: it shows its quick actions in place of the time.
    hovered_row: Option<String>,
    /// The row the mouse just left: its time fades back in.
    left_row: Option<String>,
    /// The rendered bodies of the open conversation, by email id.
    bodies: HashMap<String, Entity<TextViewState>>,
    /// The link under the pointer in one of them.
    pointed_link: links::PointedLink,
    /// The source of a message, shown over the mail view.
    source_dialog: Option<SourceDialog>,
    last_browser_page: Option<std::path::PathBuf>,
    /// Where the message list is scrolled to; its scrollbar follows it.
    list_scroll: ScrollHandle,
    /// The row that stays where it is although messages were added above it,
    /// and how far below the top of the list it ended before.
    keep_place: Option<(String, Pixels)>,
    /// The day the dates in the list were last shown for.
    today: Date,
    _day_changes: Task<()>,
    _search_subscription: Subscription,
}

impl EventEmitter<MailViewEvent> for MailView {}

/// How long the time and the quick actions of a row take to fade in.
const QUICK_FADE: std::time::Duration = std::time::Duration::from_millis(150);

/// How often the list checks whether a new day began.
pub const DAY_CHECK: std::time::Duration = std::time::Duration::from_secs(30);

fn local_day(cx: &App) -> Date {
    crate::clock::now(cx).to_zoned_datetime(TimeZone::system()).date()
}

impl MailView {
    pub fn new(account: Account, mailbox_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let core = cx.global::<AppState>().core.clone();
        let settings = list_settings(cx);
        let listing = cached_listing(&core, &account, &mailbox_id, settings.options, PAGE_SIZE, cx);
        let pinned = cached_pinned(&core, &account, &mailbox_id, settings.options, cx);
        let mailboxes = toast::stored(core.cached_mailboxes(account.id), cx).unwrap_or_default();
        let contacts = toast::stored(core.cached_contacts(account.id), cx).unwrap_or_default();
        let search = cx.new(|cx| i18n::placeholder(InputState::new(window, cx), "search-placeholder", window, cx));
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
            older: if listing.len() >= PAGE_SIZE { Older::Maybe } else { Older::None },
            listing,
            pinned,
            limit: PAGE_SIZE,
            older_pages: 0,
            error: None,
            thread: None,
            opening: None,
            search,
            searching: None,
            elsewhere: Vec::new(),
            choosing_folder: false,
            contacts,
            options: settings.options,
            density: settings.density,
            view_menu_open: false,
            selected_email: None,
            last_attachment: None,
            risky_attachment: None,
            files: false,
            checked: ListSelection::default(),
            pending_reply: None,
            hovered_row: None,
            left_row: None,
            bodies: HashMap::new(),
            pointed_link: links::PointedLink::default(),
            source_dialog: None,
            last_browser_page: None,
            list_scroll: ScrollHandle::new(),
            keep_place: None,
            today: local_day(cx),
            _day_changes: Self::follow_the_day(cx),
            _search_subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    /// Shows the list again when a new day begins. Asking for the time now
    /// and then also works after the computer slept, or moved to another
    /// time zone.
    fn follow_the_day(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DAY_CHECK).await;
                let alive = this.update(cx, |this, cx| {
                    let today = local_day(cx);
                    if std::mem::replace(&mut this.today, today) != today {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        })
    }

    /// The row under the mouse, if any.
    pub fn hovered_row(&self) -> Option<&str> {
        self.hovered_row.as_deref()
    }

    /// Follows the mouse over the rows of the list.
    pub fn hover_row(&mut self, row: &str, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.hovered_row = Some(row.to_owned());
        } else if self.hovered_row.as_deref() == Some(row) {
            self.hovered_row = None;
            self.left_row = Some(row.to_owned());
        } else {
            return;
        }
        cx.notify();
    }

    /// Runs a quick action of a row on that row's conversation.
    pub fn run_quick_action(&mut self, action: QuickAction, thread_id: String, cx: &mut Context<Self>) {
        let entries: Vec<&ListingEntry> =
            self.rows().into_iter().map(|(e, _)| e).filter(|e| e.email.thread_id == thread_id).collect();
        let unread = entries.iter().any(|e| e.email.is_unread());
        let flagged = !entries.is_empty() && entries.iter().all(|e| e.email.is_flagged());
        let pinned = self.is_pinned(&thread_id);
        let ids = vec![thread_id.clone()];
        match action {
            QuickAction::Reply => self.answer_thread(thread_id, ReplyKind::Reply, cx),
            QuickAction::ReplyAll => self.answer_thread(thread_id, ReplyKind::ReplyAll, cx),
            QuickAction::Read => self.set_threads_keyword(ids, keyword::SEEN, unread, cx),
            QuickAction::Flag => self.set_threads_keyword(ids, keyword::FLAGGED, !flagged, cx),
            QuickAction::Pin => self.set_threads_keyword(ids, keyword::PINNED, !pinned, cx),
            QuickAction::Archive => {
                if let Some(archive) = self.quick_archive() {
                    self.move_threads(ids, archive, cx);
                }
            }
            QuickAction::Junk => {
                let in_junk = self.searching.is_none() && self.is_junk(&self.mailbox_id);
                self.mark_junk(ids, !in_junk, cx);
            }
            QuickAction::Delete => self.delete_threads(ids, cx),
        }
    }

    /// Where the archive quick action moves to: the archive, unless the list
    /// already shows it.
    fn quick_archive(&self) -> Option<String> {
        let source = if self.searching.is_none() { Some(&self.mailbox_id) } else { None };
        self.mailbox_with_role(MailboxRole::Archive).filter(|m| Some(&m.id) != source).map(|m| m.id.clone())
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn is_searching(&self) -> bool {
        self.searching.is_some()
    }

    /// Searches the account for the text in the search field: the local
    /// index answers at once, the server completes it.
    pub fn run_search(&mut self, cx: &mut Context<Self>) {
        let text = self.search.read(cx).value().trim().to_owned();
        if text.is_empty() {
            self.clear_search_results(cx);
            return;
        }
        // The results of another search show other conversations. What was
        // chosen before must not stay chosen out of sight.
        if self.searching.as_deref() != Some(text.as_str()) {
            self.checked.clear();
        }
        self.searching = Some(text.clone());
        self.loading = true;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let found = core.search_local(self.account.id, &text, PAGE_SIZE);
        let asked = Instant::now();
        let found = toast::stored(found, cx).unwrap_or_default();
        self.listing = core.without_leaving(self.account.id, None, asked, found);
        let names: Vec<(AccountId, String)> = toast::stored(core.accounts(), cx)
            .unwrap_or_default()
            .into_iter()
            .map(|a| (a.id, a.display_name))
            .collect();
        self.elsewhere = toast::stored(core.search_elsewhere(self.account.id, &text), cx)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(id, count)| names.iter().find(|(n, _)| *n == id).map(|(_, name)| (id, name.clone(), count)))
            .collect();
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
                        let core = &cx.global::<AppState>().core;
                        this.listing = core.without_leaving(this.account.id, None, asked, listing);
                        this.error = None;
                    }
                    Err(error) => this.error = Some(load_error("search", &error, cx)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Puts `text` into the search field and searches for it.
    pub fn search_for(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
        self.run_search(cx);
    }

    /// The other accounts whose local index has matches for the search.
    pub fn matches_elsewhere(&self) -> &[(AccountId, String, usize)] {
        &self.elsewhere
    }

    pub fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| state.set_value("", window, cx));
        self.clear_search_results(cx);
    }

    fn clear_search_results(&mut self, cx: &mut Context<Self>) {
        if self.searching.take().is_some() {
            self.checked.clear();
        }
        self.elsewhere.clear();
        let core = cx.global::<AppState>().core.clone();
        self.limit = PAGE_SIZE;
        self.listing = cached_listing(&core, &self.account, &self.mailbox_id, self.options, self.limit, cx);
        self.pinned = cached_pinned(&core, &self.account, &self.mailbox_id, self.options, cx);
        self.refresh(cx);
    }

    pub fn options(&self) -> ListOptions {
        self.options
    }

    pub fn density(&self) -> Density {
        self.density
    }

    pub fn is_view_menu_open(&self) -> bool {
        self.view_menu_open
    }

    pub fn toggle_view_menu(&mut self, cx: &mut Context<Self>) {
        self.view_menu_open = !self.view_menu_open;
        cx.notify();
    }

    /// Shows the list with another quick filter or grouping, and keeps the
    /// choice for every mailbox and the next start.
    pub fn set_options(&mut self, options: ListOptions, cx: &mut Context<Self>) {
        if options == self.options {
            return;
        }
        self.options = options;
        self.checked.clear();
        update_list_settings(cx, |settings| settings.options = options);
        if self.searching.is_none() {
            let core = cx.global::<AppState>().core.clone();
            self.limit = PAGE_SIZE;
            self.listing = cached_listing(&core, &self.account, &self.mailbox_id, options, self.limit, cx);
            self.pinned = cached_pinned(&core, &self.account, &self.mailbox_id, options, cx);
            self.loading = true;
            self.refresh(cx);
        }
        cx.notify();
    }

    pub fn set_density(&mut self, density: Density, cx: &mut Context<Self>) {
        self.density = density;
        update_list_settings(cx, |settings| settings.density = density);
        cx.notify();
    }

    /// The shown folder may have a new id, after it or one above it was
    /// moved or renamed.
    pub fn follow_mailbox(&mut self, ids: &kastell_core::model::RenamedMailboxes, cx: &mut Context<Self>) {
        if let Some(new) = ids.get(&self.mailbox_id) {
            self.mailbox_id.clone_from(new);
            // The messages have new ids, too.
            self.refresh(cx);
        }
    }

    /// New folder data from a sync, for the unread count and move targets.
    pub fn set_mailboxes(&mut self, mailboxes: Vec<Mailbox>, cx: &mut Context<Self>) {
        self.mailboxes = mailboxes;
        cx.notify();
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn mailbox_id(&self) -> &str {
        &self.mailbox_id
    }

    /// The folders of the account.
    pub fn mailboxes(&self) -> &[Mailbox] {
        &self.mailboxes
    }

    pub fn listing(&self) -> &[ListingEntry] {
        &self.listing
    }

    /// The rows of the list in the order shown, each with whether it is
    /// pinned: pinned ones first, unless the list shows a search.
    pub fn rows(&self) -> Vec<(&ListingEntry, bool)> {
        if self.searching.is_some() {
            return self.listing.iter().map(|e| (e, false)).collect();
        }
        kastell_core::list_view::pinned_first(&self.pinned, &self.listing, self.options)
    }

    /// Whether a conversation is pinned (any of its messages).
    pub fn is_pinned(&self, thread_id: &str) -> bool {
        self.pinned.iter().any(|e| e.email.thread_id == thread_id)
    }

    pub fn open_thread(&self) -> Option<&OpenThread> {
        self.thread.as_ref()
    }

    /// Whether a conversation is open, or about to be.
    pub fn has_open_thread(&self) -> bool {
        self.thread.is_some() || self.opening.is_some()
    }

    /// Closes the open conversation; the list stays as it is.
    pub fn close_thread(&mut self, cx: &mut Context<Self>) {
        self.thread = None;
        self.opening = None;
        self.pending_reply = None;
        self.selected_email = None;
        self.choosing_folder = false;
        self.source_dialog = None;
        cx.notify();
    }

    /// The newest message of the open conversation that is not a draft,
    /// which replies and forwards refer to.
    fn latest_message(&self) -> Option<Email> {
        let thread = self.thread.as_ref()?;
        thread.emails.iter().rev().find(|e| !e.has_keyword(keyword::DRAFT)).map(|e| thread.shown_email(e))
    }

    /// Asks for the compose pane, with a message as the reader shows it.
    fn compose(&mut self, mut mode: ComposeMode, cx: &mut Context<Self>) {
        let is_draft = matches!(mode, ComposeMode::SavedDraft(..));
        if let ComposeMode::SavedDraft(email, files) | ComposeMode::Forward(email, files) = &mut mode {
            match self.thread.as_ref().and_then(|thread| thread.protected.get(&email.id)) {
                // The files of an opened message are on no server.
                Some(Protected::Opened(opened)) => {
                    for (part, file) in email.attachments.iter_mut().zip(&opened.attachments) {
                        let file = Attachment::from_data(file.data.clone(), &file.name, &file.media_type);
                        part.blob_id = Some(file.blob_id.clone());
                        files.push(file);
                    }
                }
                // Saving it again would replace it with an empty message.
                _ if is_draft && kastell_core::crypto::hides_content(email) => {
                    toast::error(t(cx, "draft-still-encrypted"), cx);
                    return;
                }
                _ => {}
            }
        }
        cx.emit(MailViewEvent::Compose(mode));
    }

    /// Answers the open conversation (keyboard and command palette).
    pub fn reply(&mut self, all: bool, cx: &mut Context<Self>) {
        if let Some(email) = self.latest_message() {
            self.compose(ComposeMode::Reply { original: Box::new(email), all }, cx);
        }
    }

    pub fn forward(&mut self, cx: &mut Context<Self>) {
        if let Some(email) = self.latest_message() {
            self.compose(ComposeMode::Forward(Box::new(email), Vec::new()), cx);
        }
    }

    /// Moves the open conversation to the archive, if there is one.
    pub fn archive_open_thread(&mut self, cx: &mut Context<Self>) {
        if !self.checked.is_empty() {
            return self.run_bulk_action(BulkAction::Archive, cx);
        }
        let Some(thread) = &self.thread else { return };
        let source = self.source_mailbox(thread);
        if let Some(archive) = self.mailbox_with_role(MailboxRole::Archive).filter(|m| m.id != source) {
            let id = archive.id.clone();
            self.move_open_thread(id, cx);
        }
    }

    /// Stars the open conversation, or takes the star away.
    pub fn toggle_flag(&mut self, cx: &mut Context<Self>) {
        if !self.checked.is_empty() {
            let flag = self.bulk_actions().contains(&BulkAction::Flag);
            return self.run_bulk_action(if flag { BulkAction::Flag } else { BulkAction::Unflag }, cx);
        }
        let Some(thread) = &self.thread else { return };
        let flagged = thread.emails.iter().any(Email::is_flagged);
        self.set_open_thread_keyword(keyword::FLAGGED, !flagged, cx);
    }

    /// Opens the next (`1`) or previous (`-1`) conversation of the list.
    pub fn select_adjacent(&mut self, step: isize, cx: &mut Context<Self>) {
        let open = self.thread.as_ref().map(|t| t.thread_id.as_str());
        let rows: Vec<&ListingEntry> = self.rows().into_iter().map(|(e, _)| e).collect();
        let position = match (self.single_messages(), &self.selected_email) {
            (true, Some(email)) => rows.iter().position(|e| &e.email.id == email),
            _ => open.and_then(|id| rows.iter().position(|e| e.email.thread_id == id)),
        };
        let next = match position {
            Some(index) => index.checked_add_signed(step),
            None if step > 0 => Some(0),
            None => rows.len().checked_sub(1),
        };
        if let Some(entry) = next.and_then(|index| rows.get(index)) {
            let (thread, email) = (entry.email.thread_id.clone(), entry.email.id.clone());
            self.selected_email = Some(email);
            self.select_thread(thread, cx);
        }
    }

    /// Puts the cursor into the search field.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search.focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Shows the list as the cache has it, for conversations that did not
    /// leave the folder after all, and loads it again.
    pub fn bring_back(&mut self, cx: &mut Context<Self>) {
        if self.searching.is_none() {
            let core = cx.global::<AppState>().core.clone();
            self.listing = cached_listing(&core, &self.account, &self.mailbox_id, self.options, self.limit, cx);
            self.pinned = cached_pinned(&core, &self.account, &self.mailbox_id, self.options, cx);
        }
        self.refresh(cx);
    }

    /// Fetches the newest conversations from the server.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let contacts = cx.global::<AppState>().core.cached_contacts(self.account.id);
        if let Some(contacts) = toast::stored(contacts, cx) {
            self.contacts = contacts;
        }
        if self.searching.is_some() {
            self.run_search(cx);
            return;
        }
        self.refresh_pinned(cx);
        let (account, mailbox) = (self.account.clone(), self.mailbox_id.clone());
        let options = self.options;
        let limit = self.limit.min(MAX_REFRESH);
        let older_pages = self.older_pages;
        let asked = Instant::now();
        // One more than shown tells whether older ones follow. Those that are
        // leaving the folder may still be among them.
        let leaving = cx.global::<AppState>().core.leaving_count(account.id, &mailbox);
        cx.core_task(
            move |core| async move { core.list_mailbox(&account, &mailbox, options, limit + 1 + leaving).await },
            move |this, result, cx| {
                // Ignore a listing for a search or for other options, or one
                // older than the last page loaded at the end.
                if this.searching.is_some() || this.options != options || this.older_pages != older_pages {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(listing) => {
                        let core = &cx.global::<AppState>().core;
                        if options.filter == QuickFilter::All {
                            core.note_gone(this.account.id, &this.mailbox_id, asked, &listing);
                        }
                        let mut listing = core.without_leaving(this.account.id, Some(&this.mailbox_id), asked, listing);
                        let more = listing.len() > limit;
                        listing.truncate(limit);
                        // A page loading at the end goes on and is added
                        // below this listing when it comes.
                        if this.older != Older::Loading {
                            this.older = if more { Older::Maybe } else { Older::None };
                        }
                        this.limit = limit.max(PAGE_SIZE);
                        this.listing = listing;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(load_error("mail list", &error, cx)),
                }
                cx.notify();
            },
        );
    }

    /// Asks the server for the pinned conversations of the mailbox,
    /// however old they are.
    fn refresh_pinned(&mut self, cx: &mut Context<Self>) {
        let (account, mailbox) = (self.account.clone(), self.mailbox_id.clone());
        let grouped = self.options.grouped;
        let asked = Instant::now();
        cx.core_task(
            move |core| async move { core.list_pinned(&account, &mailbox, grouped).await },
            move |this, result, cx| {
                if this.searching.is_some() || this.options.grouped != grouped {
                    return;
                }
                match result {
                    Ok(pinned) => {
                        let core = &cx.global::<AppState>().core;
                        this.pinned = core.without_leaving(this.account.id, Some(&this.mailbox_id), asked, pinned);
                    }
                    // The list itself reports what fails; the pinned ones
                    // stay as the cache had them.
                    Err(error) => tracing::debug!(%error, "could not list the pinned conversations"),
                }
                cx.notify();
            },
        );
    }

    /// Whether older conversations can be loaded below the list.
    pub fn older(&self) -> Older {
        self.older
    }

    /// Loads the next page of older conversations below the list, once
    /// it is scrolled to its end.
    pub fn load_older(&mut self, cx: &mut Context<Self>) {
        if self.older != Older::Maybe || self.loading || self.searching.is_some() {
            return;
        }
        self.older = Older::Loading;
        cx.notify();
        let (account, mailbox) = (self.account.clone(), self.mailbox_id.clone());
        let (options, position) = (self.options, self.listing.len());
        let asked = Instant::now();
        cx.core_task(
            move |core| async move { core.list_more(&account, &mailbox, options, position, PAGE_SIZE).await },
            move |this, result, cx| {
                // The list changed meanwhile (search, other options, refresh).
                if this.older != Older::Loading || this.options != options || this.searching.is_some() {
                    return;
                }
                match result {
                    Ok(page) => {
                        this.older = if page.len() >= PAGE_SIZE { Older::Maybe } else { Older::None };
                        let single = !options.grouped;
                        let core = &cx.global::<AppState>().core;
                        let page = core.without_leaving(this.account.id, Some(&this.mailbox_id), asked, page);
                        // Pinned ones are at the top of the list.
                        let last = this.listing.iter().rev().find(|e| !this.is_pinned(&e.email.thread_id));
                        let last = last.map(|e| e.email.id.clone());
                        for entry in page {
                            let known = this.listing.iter().any(|e| {
                                if single {
                                    e.email.id == entry.email.id
                                } else {
                                    e.email.thread_id == entry.email.thread_id
                                }
                            });
                            if !known {
                                this.listing.push(entry);
                            }
                        }
                        this.sort_older(last.as_deref());
                        this.limit = this.listing.len().max(PAGE_SIZE);
                        this.older_pages += 1;
                    }
                    Err(error) => {
                        this.older = Older::Maybe;
                        this.error = Some(load_error("mail list", &error, cx));
                    }
                }
                cx.notify();
            },
        );
    }

    /// Brings the list in order after a page was added at its end. An IMAP
    /// server lists what was moved to the folder last first, so the page may
    /// have messages that are newer than some above it. `last` is the id of
    /// the message the list ended with, which stays where it is on screen.
    fn sort_older(&mut self, last: Option<&str>) {
        let position = |list: &[ListingEntry]| list.iter().position(|e| Some(e.email.id.as_str()) == last);
        let before = position(&self.listing);
        newest_first(&mut self.listing);
        if let Some(at) = position(&self.listing).filter(|at| Some(*at) != before)
            && let Some(rows) = self.list_scroll.bounds_for_item(0)
        {
            let email = &self.listing[at].email;
            let row = if self.single_messages() { &email.id } else { &email.thread_id };
            self.keep_place = Some((row.clone(), rows.size.height));
        }
    }

    /// Opens a conversation and marks its unread messages as read. A
    /// conversation whose messages are all cached shows at once and is
    /// brought up to date from the server afterwards.
    pub fn select_thread(&mut self, thread_id: String, cx: &mut Context<Self>) {
        // Reloading the open conversation keeps it on screen.
        let reopening = self.thread.as_ref().is_some_and(|t| t.thread_id == thread_id);
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        // The server is asked for the conversation in any case, and an error
        // of its own shows if that fails too.
        let cached =
            if reopening { Vec::new() } else { core.cached_thread(self.account.id, &thread_id).unwrap_or_default() };
        self.opening = (!reopening && cached.is_empty()).then(|| thread_id.clone());
        let from_cache = !cached.is_empty();
        if from_cache {
            self.thread = Some(OpenThread::new(thread_id.clone(), cached));
            self.open_protected(cx);
            self.read_invitations(cx);
            self.load_inline_images(cx);
            self.error = None;
        }
        cx.notify();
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
                // Another conversation was chosen in the meantime.
                let current = match &this.opening {
                    Some(opening) => *opening == thread_id,
                    None => this.thread.as_ref().is_some_and(|t| t.thread_id == thread_id),
                };
                if !current {
                    return;
                }
                this.opening = None;
                match result {
                    Ok((mut emails, unread)) => {
                        for email in emails.iter_mut().filter(|e| unread.contains(&e.id)) {
                            email.keywords.insert(kastell_core::model::keyword::SEEN.into(), true);
                        }
                        for entry in
                            this.listing.iter_mut().chain(&mut this.pinned).filter(|e| unread.contains(&e.email.id))
                        {
                            entry.email.keywords.insert(kastell_core::model::keyword::SEEN.into(), true);
                        }
                        let pending = this.pending_reply.take_if(|pending| pending.thread_id == thread_id);
                        match this.thread.as_mut().filter(|t| t.thread_id == thread_id) {
                            // Shown from the cache with the same messages: what
                            // was opened (decrypted, invitations) stays.
                            Some(shown) if from_cache && same_messages(&shown.emails, &emails) => shown.emails = emails,
                            _ => {
                                this.thread = Some(OpenThread::new(thread_id, emails));
                                this.open_protected(cx);
                                this.read_invitations(cx);
                                this.load_inline_images(cx);
                            }
                        }
                        match pending {
                            Some(PendingReply { email_id: Some(id), kind, .. }) => {
                                if !this.answer_shown(&id, kind, cx) {
                                    toast::error(t(cx, "error-message-gone"), cx);
                                }
                            }
                            Some(PendingReply { kind, .. }) => this.answer(kind, cx),
                            None => {}
                        }
                        this.error = None;
                    }
                    Err(error) => {
                        // Opening it again later must not start the answer.
                        this.pending_reply = None;
                        this.error = Some(load_error("conversation", &error, cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The conversation being loaded, while the reader shows its placeholder.
    pub fn opening(&self) -> Option<&str> {
        self.opening.as_deref()
    }

    /// Whether the list shows every message on its own (and not a search,
    /// which always groups).
    fn single_messages(&self) -> bool {
        !self.options.grouped && self.searching.is_none()
    }

    /// Replies to or forwards the open conversation.
    pub fn answer(&mut self, kind: ReplyKind, cx: &mut Context<Self>) {
        match kind {
            ReplyKind::Reply => self.reply(false, cx),
            ReplyKind::ReplyAll => self.reply(true, cx),
            ReplyKind::Forward => self.forward(cx),
        }
    }

    /// Replies to or forwards a conversation of the list, opening it first
    /// if it is not open yet.
    pub fn answer_thread(&mut self, thread_id: String, kind: ReplyKind, cx: &mut Context<Self>) {
        if self.thread.as_ref().is_some_and(|t| t.thread_id == thread_id) {
            self.answer(kind, cx);
            return;
        }
        self.checked.clear();
        self.pending_reply = Some(PendingReply { thread_id: thread_id.clone(), email_id: None, kind });
        self.select_thread(thread_id, cx);
    }

    /// Replies to or forwards one message of a conversation, once the
    /// conversation is loaded.
    pub fn answer_message(&mut self, thread_id: String, email_id: String, kind: ReplyKind, cx: &mut Context<Self>) {
        let open = self.thread.as_ref().is_some_and(|t| t.thread_id == thread_id);
        if open && self.answer_shown(&email_id, kind, cx) {
            return;
        }
        self.pending_reply = Some(PendingReply { thread_id: thread_id.clone(), email_id: Some(email_id), kind });
        if self.opening.as_ref() != Some(&thread_id) {
            self.select_thread(thread_id, cx);
        }
    }

    /// Replies to or forwards a message of the open conversation; `false`
    /// if it is not there.
    fn answer_shown(&mut self, email_id: &str, kind: ReplyKind, cx: &mut Context<Self>) -> bool {
        let Some(thread) = &self.thread else { return false };
        let Some(email) = thread.emails.iter().find(|e| e.id == email_id) else { return false };
        let original = Box::new(thread.shown_email(email));
        let mode = match kind {
            ReplyKind::Reply => ComposeMode::Reply { original, all: false },
            ReplyKind::ReplyAll => ComposeMode::Reply { original, all: true },
            ReplyKind::Forward => ComposeMode::Forward(original, Vec::new()),
        };
        self.compose(mode, cx);
        true
    }

    /// What an action from the context menu of a row works on: the whole
    /// selection if the row is part of it, else that row's conversation.
    pub fn menu_targets(&self, thread_id: &str) -> Vec<String> {
        if self.checked.contains(thread_id) { self.checked.ids().to_vec() } else { vec![thread_id.to_owned()] }
    }

    /// The conversations chosen for an action on several at once.
    pub fn checked(&self) -> &[String] {
        self.checked.ids()
    }

    /// The panel in place of the reader while conversations are chosen:
    /// what is chosen, and the actions for all of them.
    fn render_selection(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let count = self.checked.len().to_string();
        let title = t_args(cx, "selection-count", &[("count", &count)]);
        let ids = self.checked.ids().to_vec();
        let action = |id: &'static str, icon: IconName, key: &str, cx: &mut Context<Self>| {
            Button::new(id).outline().icon(Icon::new(icon)).label(t(cx, key))
        };
        let archive = self.mailbox_with_role(MailboxRole::Archive).filter(|m| m.id != self.mailbox_id).map(|m| {
            let (to, ids) = (m.id.clone(), ids.clone());
            action("selection-archive", IconName::Archive, "action-archive", cx)
                .on_click(cx.listener(move |this, _, _, cx| this.move_threads(ids.clone(), to.clone(), cx)))
        });
        let keyword_action =
            |id: &'static str, icon: IconName, key: &str, word: &'static str, value: bool, cx: &mut Context<Self>| {
                let ids = ids.clone();
                action(id, icon, key, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_threads_keyword(ids.clone(), word, value, cx)))
            };
        let read = keyword_action("selection-read", IconName::Mail, "selection-read", keyword::SEEN, true, cx);
        let unread = keyword_action("selection-unread", IconName::MailOpen, "action-unread", keyword::SEEN, false, cx);
        let flag = keyword_action("selection-flag", IconName::Star, "action-flag", keyword::FLAGGED, true, cx);
        let junk = {
            let (ids, in_junk) = (ids.clone(), self.searching.is_none() && self.is_junk(&self.mailbox_id));
            let (id, icon, key) = if in_junk {
                ("selection-not-junk", IconName::ShieldCheck, "action-not-junk")
            } else {
                ("selection-junk", IconName::ShieldAlert, "action-junk")
            };
            action(id, icon, key, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.mark_junk(ids.clone(), !in_junk, cx)))
        };
        let delete = {
            let ids = ids.clone();
            action("selection-delete", IconName::Trash, "action-delete", cx)
                .on_click(cx.listener(move |this, _, _, cx| this.delete_threads(ids.clone(), cx)))
        };
        let mut targets = div()
            .id("selection-move")
            .role(Role::List)
            .test_support()
            .aria_label(t(cx, "selection-move"))
            .flex()
            .flex_wrap()
            .justify_center()
            .gap_1();
        for mailbox in self.mailboxes.iter().filter(|m| m.id != self.mailbox_id) {
            let (to, ids) = (mailbox.id.clone(), ids.clone());
            targets = targets.child(
                Button::new(SharedString::from(format!("selection-move-to-{}", mailbox.id)))
                    .ghost()
                    .small()
                    .icon(Icon::new(crate::main_window::mailbox_icon(mailbox.role)))
                    .label(folder_name(mailbox, &self.mailboxes, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.move_threads(ids.clone(), to.clone(), cx))),
            );
        }
        div()
            .id("selection")
            .role(Role::Group)
            .test_support()
            .aria_label(title.clone())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_5()
            .p_8()
            .child(
                div()
                    .size(sized(56.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.secondary)
                    .child(Icon::new(IconName::Mail).large().text_color(theme.primary)),
            )
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .child(read)
                    .child(unread)
                    .child(flag)
                    .children(archive)
                    .child(junk)
                    .child(delete),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .max_w(sized(520.))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, "selection-move")))
                    .child(targets),
            )
            .child(
                Button::new("selection-clear")
                    .ghost()
                    .label(t(cx, "selection-clear"))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx))),
            )
            .into_any_element()
    }
}

/// A load error for the inline banner, in the user's words; logged with details.
fn load_error(what: &str, error: &kastell_core::Error, cx: &App) -> String {
    tracing::warn!(%error, what, "loading failed");
    toast::error_text(error, cx).to_string()
}

impl Render for MailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list_width = crate::layout::list_width(window, cx);
        let theme = cx.theme();
        let (border, danger, sidebar) = (theme.border, theme.danger, theme.background);
        let error = self.error.clone().map(|details| {
            let text = t_args(cx, "error-load", &[("details", &details)]);
            div()
                .id("load-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .px_4()
                .py_2()
                .text_sm()
                .text_color(danger)
                .child(text)
        });
        let source = self.render_source_dialog(window, cx);
        div()
            .size_full()
            .relative()
            .flex()
            .child(crate::layout::resizable(
                div()
                    .id("message-list-column")
                    .w(list_width)
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_col()
                    .bg(sidebar)
                    .border_r_1()
                    .border_color(border)
                    .child(self.render_list_header(cx))
                    .child(self.render_search(cx))
                    .children(if self.checked.is_empty() {
                        self.render_list_controls(cx)
                    } else {
                        Some(self.render_selection_bar(cx))
                    })
                    .children(error)
                    .child(self.render_list(cx)),
                crate::layout::Pane::List,
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .when(!self.reader_has_toolbar(), |el| el.child(self.render_reader_bar(cx)))
                    .child(div().flex_1().min_h_0().child(self.render_reader(cx))),
            )
            .children(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_names_stay_in_their_folder() {
        assert_eq!(safe_file_name("rechnung.pdf"), "rechnung.pdf");
        assert_eq!(safe_file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_file_name("C:\\x\\y.txt"), "C__x_y.txt");
        assert_eq!(safe_file_name(".."), "attachment");
        assert_eq!(safe_file_name(""), "attachment");
        assert_eq!(safe_file_name("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
    }

    #[test]
    fn preview_fits_on_one_line() {
        let preview = "Der geeeht!\r\n\r\n\n  Mit freundlichen Grüßen\n\n\nMartin";
        assert_eq!(one_line(preview), "Der geeeht! Mit freundlichen Grüßen Martin");
    }

    #[test]
    fn finds_the_contact_of_an_address_regardless_of_case() {
        let contact: Contact = serde_json::from_value(serde_json::json!({
            "id": "1",
            "emails": {"e": {"address": "Grace@Kastell.test"}}
        }))
        .unwrap();
        let contacts = vec![contact];
        assert_eq!(contact_for(&contacts, "grace@kastell.test").map(|c| c.id.as_str()), Some("1"));
        assert!(contact_for(&contacts, "ada@kastell.test").is_none());
    }
}
