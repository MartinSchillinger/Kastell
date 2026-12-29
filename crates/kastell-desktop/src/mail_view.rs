//! Message list and reader for one mailbox, for the inboxes of all accounts, or
//! for what is snoozed in them.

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
use std::sync::Arc;
use std::time::Instant;

use kastell_core::account::{Account, AccountId};
use kastell_core::compose::Attachment;
use kastell_core::crypto::pgp_mime::Opened;
use kastell_core::html::{InlineImages, RemoteImages};
use kastell_core::list_view::{ListOptions, QuickFilter};
use kastell_core::model::{Address, Contact, Email, Invitation, Mailbox, MailboxRole, Method, Reply, keyword};
use kastell_core::service::Kastell;
use kastell_core::store::ListingEntry;

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys;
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
mod receipts;
mod row;
mod selection;
mod shown;
mod source;
mod thread;

pub use actions::{DeleteForGood, MoveChoice, ThreadAction, ThreadActionKind};
pub use bar::BAR_HEIGHT;
pub use receipts::{Receipt, ReceiptState};
pub use selection::BulkAction;
use shown::{ListRow, ShownFolder};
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
    /// The account whose conversation it is.
    pub account: Account,
    /// What the list knows it by, see [`MailView::key`].
    key: String,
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
    /// The read receipts its messages ask for, by email id.
    pub receipts: HashMap<String, Receipt>,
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
    fn new(account: Account, key: String, thread_id: String, emails: Vec<Email>) -> Self {
        Self {
            account,
            key,
            thread_id,
            emails,
            remote_images: RemoteImages::Block,
            inline_images: InlineImages::default(),
            protected: HashMap::new(),
            invitations: HashMap::new(),
            answering: None,
            receipts: HashMap::new(),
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
    /// Write a message from this account.
    Compose(Account, ComposeMode),
    /// Move, delete or report conversations of an account. The list no
    /// longer shows them.
    Act(Account, ThreadAction),
    /// Ask before deleting conversations of the trash. The list still shows
    /// them.
    DeleteForGood(DeleteForGood),
    /// Ask until when to snooze these conversations of the list, by their
    /// keys, or for another time if they are snoozed.
    Snooze(Vec<String>),
    /// Bring snoozed conversations back now.
    ReturnNow(Vec<String>),
    /// Messages of this account were marked; unread counts may differ.
    Changed(AccountId),
    /// Show the contact of this address in the account, or start one.
    ShowContact(AccountId, Address),
    /// An invitation was answered: the calendar of the account changed.
    CalendarChanged(AccountId),
    /// Search another account for the same text.
    SearchIn { account: AccountId, text: String },
    /// Pick a folder of the file storage to save an attachment in.
    SaveToFiles { account: Account, message: usize, index: usize },
}

/// A conversation as the server has it.
struct Loaded {
    emails: Vec<Email>,
    /// The messages that were marked as read, by email id.
    read: Vec<String>,
    receipts: kastell_core::Result<Vec<(String, kastell_core::receipt::ReceiptRequest)>>,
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
    /// The key of the conversation.
    thread: String,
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
    thread: &str,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = view.upgrade() else { return menu };
    let this = entity.read(cx);
    let targets = this.menu_targets(thread);
    let rows = this.list_rows();
    let entries: Vec<&ListingEntry> =
        rows.iter().filter(|row| targets.contains(&this.thread_key(row))).map(|row| row.entry).collect();
    let any_unread = entries.iter().any(|e| e.email.is_unread());
    let all_flagged = !entries.is_empty() && entries.iter().all(|e| e.email.is_flagged());
    let all_pinned = !targets.is_empty() && targets.iter().all(|key| this.is_pinned(key));
    let can_archive = this.can_archive(&targets);
    let in_junk = this.in_junk();
    let (can_snooze, is_snoozed) = (this.can_snooze(&targets), this.is_snoozed() && !this.is_searching());
    let folders = this.move_choices(&targets, cx);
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
            let id = thread.to_owned();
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
    if !is_snoozed {
        let ids = targets.clone();
        menu = menu.item(item(pin_key, pin_icon, cx).on_click(act(Box::new(move |this, cx| {
            this.set_threads_keyword(ids.clone(), keyword::PINNED, pin_value, cx)
        }))));
    }
    menu = menu.separator();
    if can_snooze {
        let ids = targets.clone();
        let key = if is_snoozed { "snooze-change" } else { "action-snooze" };
        menu = menu.item(
            item(key, IconName::Clock, cx)
                .on_click(act(Box::new(move |_, cx| cx.emit(MailViewEvent::Snooze(ids.clone()))))),
        );
    }
    if is_snoozed {
        let ids = targets.clone();
        menu = menu.item(
            item("snooze-return-now", IconName::Inbox, cx)
                .on_click(act(Box::new(move |_, cx| cx.emit(MailViewEvent::ReturnNow(ids.clone()))))),
        );
        menu = menu.separator();
    }
    let move_ids = targets.clone();
    let move_act = act.clone();
    menu = menu.submenu_with_icon(
        Some(Icon::new(IconName::FolderInput)),
        t(cx, "selection-move"),
        window,
        cx,
        move |mut submenu, _, cx| {
            for choice in &folders {
                let (to, ids) = (choice.to.clone(), move_ids.clone());
                submenu = submenu.item(
                    PopupMenuItem::new(choice.name.clone())
                        .icon(Icon::new(crate::main_window::mailbox_icon(choice.role)))
                        .on_click(move_act(Box::new(move |this, cx| this.move_to(&ids, &to, cx)))),
                );
            }
            let _ = cx;
            submenu
        },
    );
    if can_archive {
        let ids = targets.clone();
        menu = menu.item(
            item("action-archive", IconName::Archive, cx)
                .on_click(act(Box::new(move |this, cx| this.archive_threads(&ids, cx)))),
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
    /// The account they are in. `None` if they are in several, which no
    /// folder can take.
    pub account: Option<AccountId>,
    /// Their keys in the list.
    pub threads: Vec<String>,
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
    receipt: Option<AnyElement>,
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
    /// The folders whose messages the list shows, at most one per account.
    folders: Vec<ShownFolder>,
    /// The list shows messages of several accounts, not one folder.
    unified: bool,
    /// They are those that are snoozed, and not the inboxes.
    snoozed: bool,
    /// Why a conversation could not be opened.
    error: Option<String>,
    thread: Option<OpenThread>,
    /// The key of the conversation being loaded from the server; the reader
    /// shows a placeholder until it arrives.
    opening: Option<String>,
    search: Entity<InputState>,
    /// The search shown instead of the mailbox, if any.
    searching: Option<String>,
    /// Matches of the search in the local index of the other accounts:
    /// account, its name, conversations found.
    elsewhere: Vec<(AccountId, String, usize)>,
    choosing_folder: bool,
    /// Quick filter and grouping of the list, as last chosen.
    options: ListOptions,
    density: Density,
    view_menu_open: bool,
    /// The key of the message chosen in the list when it shows every message
    /// on its own.
    selected_email: Option<String>,
    last_attachment: Option<std::path::PathBuf>,
    /// The attachment that could start a program and is only opened after
    /// another click: email id, attachment index.
    risky_attachment: Option<(String, usize)>,
    /// The conversations chosen for an action on all of them, by their keys.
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
    /// What they show, ready to draw.
    prepared: reader::Prepared,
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
    /// A folder of an account.
    pub fn new(account: Account, mailbox_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_folders(vec![(account, Some(mailbox_id))], false, false, window, cx)
    }

    /// The inboxes of several accounts in one list.
    pub fn unified(accounts: Vec<Account>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_folders(accounts.into_iter().map(|account| (account, None)).collect(), true, false, window, cx)
    }

    /// What is snoozed in the accounts, in the order it comes back.
    pub fn snoozed(accounts: Vec<Account>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_folders(accounts.into_iter().map(|account| (account, None)).collect(), true, true, window, cx)
    }

    fn with_folders(
        folders: Vec<(Account, Option<String>)>,
        unified: bool,
        snoozed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = list_settings(cx);
        let folders = folders
            .into_iter()
            .map(|(account, mailbox_id)| ShownFolder::new(account, mailbox_id, snoozed, settings.options, cx))
            .collect();
        let search = cx.new(|cx| i18n::placeholder(InputState::new(window, cx), "search-placeholder", window, cx));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.run_search(cx);
            }
        });
        let mut this = Self {
            folders,
            unified,
            snoozed,
            error: None,
            thread: None,
            opening: None,
            search,
            searching: None,
            elsewhere: Vec::new(),
            choosing_folder: false,
            options: settings.options,
            density: settings.density,
            view_menu_open: false,
            selected_email: None,
            last_attachment: None,
            risky_attachment: None,
            checked: ListSelection::default(),
            pending_reply: None,
            hovered_row: None,
            left_row: None,
            bodies: HashMap::new(),
            prepared: reader::Prepared::default(),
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
    pub fn run_quick_action(&mut self, action: QuickAction, thread: String, cx: &mut Context<Self>) {
        let rows = self.list_rows();
        let emails: Vec<&Email> =
            rows.iter().filter(|row| self.thread_key(row) == thread).map(|row| &row.entry.email).collect();
        let unread = emails.iter().any(|email| email.is_unread());
        let flagged = !emails.is_empty() && emails.iter().all(|email| email.is_flagged());
        let pinned = self.is_pinned(&thread);
        let threads = vec![thread.clone()];
        match action {
            QuickAction::Reply => self.answer_thread(thread, ReplyKind::Reply, cx),
            QuickAction::ReplyAll => self.answer_thread(thread, ReplyKind::ReplyAll, cx),
            QuickAction::Read => self.set_threads_keyword(threads, keyword::SEEN, unread, cx),
            QuickAction::Flag => self.set_threads_keyword(threads, keyword::FLAGGED, !flagged, cx),
            QuickAction::Pin => self.set_threads_keyword(threads, keyword::PINNED, !pinned, cx),
            QuickAction::Archive => self.archive_threads(&threads, cx),
            QuickAction::Junk => self.mark_junk(threads, !self.in_junk(), cx),
            QuickAction::Delete => self.delete_threads(threads, cx),
        }
    }

    pub fn is_searching(&self) -> bool {
        self.searching.is_some()
    }

    /// Searches the accounts of the list for the text in the search field:
    /// the local index answers at once, the servers complete it.
    pub fn run_search(&mut self, cx: &mut Context<Self>) {
        let text = self.search.read(cx).value().trim().to_owned();
        if text.is_empty() {
            self.clear_search_results(cx);
            return;
        }
        let is_new = self.searching.as_deref() != Some(text.as_str());
        if is_new {
            self.checked.clear();
        }
        let searched: Vec<AccountId> = self.accounts().map(|account| account.id).collect();
        self.searching = Some(text.clone());
        for account in &searched {
            self.search_account(*account, is_new, cx);
        }
        self.elsewhere.clear();
        let query = text.clone();
        let elsewhere = move |core: Arc<Kastell>| async move {
            let names = core.accounts()?;
            let counts = core.search_elsewhere(&searched, &query)?;
            let name = |id| names.iter().find(|account| account.id == id).map(|account| account.display_name.clone());
            Ok(counts.into_iter().filter_map(|(id, count)| Some((id, name(id)?, count))).collect::<Vec<_>>())
        };
        cx.core_task(elsewhere, move |this, found, cx| {
            if this.searching.as_deref() == Some(text.as_str()) {
                this.elsewhere = toast::stored(found, cx).unwrap_or_default();
                cx.notify();
            }
        });
        cx.notify();
    }

    /// Runs the search of the list in one of its accounts. Until there are
    /// results, what the list has stays.
    fn search_account(&mut self, id: AccountId, is_new: bool, cx: &mut Context<Self>) {
        let Some(text) = self.searching.clone() else { return };
        let Some(folder) = self.folder_mut(id) else { return };
        folder.loading = true;
        let account = folder.account.clone();
        let asked = Instant::now();
        let query = text.clone();
        cx.core_task(
            move |core| async move { core.search_local(id, &query, PAGE_SIZE) },
            move |this, found, cx| {
                // Another search has taken the place of this one meanwhile.
                if this.searching.as_deref() != Some(text.as_str()) {
                    return;
                }
                // The results of another search show other conversations. What
                // was chosen before must not stay chosen out of sight.
                if is_new {
                    this.checked.clear();
                }
                let found = toast::stored(found, cx).unwrap_or_default();
                let core = cx.global::<AppState>().core.clone();
                let Some(folder) = this.folder_mut(id) else { return };
                folder.listing = core.without_leaving(id, None, asked, found);
                this.search_server(account, text, cx);
                cx.notify();
            },
        );
    }

    /// Completes the results of the cache with those of the server.
    fn search_server(&mut self, account: Account, text: String, cx: &mut Context<Self>) {
        let (id, asked, query) = (account.id, Instant::now(), text.clone());
        cx.core_task(
            move |core| async move { core.search(&account, &query, PAGE_SIZE).await },
            move |this, result, cx| {
                if this.searching.as_deref() != Some(text.as_str()) {
                    return;
                }
                let Some(folder) = this.folder_mut(id) else { return };
                folder.loading = false;
                match result {
                    Ok(listing) => {
                        let core = &cx.global::<AppState>().core;
                        folder.listing = core.without_leaving(id, None, asked, listing);
                        folder.error = None;
                        this.error = None;
                    }
                    Err(error) => folder.error = Some(load_error("search", &error, cx)),
                }
                cx.notify();
            },
        );
    }

    /// Puts `text` into the search field and searches for it.
    pub fn search_for(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
        self.run_search(cx);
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
        self.read_cache(cx);
        self.refresh(cx);
    }

    /// Starts the list over with what the cache has.
    fn read_cache(&mut self, cx: &mut Context<Self>) {
        for folder in &mut self.folders {
            folder.limit = PAGE_SIZE;
            folder.read_cache(self.options, cx);
        }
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
            self.read_cache(cx);
            self.folders.iter_mut().for_each(|folder| folder.loading = true);
            self.refresh(cx);
        }
        cx.notify();
    }

    pub fn set_density(&mut self, density: Density, cx: &mut Context<Self>) {
        self.density = density;
        update_list_settings(cx, |settings| settings.density = density);
        cx.notify();
    }

    /// Whether a conversation is pinned (any of its messages).
    pub fn is_pinned(&self, thread: &str) -> bool {
        self.resolve(thread).is_some_and(|(folder, id)| folder.pinned.iter().any(|e| e.email.thread_id == id))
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
        let Some(account) = self.thread.as_ref().map(|thread| thread.account.clone()) else { return };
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
        cx.emit(MailViewEvent::Compose(account, mode));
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
        let threads = self.command_targets();
        self.archive_threads(&threads, cx);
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
        let rows = self.list_rows();
        let position = match (self.single_messages(), &self.selected_email, &self.thread) {
            (true, Some(email), _) => rows.iter().position(|row| self.row_key(row) == *email),
            (_, _, Some(open)) => rows.iter().position(|row| self.thread_key(row) == open.key),
            _ => None,
        };
        let next = match position {
            Some(index) => index.checked_add_signed(step),
            None if step > 0 => Some(0),
            None => rows.len().checked_sub(1),
        };
        if let Some(row) = next.and_then(|index| rows.get(index)) {
            let email = self.key(row.folder.account.id, &row.entry.email.id);
            let thread = self.thread_key(row);
            self.selected_email = Some(email);
            self.select_thread(thread, cx);
        }
    }

    /// Puts the cursor into the search field.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.search.focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Opens a conversation and marks its unread messages as read, except
    /// those that wait for an answer (see [`Kastell::mark_opened`]). A
    /// conversation whose messages are all cached shows at once and is
    /// brought up to date from the server afterwards.
    pub fn select_thread(&mut self, key: String, cx: &mut Context<Self>) {
        let Some((folder, thread_id)) = self.resolve(&key) else { return };
        let (account, thread_id) = (folder.account.clone(), thread_id.to_owned());
        // Reloading the open conversation keeps it on screen.
        let reopening = self.thread.as_ref().is_some_and(|t| t.key == key);
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        // The server is asked for the conversation in any case, and an error
        // of its own shows if that fails too.
        let cached =
            if reopening { Vec::new() } else { core.cached_thread(account.id, &thread_id).unwrap_or_default() };
        self.opening = (!reopening && cached.is_empty()).then(|| key.clone());
        let from_cache = !cached.is_empty();
        if from_cache {
            self.show_thread(OpenThread::new(account.clone(), key.clone(), thread_id.clone(), cached), cx);
            self.error = None;
        }
        cx.notify();
        let task = state.run_try({
            let (account, thread_id) = (account.clone(), thread_id.clone());
            async move {
                let emails: Vec<Email> = core.open_thread(&account, &thread_id).await?;
                let receipts = core.receipt_requests(&account, &emails);
                // Without knowing who wants a receipt nothing is marked as
                // read: Exchange would send one.
                let read = match &receipts {
                    Ok(requests) => core.mark_opened(&account, &emails, requests).await.unwrap_or_else(|error| {
                        // A failure here only means the message stays unread.
                        tracing::warn!(%error, "could not mark as read");
                        Vec::new()
                    }),
                    Err(_) => Vec::new(),
                };
                Ok(Loaded { emails, read, receipts })
            }
        });
        cx.spawn(async move |this, cx| {
            let result: kastell_core::Result<Loaded> = task.await;
            this.update(cx, |this, cx| {
                // Another conversation was chosen in the meantime.
                let current = match &this.opening {
                    Some(opening) => *opening == key,
                    None => this.thread.as_ref().is_some_and(|t| t.key == key),
                };
                if !current {
                    return;
                }
                this.opening = None;
                match result {
                    Ok(Loaded { emails, read, receipts }) => {
                        let of = account.id;
                        let pending = this.pending_reply.take_if(|pending| pending.thread == key);
                        match this.thread.as_mut().filter(|t| t.key == key) {
                            // Shown from the cache with the same messages: what
                            // was opened (decrypted, invitations) stays.
                            Some(shown) if from_cache && same_messages(&shown.emails, &emails) => shown.emails = emails,
                            shown => {
                                let receipts = shown.map(|shown| std::mem::take(&mut shown.receipts));
                                let mut thread = OpenThread::new(account, key, thread_id, emails);
                                thread.receipts = receipts.unwrap_or_default();
                                this.show_thread(thread, cx);
                            }
                        }
                        this.mark_seen(of, &read);
                        match receipts {
                            Ok(requests) => this.show_receipts(requests, cx),
                            Err(error) => toast::core_error("look for requests for read receipts", &error, cx),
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

    /// Shows a conversation in the reader, and loads what its messages need
    /// besides their text.
    fn show_thread(&mut self, thread: OpenThread, cx: &mut Context<Self>) {
        self.thread = Some(thread);
        self.open_protected(cx);
        self.read_invitations(cx);
        self.load_inline_images(cx);
    }

    /// The conversation being loaded, while the reader shows its placeholder.
    pub fn opening(&self) -> Option<&str> {
        self.opening.as_deref()
    }

    /// Whether the list shows every message on its own (and not a search,
    /// which always groups, or what is snoozed, which is whole conversations).
    fn single_messages(&self) -> bool {
        !self.options.grouped && self.searching.is_none() && !self.snoozed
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
    pub fn answer_thread(&mut self, thread: String, kind: ReplyKind, cx: &mut Context<Self>) {
        if self.thread.as_ref().is_some_and(|t| t.key == thread) {
            self.answer(kind, cx);
            return;
        }
        self.checked.clear();
        self.pending_reply = Some(PendingReply { thread: thread.clone(), email_id: None, kind });
        self.select_thread(thread, cx);
    }

    /// Replies to or forwards one message of a conversation, once the
    /// conversation is loaded.
    pub fn answer_message(&mut self, thread: String, email_id: String, kind: ReplyKind, cx: &mut Context<Self>) {
        let open = self.thread.as_ref().is_some_and(|t| t.key == thread);
        if open && self.answer_shown(&email_id, kind, cx) {
            return;
        }
        self.pending_reply = Some(PendingReply { thread: thread.clone(), email_id: Some(email_id), kind });
        if self.opening.as_ref() != Some(&thread) {
            self.select_thread(thread, cx);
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
    pub fn menu_targets(&self, thread: &str) -> Vec<String> {
        if self.checked.contains(thread) { self.checked.ids().to_vec() } else { vec![thread.to_owned()] }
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
        let archive = self.can_archive(&ids).then(|| {
            let ids = ids.clone();
            action("selection-archive", IconName::Archive, "action-archive", cx)
                .on_click(cx.listener(move |this, _, _, cx| this.archive_threads(&ids, cx)))
                .access_key(t(cx, "action-archive"))
        });
        let keyword_action =
            |id: &'static str, icon: IconName, key: &str, word: &'static str, value: bool, cx: &mut Context<Self>| {
                let ids = ids.clone();
                action(id, icon, key, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_threads_keyword(ids.clone(), word, value, cx)))
                    .access_key(t(cx, key))
            };
        let read = keyword_action("selection-read", IconName::Mail, "selection-read", keyword::SEEN, true, cx);
        let unread = keyword_action("selection-unread", IconName::MailOpen, "action-unread", keyword::SEEN, false, cx);
        let flag = keyword_action("selection-flag", IconName::Star, "action-flag", keyword::FLAGGED, true, cx);
        let snooze = self.can_snooze(&ids).then(|| {
            let ids = ids.clone();
            action("selection-snooze", IconName::Clock, self.snooze_label(), cx)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(MailViewEvent::Snooze(ids.clone()))))
                .access_key(t(cx, self.snooze_label()))
        });
        let junk = {
            let (ids, in_junk) = (ids.clone(), self.in_junk());
            let (id, icon, key) = if in_junk {
                ("selection-not-junk", IconName::ShieldCheck, "action-not-junk")
            } else {
                ("selection-junk", IconName::ShieldAlert, "action-junk")
            };
            action(id, icon, key, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.mark_junk(ids.clone(), !in_junk, cx)))
                .access_key(t(cx, key))
        };
        let delete = {
            let ids = ids.clone();
            action("selection-delete", IconName::Trash, "action-delete", cx)
                .on_click(cx.listener(move |this, _, _, cx| this.delete_threads(ids.clone(), cx)))
                .access_key(t(cx, "action-delete"))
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
        for choice in self.move_choices(&ids, cx) {
            let ids = ids.clone();
            targets = targets.child(
                Button::new(SharedString::from(format!("selection-move-to-{}", choice.id)))
                    .ghost()
                    .small()
                    .icon(Icon::new(crate::main_window::mailbox_icon(choice.role)))
                    .label(choice.name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.move_to(&ids, &choice.to, cx)))
                    .access_key(choice.name),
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
                    .children(snooze)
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
                    .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx)))
                    .access_key(t(cx, "selection-clear")),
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
        let problems = self.problems(cx);
        let error = (!problems.is_empty()).then(|| {
            div()
                .id("load-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(SharedString::from(problems.join("\n")))
                .flex()
                .flex_col()
                .gap_1()
                .px_4()
                .py_2()
                .text_sm()
                .text_color(danger)
                .children(problems)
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
