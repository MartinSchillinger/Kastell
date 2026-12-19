//! Message list and reader for one mailbox.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, AppContext, Context, Entity, EventEmitter, Focusable, FontWeight,
    IntoElement, ParentElement, Render, Role, SharedString, Styled, Subscription, TestSupportExt, Window, div,
    ease_in_out, prelude::*, px,
};
use jiff::{Timestamp, tz::TimeZone};
use std::collections::HashMap;

use kastell_core::account::{Account, AccountId};
use kastell_core::crypto::pgp_mime::Opened;
use kastell_core::html::{InlineImages, RemoteImages};
use kastell_core::list_view::{ListOptions, QuickFilter};
use kastell_core::model::{Address, Contact, Email, Invitation, Mailbox, MailboxRole, Method, Reply, keyword};
use kastell_core::store::ListingEntry;

use crate::a11y::Pressable;
use crate::compose_view::ComposeMode;
use crate::format;
use crate::i18n::{I18n, t, t_args};
use crate::list_settings::{Density, QuickAction, list_settings, update_list_settings};
use crate::loading;
use crate::main_window::avatar;
use crate::reader::{self, Body, MessageView};
use crate::state::AppState;
use crate::theme;
use crate::toast;

mod inline_images;
mod selection;
pub use selection::BulkAction;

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
    /// Messages were moved, deleted or marked; unread counts may differ.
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

/// The cached listing of a mailbox, narrowed to the quick filter, for
/// showing something right away while the server is asked.
fn cached_listing(
    core: &kastell_core::service::Kastell,
    account: &Account,
    mailbox_id: &str,
    options: ListOptions,
    limit: usize,
) -> Vec<ListingEntry> {
    let mut listing = core.cached_listing(account.id, mailbox_id, limit).unwrap_or_default();
    listing.retain(|e| options.matches(&e.email));
    listing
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
    let entries: Vec<&ListingEntry> = this.listing.iter().filter(|e| targets.contains(&e.email.thread_id)).collect();
    let any_unread = entries.iter().any(|e| e.email.is_unread());
    let all_flagged = !entries.is_empty() && entries.iter().all(|e| e.email.is_flagged());
    let source = if this.searching.is_none() { Some(this.mailbox_id.clone()) } else { None };
    let archive =
        this.mailbox_with_role(MailboxRole::Archive).filter(|m| Some(&m.id) != source.as_ref()).map(|m| m.id.clone());
    let in_junk = source.as_ref().is_some_and(|s| this.is_junk(s));
    let folders: Vec<(String, String, Option<MailboxRole>)> = this
        .mailboxes
        .iter()
        .filter(|m| Some(&m.id) != source.as_ref())
        .map(|m| (m.id.clone(), m.name.clone(), m.role))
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
        let theme = cx.theme();
        div()
            .flex()
            .items_center()
            .gap_2()
            .max_w(px(280.))
            .px_3()
            .py_1p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_sm()
            .shadow_md()
            .child(Icon::new(IconName::Mail).small().text_color(theme.primary))
            .child(div().truncate().child(self.0.clone()))
    }
}

/// A file name for an attachment that cannot leave the folder it is saved
/// in: no path separators, no control characters, never empty.
pub fn safe_file_name(name: &str) -> String {
    let cleaned: String =
        name.chars()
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
            .max_w(px(320.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
            .children(details.iter().map(|line| div().text_sm().child(line.clone())))
            .children(hint.clone().map(|hint| div().pt_1().text_xs().text_color(theme.muted_foreground).child(hint)))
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
    loading: bool,
    /// How many conversations the list asks for: a page more each time it
    /// is scrolled to its end.
    limit: usize,
    older: Older,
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
    /// The conversations chosen with Ctrl or Shift for an action on all of them.
    checked: Vec<String>,
    /// Where a Shift range starts.
    anchor: Option<String>,
    /// An answer asked for from the context menu, written once the
    /// conversation is loaded.
    pending_reply: Option<(String, ReplyKind)>,
    /// The row under the mouse: it shows its quick actions in place of the time.
    hovered_row: Option<String>,
    /// The row the mouse just left: its time fades back in.
    left_row: Option<String>,
    _search_subscription: Subscription,
}

impl EventEmitter<MailViewEvent> for MailView {}

/// How long the time and the quick actions of a row take to fade in.
const QUICK_FADE: std::time::Duration = std::time::Duration::from_millis(150);

impl MailView {
    pub fn new(account: Account, mailbox_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let core = cx.global::<AppState>().core.clone();
        let settings = list_settings(cx);
        let listing = cached_listing(&core, &account, &mailbox_id, settings.options, PAGE_SIZE);
        let mailboxes = core.cached_mailboxes(account.id).unwrap_or_default();
        let contacts = core.cached_contacts(account.id).unwrap_or_default();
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
            older: if listing.len() >= PAGE_SIZE { Older::Maybe } else { Older::None },
            listing,
            limit: PAGE_SIZE,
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
            files: false,
            checked: Vec::new(),
            anchor: None,
            pending_reply: None,
            hovered_row: None,
            left_row: None,
            _search_subscription: subscription,
        };
        this.refresh(cx);
        this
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
        let entries: Vec<&ListingEntry> = self.listing.iter().filter(|e| e.email.thread_id == thread_id).collect();
        let unread = entries.iter().any(|e| e.email.is_unread());
        let flagged = !entries.is_empty() && entries.iter().all(|e| e.email.is_flagged());
        let ids = vec![thread_id.clone()];
        match action {
            QuickAction::Reply => self.answer_thread(thread_id, ReplyKind::Reply, cx),
            QuickAction::ReplyAll => self.answer_thread(thread_id, ReplyKind::ReplyAll, cx),
            QuickAction::Read => self.set_threads_keyword(ids, keyword::SEEN, unread, cx),
            QuickAction::Flag => self.set_threads_keyword(ids, keyword::FLAGGED, !flagged, cx),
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

    /// The buttons that take the place of the time while the mouse is over a row.
    fn render_quick_actions(&self, email: &Email, cx: &mut Context<Self>) -> Option<AnyElement> {
        let actions = list_settings(cx).quick_actions;
        let in_junk = self.searching.is_none() && self.is_junk(&self.mailbox_id);
        let has_archive = self.quick_archive().is_some();
        let flagged = email.is_flagged();
        let mut row = div()
            .id(SharedString::from(format!("quick-actions-{}", email.thread_id)))
            .role(Role::Toolbar)
            .test_support()
            .aria_label(t(cx, "quick-actions-label"))
            .flex()
            .items_center()
            .gap_0p5()
            .h_4();
        let mut any = false;
        for action in actions.iter() {
            let (icon, key) = match action {
                QuickAction::Reply => (IconName::Reply, "reader-reply"),
                QuickAction::ReplyAll => (IconName::ReplyAll, "reader-reply-all"),
                QuickAction::Read if email.is_unread() => (IconName::MailOpen, "selection-read"),
                QuickAction::Read => (IconName::Mail, "action-unread"),
                QuickAction::Flag if flagged => (IconName::StarFill, "action-unflag"),
                QuickAction::Flag => (IconName::Star, "action-flag"),
                QuickAction::Archive if !has_archive => continue,
                QuickAction::Archive => (IconName::Archive, "action-archive"),
                QuickAction::Junk if in_junk => (IconName::ShieldCheck, "action-not-junk"),
                QuickAction::Junk => (IconName::ShieldAlert, "action-junk"),
                QuickAction::Delete => (IconName::Trash, "action-delete"),
            };
            any = true;
            let label = t(cx, key);
            let thread_id = email.thread_id.clone();
            row = row.child(
                Button::new(SharedString::from(format!("quick-{}-{}", action.as_str(), email.thread_id)))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(icon))
                    .accessibility_label(label.clone())
                    .tooltip(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // The row itself must not open the conversation.
                        cx.stop_propagation();
                        this.run_quick_action(action, thread_id.clone(), cx);
                    })),
            );
        }
        any.then(|| {
            row.with_animation(
                SharedString::from(format!("quick-in-{}", email.thread_id)),
                Animation::new(QUICK_FADE).with_easing(ease_in_out),
                |row, delta| row.opacity(delta),
            )
            .into_any_element()
        })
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
        self.searching = Some(text.clone());
        self.loading = true;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        self.listing = core.search_local(self.account.id, &text, PAGE_SIZE).unwrap_or_else(|error| {
            tracing::warn!(%error, "local search failed");
            Vec::new()
        });
        let names: Vec<(AccountId, String)> =
            core.accounts().unwrap_or_default().into_iter().map(|a| (a.id, a.display_name)).collect();
        self.elsewhere = core
            .search_elsewhere(self.account.id, &text)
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
                        this.listing = listing;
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
        self.searching = None;
        self.elsewhere.clear();
        let core = cx.global::<AppState>().core.clone();
        self.limit = PAGE_SIZE;
        self.listing = cached_listing(&core, &self.account, &self.mailbox_id, self.options, self.limit);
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
            self.listing = cached_listing(&core, &self.account, &self.mailbox_id, options, self.limit);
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
        let ids = vec![thread.thread_id.clone()];
        self.move_threads(ids, to, cx);
    }

    /// Moves the open conversation to the trash, or deletes it in the trash.
    pub fn delete_open_thread(&mut self, cx: &mut Context<Self>) {
        let ids = self.command_targets();
        if !ids.is_empty() {
            self.delete_threads(ids, cx);
        }
    }

    /// The conversations grouped by the mailbox they are shown from: the
    /// current one, or for search results the mailbox of their message.
    fn by_source(&self, thread_ids: &[String]) -> Vec<(String, Vec<String>)> {
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for id in thread_ids {
            let source = match (&self.searching, &self.thread) {
                (None, _) => self.mailbox_id.clone(),
                (Some(_), Some(open)) if open.thread_id == *id => self.source_mailbox(open),
                (Some(_), _) => self
                    .listing
                    .iter()
                    .find(|e| e.email.thread_id == *id)
                    .and_then(|e| e.email.mailbox_ids.keys().next().cloned())
                    .unwrap_or_default(),
            };
            match groups.iter_mut().find(|(from, _)| *from == source) {
                Some((_, ids)) => ids.push(id.clone()),
                None => groups.push((source, vec![id.clone()])),
            }
        }
        groups
    }

    /// Moves conversations to another mailbox (toolbar, selection, dragging).
    pub fn move_threads(&mut self, thread_ids: Vec<String>, to: String, cx: &mut Context<Self>) {
        let groups: Vec<_> = self.by_source(&thread_ids).into_iter().filter(|(from, _)| *from != to).collect();
        if groups.is_empty() {
            return;
        }
        self.run_thread_action(thread_ids, cx, move |core, account| async move {
            for (from, ids) in groups {
                core.move_threads(&account, &ids, &from, &to).await?;
            }
            Ok(())
        });
    }

    /// Reports conversations as spam (to the junk folder) or, from the junk
    /// folder, as not spam (back to the inbox). The server learns from it.
    pub fn mark_junk(&mut self, thread_ids: Vec<String>, junk: bool, cx: &mut Context<Self>) {
        let groups = self.by_source(&thread_ids);
        self.run_thread_action(thread_ids, cx, move |core, account| async move {
            for (from, ids) in groups {
                core.mark_junk(&account, &ids, &from, junk).await?;
            }
            Ok(())
        });
    }

    /// Whether `mailbox` is the junk folder.
    fn is_junk(&self, mailbox: &str) -> bool {
        self.mailbox_with_role(MailboxRole::Junk).is_some_and(|m| m.id == mailbox)
    }

    /// Reports the open conversation as spam, or as not spam in the junk folder.
    pub fn toggle_open_thread_junk(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let junk = !self.is_junk(&self.source_mailbox(thread));
        let ids = vec![thread.thread_id.clone()];
        self.mark_junk(ids, junk, cx);
    }

    /// Moves conversations to the trash, or deletes them in the trash.
    pub fn delete_threads(&mut self, thread_ids: Vec<String>, cx: &mut Context<Self>) {
        let groups = self.by_source(&thread_ids);
        self.run_thread_action(thread_ids, cx, move |core, account| async move {
            for (from, ids) in groups {
                core.delete_threads(&account, &ids, &from).await?;
            }
            Ok(())
        });
    }

    /// Removes the conversations from the list right away and runs the action.
    fn run_thread_action<F, Fut>(&mut self, thread_ids: Vec<String>, cx: &mut Context<Self>, action: F)
    where
        F: FnOnce(std::sync::Arc<kastell_core::service::Kastell>, Account) -> Fut,
        Fut: std::future::Future<Output = kastell_core::Result<()>> + Send + 'static,
    {
        let state = cx.global::<AppState>().clone();
        let task = state.run(action(state.core.clone(), self.account.clone()));
        self.listing.retain(|e| !thread_ids.contains(&e.email.thread_id));
        if self.thread.as_ref().is_some_and(|t| thread_ids.contains(&t.thread_id)) {
            self.thread = None;
        }
        self.checked.retain(|id| !thread_ids.contains(id));
        self.choosing_folder = false;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    toast::core_error("mail action", &error, cx);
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
        let ids = self.command_targets();
        if !ids.is_empty() {
            self.set_threads_keyword(ids, keyword, value, cx);
        }
    }

    /// Sets or clears a keyword on every message of conversations.
    pub fn set_threads_keyword(
        &mut self,
        thread_ids: Vec<String>,
        keyword: &'static str,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let ids = thread_ids.clone();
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
                        let open = this.thread.as_ref().is_some_and(|t| thread_ids.contains(&t.thread_id));
                        if let Some(thread) = this.thread.as_mut().filter(|_| open) {
                            thread.emails.iter_mut().for_each(apply);
                        }
                        this.listing.iter_mut().for_each(|e| apply(&mut e.email));
                        // Marking unread closes the conversation, like in other mail apps.
                        if open && keyword == keyword::SEEN && !value {
                            this.thread = None;
                        }
                        cx.emit(MailViewEvent::Changed);
                    }
                    Err(error) => toast::core_error("set keyword", &error, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_toolbar(&self, thread: &OpenThread, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let flagged = thread.emails.iter().any(Email::is_flagged);
        let source = self.source_mailbox(thread);
        let tool = |id: &'static str, icon: IconName, label: SharedString| {
            Button::new(id).ghost().icon(Icon::new(icon)).accessibility_label(label.clone()).tooltip(label)
        };
        let archive = self.mailbox_with_role(MailboxRole::Archive).filter(|m| m.id != source).map(|m| {
            let id = m.id.clone();
            tool("thread-archive", IconName::Archive, t(cx, "action-archive"))
                .on_click(cx.listener(move |this, _, _, cx| this.move_open_thread(id.clone(), cx)))
        });
        let in_junk = self.is_junk(&source);
        let junk = tool(
            if in_junk { "thread-not-junk" } else { "thread-junk" },
            if in_junk { IconName::ShieldCheck } else { IconName::ShieldAlert },
            t(cx, if in_junk { "action-not-junk" } else { "action-junk" }),
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_open_thread_junk(cx)));
        let flag_label = t(cx, if flagged { "action-unflag" } else { "action-flag" });
        let flag = Button::new("thread-flag")
            .ghost()
            .icon(
                Icon::new(if flagged { IconName::StarFill } else { IconName::Star })
                    .when(flagged, |icon| icon.text_color(theme.warning)),
            )
            .accessibility_label(flag_label.clone())
            .tooltip(flag_label)
            .toggled(flagged)
            .on_click(cx.listener(move |this, _, _, cx| this.set_open_thread_keyword(keyword::FLAGGED, !flagged, cx)));
        let separator = || div().w(px(1.)).h(px(20.)).mx_1().bg(theme.border);
        let row = div()
            .id("thread-toolbar")
            .role(Role::Toolbar)
            .test_support()
            .aria_label(t(cx, "reader-toolbar"))
            .flex()
            .items_center()
            .gap_1()
            .h(px(52.))
            .flex_none()
            .px_4()
            .border_b_1()
            .border_color(theme.border)
            .child(flag)
            .child(separator())
            .children(archive)
            .child(
                tool("thread-move", IconName::FolderInput, t(cx, "action-move"))
                    .toggled(self.choosing_folder)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.choosing_folder = !this.choosing_folder;
                        cx.notify();
                    })),
            )
            .child(
                tool("thread-unread", IconName::MailOpen, t(cx, "action-unread"))
                    .on_click(cx.listener(|this, _, _, cx| this.set_open_thread_keyword(keyword::SEEN, false, cx))),
            )
            .child(junk)
            .child(
                tool("thread-delete", IconName::Trash, t(cx, "action-delete"))
                    .on_click(cx.listener(|this, _, _, cx| this.delete_open_thread(cx))),
            );
        let folders = self.choosing_folder.then(|| {
            let mut folders = div()
                .id("move-targets")
                .role(Role::List)
                .test_support()
                .aria_label(t(cx, "action-move"))
                .flex()
                .flex_wrap()
                .gap_1()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.muted);
            for mailbox in self.mailboxes.iter().filter(|m| m.id != source) {
                let id = mailbox.id.clone();
                folders = folders.child(
                    Button::new(SharedString::from(format!("move-to-{}", mailbox.id)))
                        .ghost()
                        .small()
                        .icon(Icon::new(crate::main_window::mailbox_icon(mailbox.role)))
                        .label(mailbox.name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| this.move_open_thread(id.clone(), cx))),
                );
            }
            folders
        });
        div().flex().flex_col().flex_none().child(row).children(folders).into_any_element()
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let clear = self.searching.is_some().then(|| {
            Button::new("search-clear")
                .ghost()
                .small()
                .label(t(cx, "search-clear"))
                .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx)))
        });
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_4()
            .pb_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div().flex_1().child(
                    Input::new(&self.search)
                        .id("search")
                        .aria_label(t(cx, "search-label"))
                        .prefix(Icon::new(IconName::Search).small().text_color(theme.muted_foreground)),
                ),
            )
            .children(clear)
    }

    /// The quick filters (all, unread, flagged) and the button for the view
    /// options. A search lists every match, so they hide meanwhile.
    fn render_list_controls(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.searching.is_some() {
            return None;
        }
        let theme = cx.theme().clone();
        let options = self.options;
        let mut tabs = div()
            .id("list-filter")
            .role(Role::TabList)
            .test_support()
            .aria_label(t(cx, "list-filter"))
            .flex()
            .items_center()
            .gap_1();
        for filter in QuickFilter::ALL {
            let active = options.filter == filter;
            let label = t(cx, &format!("list-filter-{}", filter.as_str()));
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("list-filter-{}", filter.as_str())))
                    .pressable(cx)
                    .role(Role::Tab)
                    .test_support()
                    .aria_label(label.clone())
                    .aria_selected(active)
                    .px_2p5()
                    .py_1()
                    .rounded(theme.radius)
                    .text_sm()
                    .cursor_pointer()
                    .when(active, |el| {
                        el.bg(theme.secondary).text_color(theme.foreground).font_weight(FontWeight::MEDIUM)
                    })
                    .when(!active, |el| el.text_color(theme.muted_foreground).hover(|el| el.bg(theme.list_hover)))
                    .child(label)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_options(ListOptions { filter, ..this.options }, cx)),
                    ),
            );
        }
        let label = t(cx, "list-view");
        let menu = self.view_menu_open.then(|| self.render_view_menu(cx));
        Some(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .child(div().flex().items_center().gap_3().child(self.render_select_all(cx)).child(tabs))
                .child(
                    div()
                        .relative()
                        .child(
                            Button::new("list-view-options")
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::SlidersHorizontal))
                                .accessibility_label(label.clone())
                                .tooltip(label)
                                .toggled(self.view_menu_open)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_view_menu(cx))),
                        )
                        .children(
                            menu.map(|menu| {
                                gpui_kit::deferred(div().absolute().top_full().right_0().mt_1().child(menu))
                            }),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The menu of the view options: density and grouping.
    fn render_view_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let heading = |key: &str, cx: &mut Context<Self>| {
            div()
                .px_2()
                .pt_1()
                .pb_0p5()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(t(cx, key))
        };
        let item = |id: String, label: SharedString, checked: bool, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(id))
                .pressable(cx)
                .role(Role::MenuItemRadio)
                .test_support()
                .aria_label(label.clone())
                .aria_toggled(if checked { gpui_kit::Toggled::True } else { gpui_kit::Toggled::False })
                .flex()
                .items_center()
                .gap_2()
                .h(px(30.))
                .px_2()
                .rounded(theme.radius)
                .text_sm()
                .cursor_pointer()
                .hover(|el| el.bg(theme.accent))
                .child(
                    div()
                        .size(px(16.))
                        .flex_none()
                        .children(checked.then(|| Icon::new(IconName::Check).small().text_color(theme.primary))),
                )
                .child(label)
        };
        let mut menu = div()
            .id("list-view-menu")
            .role(Role::Menu)
            .test_support()
            .aria_label(t(cx, "list-view"))
            .w(px(220.))
            .flex()
            .flex_col()
            .gap_0p5()
            .p_1()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_lg()
            // A click anywhere else closes the menu.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.view_menu_open = false;
                cx.notify();
            }))
            .child(heading("list-density", cx));
        for density in Density::ALL {
            let label = t(cx, &format!("list-density-{}", density.as_str()));
            menu = menu.child(
                item(format!("list-density-{}", density.as_str()), label, self.density == density, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_density(density, cx))),
            );
        }
        menu = menu.child(div().h(px(1.)).my_1().bg(theme.border)).child(heading("list-conversations", cx));
        for grouped in [true, false] {
            let key = if grouped { "list-grouped" } else { "list-single" };
            menu = menu.child(item(key.to_owned(), t(cx, key), self.options.grouped == grouped, cx).on_click(
                cx.listener(move |this, _, _, cx| this.set_options(ListOptions { grouped, ..this.options }, cx)),
            ));
        }
        menu.into_any_element()
    }

    /// The name of the mailbox and its unread count, or the search heading.
    fn render_list_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mailbox = self.mailboxes.iter().find(|m| m.id == self.mailbox_id);
        let title: SharedString = match (&self.searching, mailbox) {
            (Some(_), _) => t(cx, "search-results"),
            (None, Some(mailbox)) => mailbox.name.clone().into(),
            (None, None) => SharedString::default(),
        };
        let unread = mailbox.filter(|m| self.searching.is_none() && m.unread_emails > 0).map(|m| {
            let count = m.unread_emails.to_string();
            div()
                .id("list-unread")
                .aria_label(t_args(cx, "sidebar-unread", &[("count", &count)]))
                .px_2()
                .rounded_full()
                .bg(theme.secondary)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(count)
        });
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .pt_4()
            .pb_3()
            .child(div().text_xl().font_weight(FontWeight::BOLD).truncate().child(title))
            .children(unread)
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

    pub fn listing(&self) -> &[ListingEntry] {
        &self.listing
    }

    pub fn open_thread(&self) -> Option<&OpenThread> {
        self.thread.as_ref()
    }

    /// The newest message of the open conversation that is not a draft,
    /// which replies and forwards refer to.
    fn latest_message(&self) -> Option<Email> {
        let thread = self.thread.as_ref()?;
        thread.emails.iter().rev().find(|e| !e.has_keyword(keyword::DRAFT)).map(|e| thread.shown_email(e))
    }

    /// Answers the open conversation (keyboard and command palette).
    pub fn reply(&mut self, all: bool, cx: &mut Context<Self>) {
        if let Some(email) = self.latest_message() {
            cx.emit(MailViewEvent::Compose(ComposeMode::Reply { original: Box::new(email), all }));
        }
    }

    pub fn forward(&mut self, cx: &mut Context<Self>) {
        if let Some(email) = self.latest_message() {
            cx.emit(MailViewEvent::Compose(ComposeMode::Forward(Box::new(email))));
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
        let position = match (self.single_messages(), &self.selected_email) {
            (true, Some(email)) => self.listing.iter().position(|e| &e.email.id == email),
            _ => open.and_then(|id| self.listing.iter().position(|e| e.email.thread_id == id)),
        };
        let next = match position {
            Some(index) => index.checked_add_signed(step),
            None if step > 0 => Some(0),
            None => self.listing.len().checked_sub(1),
        };
        if let Some(entry) = next.and_then(|index| self.listing.get(index)) {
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

    /// Fetches the newest conversations from the server.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.contacts = cx.global::<AppState>().core.cached_contacts(self.account.id).unwrap_or_default();
        if self.searching.is_some() {
            self.run_search(cx);
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let (account, mailbox) = (self.account.clone(), self.mailbox_id.clone());
        let options = self.options;
        let limit = self.limit.min(MAX_REFRESH);
        let task = state.run(async move { core.list_mailbox(&account, &mailbox, options, limit).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                // Ignore a listing for a search or for other options.
                if this.searching.is_some() || this.options != options {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(listing) => {
                        this.older = if listing.len() >= limit { Older::Maybe } else { Older::None };
                        this.limit = limit.max(PAGE_SIZE);
                        this.listing = listing;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(load_error("mail list", &error, cx)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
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
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let (account, mailbox) = (self.account.clone(), self.mailbox_id.clone());
        let (options, position) = (self.options, self.listing.len());
        let task = state.run(async move { core.list_more(&account, &mailbox, options, position, PAGE_SIZE).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                // The list changed meanwhile (search, other options, refresh).
                if this.older != Older::Loading || this.options != options || this.searching.is_some() {
                    return;
                }
                match result {
                    Ok(page) => {
                        this.older = if page.len() >= PAGE_SIZE { Older::Maybe } else { Older::None };
                        let single = !options.grouped;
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
                        this.limit = this.listing.len().max(PAGE_SIZE);
                    }
                    Err(error) => {
                        this.older = Older::Maybe;
                        this.error = Some(load_error("mail list", &error, cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens a conversation and marks its unread messages as read. A
    /// conversation whose messages are all cached shows at once and is
    /// brought up to date from the server afterwards.
    pub fn select_thread(&mut self, thread_id: String, cx: &mut Context<Self>) {
        // Reloading the open conversation keeps it on screen.
        let reopening = self.thread.as_ref().is_some_and(|t| t.thread_id == thread_id);
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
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
                        for entry in this.listing.iter_mut().filter(|e| unread.contains(&e.email.id)) {
                            entry.email.keywords.insert(kastell_core::model::keyword::SEEN.into(), true);
                        }
                        let pending = this.pending_reply.take_if(|(id, _)| *id == thread_id).map(|(_, kind)| kind);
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
                        if let Some(kind) = pending {
                            this.answer(kind, cx);
                        }
                        this.error = None;
                    }
                    Err(error) => this.error = Some(load_error("conversation", &error, cx)),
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
        self.anchor = Some(thread_id.clone());
        self.pending_reply = Some((thread_id.clone(), kind));
        self.select_thread(thread_id, cx);
    }

    /// What an action from the context menu of a row works on: the whole
    /// selection if the row is part of it, else that row's conversation.
    pub fn menu_targets(&self, thread_id: &str) -> Vec<String> {
        if self.checked.iter().any(|id| id == thread_id) { self.checked.clone() } else { vec![thread_id.to_owned()] }
    }

    /// The conversations chosen for an action on several at once.
    pub fn checked(&self) -> &[String] {
        &self.checked
    }

    /// A click on a row: Ctrl (Cmd on macOS) adds or removes it from the
    /// selection, Shift selects the range from the last chosen row, a plain
    /// click opens the conversation alone.
    pub fn click_row(
        &mut self,
        thread_id: String,
        email_id: String,
        modifiers: gpui_kit::Modifiers,
        cx: &mut Context<Self>,
    ) {
        if modifiers.shift {
            self.select_range(thread_id, cx);
        } else if modifiers.secondary(cx) {
            self.toggle_checked(thread_id, cx);
        } else {
            self.checked.clear();
            self.anchor = Some(thread_id.clone());
            self.selected_email = Some(email_id);
            self.select_thread(thread_id, cx);
        }
    }

    /// Adds a conversation to the selection or takes it out. The open (or
    /// last clicked) conversation joins the selection when it starts.
    pub fn toggle_checked(&mut self, thread_id: String, cx: &mut Context<Self>) {
        if self.checked.is_empty()
            && let Some(open) = self.thread.as_ref().map(|t| t.thread_id.clone()).or_else(|| self.anchor.clone())
            && open != thread_id
        {
            self.checked.push(open);
        }
        if let Some(position) = self.checked.iter().position(|id| *id == thread_id) {
            self.checked.remove(position);
        } else {
            self.checked.push(thread_id.clone());
        }
        self.anchor = Some(thread_id);
        cx.notify();
    }

    /// Selects every conversation from the last chosen one to this one.
    pub fn select_range(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let start = self.anchor.clone().or_else(|| self.thread.as_ref().map(|t| t.thread_id.clone()));
        let position = |id: &str| self.listing.iter().position(|e| e.email.thread_id == id);
        let (Some(from), Some(to)) = (start.as_deref().and_then(position), position(&thread_id)) else {
            return self.toggle_checked(thread_id, cx);
        };
        let (low, high) = if from <= to { (from, to) } else { (to, from) };
        self.checked.clear();
        for entry in &self.listing[low..=high] {
            if !self.checked.contains(&entry.email.thread_id) {
                self.checked.push(entry.email.thread_id.clone());
            }
        }
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.checked.clear();
        cx.notify();
    }

    /// The panel in place of the reader while conversations are chosen:
    /// what is chosen, and the actions for all of them.
    fn render_selection(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let count = self.checked.len().to_string();
        let title = t_args(cx, "selection-count", &[("count", &count)]);
        let ids = self.checked.clone();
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
                    .label(mailbox.name.clone())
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
                    .size(px(56.))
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
                    .max_w(px(520.))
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

    /// An attachment of the open conversation: message, then attachment index.
    fn attachment(&self, message: usize, index: usize) -> Option<kastell_core::model::BodyPart> {
        let thread = self.thread.as_ref()?;
        thread.shown_email(thread.emails.get(message)?).attachments.get(index).cloned()
    }

    /// The bytes of an attachment of an opened (decrypted) message.
    fn opened_attachment(&self, message: usize, index: usize) -> Option<Vec<u8>> {
        let thread = self.thread.as_ref()?;
        match thread.protected.get(&thread.emails.get(message)?.id)? {
            Protected::Opened(opened) => Some(opened.attachments.get(index)?.data.clone()),
            _ => None,
        }
    }

    /// Decrypts and checks the signed or encrypted messages of the open
    /// conversation in the background.
    fn open_protected(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &mut self.thread else { return };
        let state = cx.global::<AppState>().clone();
        for email in thread.emails.iter().filter(|email| kastell_core::crypto::looks_protected(email)) {
            thread.protected.insert(email.id.clone(), Protected::Opening);
            let core = state.core.clone();
            let account = self.account.clone();
            let (email, thread_id) = (email.clone(), thread.thread_id.clone());
            let id = email.id.clone();
            let task = state.run(async move { core.open_protected(&account, &email).await });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    let Some(thread) = this.thread.as_mut().filter(|t| t.thread_id == thread_id) else { return };
                    let state = match result {
                        Ok(Some(opened)) => Protected::Opened(opened),
                        Ok(None) => {
                            thread.protected.remove(&id);
                            cx.notify();
                            return;
                        }
                        Err(error) => Protected::Failed(error.to_string()),
                    };
                    thread.protected.insert(id, state);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Reads the meeting invitations of the open conversation in the background.
    fn read_invitations(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let state = cx.global::<AppState>().clone();
        for email in thread.emails.iter().filter(|email| kastell_core::model::invitation_part(email).is_some()) {
            let core = state.core.clone();
            let account = self.account.clone();
            let (email, thread_id) = (email.clone(), thread.thread_id.clone());
            let task = state.run(async move { core.invitation(&account, &email).await.map(|i| (email.id, i)) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    let Some(thread) = this.thread.as_mut().filter(|t| t.thread_id == thread_id) else { return };
                    match result {
                        Ok((id, Some(invitation))) => {
                            thread.invitations.insert(id, invitation);
                        }
                        Ok((_, None)) => {}
                        // Without the card the attachment is still there.
                        Err(error) => tracing::warn!(%error, "could not read an invitation"),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// The meeting invitation in a message of the open conversation.
    pub fn invitation(&self, message: usize) -> Option<&Invitation> {
        let thread = self.thread.as_ref()?;
        thread.invitations.get(&thread.emails.get(message)?.id)
    }

    /// Whether an answer to an invitation is on its way.
    pub fn is_answering(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| t.answering.is_some())
    }

    /// Answers the invitation in a message (`None` removes a cancelled
    /// meeting from the calendar).
    pub fn answer_invitation(&mut self, message: usize, reply: Option<Reply>, cx: &mut Context<Self>) {
        let Some(thread) = &mut self.thread else { return };
        if thread.answering.is_some() {
            return;
        }
        let Some(email) = thread.emails.get(message) else { return };
        let Some(invitation) = thread.invitations.get(&email.id).cloned() else { return };
        let (id, thread_id) = (email.id.clone(), thread.thread_id.clone());
        thread.answering = Some(id.clone());
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move {
            match reply {
                Some(reply) => core.answer_invitation(&account, &invitation, reply).await,
                None => core.remove_cancelled_meeting(&account, &invitation).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let Some(thread) = this.thread.as_mut().filter(|t| t.thread_id == thread_id) else { return };
                thread.answering = None;
                match result {
                    Ok(invitation) => {
                        thread.invitations.insert(id, invitation);
                        this.error = None;
                        cx.emit(MailViewEvent::CalendarChanged);
                    }
                    Err(error) => toast::core_error("answer invitation", &error, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// How a message is protected, for the line above its text.
    pub fn protection(&self, message: usize) -> Option<&Protected> {
        let thread = self.thread.as_ref()?;
        thread.protected.get(&thread.emails.get(message)?.id)
    }

    /// Downloads an attachment and hands the bytes to `done` on the UI thread.
    fn download_attachment(
        &mut self,
        message: usize,
        index: usize,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, String, Vec<u8>, &mut Context<Self>) + 'static,
    ) {
        let Some(part) = self.attachment(message, index) else { return };
        let name = attachment_file_name(&part);
        if let Some(bytes) = self.opened_attachment(message, index) {
            done(self, name, bytes, cx);
            return;
        }
        let Some(blob) = part.blob_id.clone() else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let (media_type, download_name) = (part.media_type.clone(), name.clone());
        let task =
            state.run(async move { core.download_attachment(&account, &blob, &media_type, &download_name).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(bytes) => done(this, name, bytes, cx),
                Err(error) => {
                    toast::core_error("download attachment", &error, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens an attachment in the app the system uses for its type. The
    /// file goes to a folder of its own in the temporary directory.
    pub fn open_attachment(&mut self, message: usize, index: usize, cx: &mut Context<Self>) {
        let blob = self.attachment(message, index).and_then(|p| p.blob_id).unwrap_or_else(|| {
            // Decrypted attachments have no blob; keep them apart per message.
            let id = self.thread.as_ref().and_then(|t| t.emails.get(message)).map(|e| e.id.clone());
            format!("{}-{index}", id.unwrap_or_default())
        });
        self.download_attachment(message, index, cx, move |this, name, bytes, cx| {
            let dir = std::env::temp_dir().join("kastell-attachments").join(safe_file_name(&blob));
            let path = dir.join(name);
            match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, bytes)) {
                Ok(()) => {
                    cx.open_with_system(&path);
                    this.last_attachment = Some(path);
                }
                Err(error) => toast::error(t_args(cx, "error-generic", &[("details", &error.to_string())]), cx),
            }
            cx.notify();
        });
    }

    /// Asks where to save an attachment, then saves it there.
    pub fn save_attachment(&mut self, message: usize, index: usize, cx: &mut Context<Self>) {
        let Some(part) = self.attachment(message, index) else { return };
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
        let chosen = cx.prompt_for_new_path(&folder, Some(&attachment_file_name(&part)));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else { return };
            this.update(cx, |this, cx| this.save_attachment_to(message, index, path, cx)).ok();
        })
        .detach();
    }

    /// Saves an attachment to the given file.
    pub fn save_attachment_to(
        &mut self,
        message: usize,
        index: usize,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.download_attachment(message, index, cx, move |this, _, bytes, cx| {
            match std::fs::write(&path, bytes) {
                Ok(()) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    toast::success(t_args(cx, "toast-attachment-saved", &[("name", &name)]), cx);
                    this.last_attachment = Some(path);
                }
                Err(error) => toast::error(t_args(cx, "error-generic", &[("details", &error.to_string())]), cx),
            }
            cx.notify();
        });
    }

    /// Shows "Save to files" on attachments when the account keeps files
    /// on the server.
    pub fn set_files(&mut self, files: bool, cx: &mut Context<Self>) {
        self.files = files;
        cx.notify();
    }

    pub fn has_files(&self) -> bool {
        self.files
    }

    /// Stores an attachment in a folder of the account's file storage.
    /// Attachments on the server are copied there without a download;
    /// those of a decrypted message are uploaded.
    pub fn save_attachment_to_files(
        &mut self,
        message: usize,
        index: usize,
        parent: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(part) = self.attachment(message, index) else { return };
        let name = attachment_file_name(&part);
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let opened = self.opened_attachment(message, index);
        if opened.is_none() && part.blob_id.is_none() {
            return;
        }
        let attachment = kastell_core::compose::Attachment {
            blob_id: part.blob_id.clone().unwrap_or_default(),
            name,
            media_type: part.media_type.clone(),
            size: part.size,
        };
        let task = state.run(async move {
            match opened {
                Some(bytes) => {
                    let on_exists = kastell_core::model::OnExists::Rename;
                    core.upload_file(&account, parent.as_deref(), &attachment.name, bytes, on_exists).await
                }
                None => core.save_attachment_to_files(&account, &attachment, parent.as_deref()).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |_, cx| match result {
                Ok(file) => toast::success(t_args(cx, "toast-attachment-saved-files", &[("name", &file.name)]), cx),
                Err(error) => toast::failed("files-error", &error, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Where the last opened or saved attachment was written.
    pub fn last_attachment(&self) -> Option<&std::path::Path> {
        self.last_attachment.as_deref()
    }

    pub fn load_remote_images(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = &mut self.thread {
            thread.remote_images = RemoteImages::Allow;
            cx.notify();
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language();
        let (now, tz) = (Timestamp::now(), TimeZone::system());
        let mut list = div().id("message-list").role(Role::List).flex().flex_col();

        if self.listing.is_empty() && self.loading {
            list = list.child(loading::list(self.density, t(cx, "list-loading"), cx));
        } else if self.listing.is_empty() {
            let key = match (self.searching.is_some(), self.options.filter) {
                (true, _) => "search-empty",
                (false, QuickFilter::All) => "list-empty",
                (false, QuickFilter::Unread) => "list-empty-unread",
                (false, QuickFilter::Flagged) => "list-empty-flagged",
            };
            list = list.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(t(cx, key)));
        }
        let single = self.single_messages();
        let density = self.density;
        let compact = density == Density::Compact;
        let view = cx.entity().downgrade();
        for entry in &self.listing {
            let email = &entry.email;
            let thread_id = email.thread_id.clone();
            let menu_thread = thread_id.clone();
            let email_id = email.id.clone();
            // A conversation being loaded is marked at once.
            let thread_open = match &self.opening {
                Some(opening) => *opening == email.thread_id,
                None => self.thread.as_ref().is_some_and(|t| t.thread_id == email.thread_id),
            };
            let selected = if self.checked.is_empty() {
                match (single, &self.selected_email) {
                    (true, Some(chosen)) => thread_open && *chosen == email.id,
                    _ => thread_open,
                }
            } else {
                self.checked.contains(&email.thread_id)
            };
            // Dragging a chosen row takes the whole selection along.
            let dragged = if self.checked.contains(&email.thread_id) {
                DraggedThreads {
                    account: self.account.id,
                    thread_ids: self.checked.clone(),
                    label: t_args(cx, "selection-count", &[("count", &self.checked.len().to_string())]),
                }
            } else {
                DraggedThreads {
                    account: self.account.id,
                    thread_ids: vec![email.thread_id.clone()],
                    label: email.subject.clone().unwrap_or_default().into(),
                }
            };
            let row_id =
                if single { format!("list-email-{}", email.id) } else { format!("thread-{}", email.thread_id) };
            let unread = email.is_unread();
            let (sender, sender_key) =
                email.sender().map(|a| (a.display().to_owned(), a.email.clone())).unwrap_or_default();
            let subject = email.subject.clone().filter(|s| !s.trim().is_empty());
            let subject: SharedString = subject.map(Into::into).unwrap_or_else(|| t(cx, "list-no-subject"));
            let count = (entry.thread_size > 1).then(|| {
                div()
                    .text_xs()
                    .px_1p5()
                    .rounded_full()
                    .bg(theme.secondary)
                    .text_color(theme.muted_foreground)
                    .child(entry.thread_size.to_string())
                    .id(SharedString::from(format!("count-{}", email.id)))
                    .aria_label(t_args(cx, "list-thread-count", &[("count", &entry.thread_size.to_string())]))
            });
            let unread_dot = unread.then(|| {
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .size(px(10.))
                    .rounded_full()
                    .border_2()
                    .border_color(theme.background)
                    .bg(theme.warning)
            });
            let attachment = email
                .has_attachment
                .then(|| Icon::new(IconName::Paperclip).xsmall().text_color(theme.muted_foreground));
            let flag = email.is_flagged().then(|| Icon::new(IconName::StarFill).small().text_color(theme.warning));
            let date_color = if unread { theme.primary } else { theme.muted_foreground };
            let hovered = self.hovered_row.as_deref() == Some(row_id.as_str());
            let quick = if hovered { self.render_quick_actions(email, cx) } else { None };
            let just_left = self.left_row.as_deref() == Some(row_id.as_str());
            let hover_key = row_id.clone();
            // The checkbox shows while the mouse is over the row or while
            // anything is chosen, in place of the avatar.
            let check =
                (hovered || !self.checked.is_empty()).then(|| self.render_row_check(&email.thread_id, &row_id, cx));
            list = list.child(
                div()
                    .id(SharedString::from(row_id))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.hover_row(&hover_key, *hovered, cx)))
                    .pressable(cx)
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(subject.clone())
                    .flex()
                    .gap_3()
                    .pl_4()
                    .pr_4()
                    .when(compact, |el| el.py_2())
                    .when(!compact, |el| el.py_3())
                    .relative()
                    .border_b_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .when(selected, |el| {
                        el.bg(theme.list_active).child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(theme::SELECTED_STRIPE)
                                .bg(theme.list_active_border),
                        )
                    })
                    .when(!selected, |el| el.hover(|el| el.bg(theme.list_hover)))
                    .child(match (compact, check) {
                        (true, check) => {
                            div().flex_none().w(px(16.)).flex().items_center().children(check).into_any_element()
                        }
                        (false, Some(check)) => div()
                            .flex_none()
                            .size(theme::AVATAR_SIZE)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(check)
                            .into_any_element(),
                        (false, None) => div()
                            .relative()
                            .flex_none()
                            .child(avatar(&sender, &sender_key, theme::AVATAR_SIZE, cx))
                            .children(unread_dot)
                            .into_any_element(),
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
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
                                            .gap_1()
                                            .min_w_0()
                                            .font_weight(if unread { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                            .child({
                                                let contact = contact_for(&self.contacts, &sender_key).cloned();
                                                let (name, address) = (sender.clone(), sender_key.clone());
                                                div()
                                                    .id(SharedString::from(format!("list-sender-{}", email.id)))
                                                    .truncate()
                                                    .child(sender)
                                                    .tooltip(move |window, cx| {
                                                        sender_tooltip(
                                                            contact.as_ref(),
                                                            &name,
                                                            &address,
                                                            None,
                                                            window,
                                                            cx,
                                                        )
                                                    })
                                            })
                                            .children(count),
                                    )
                                    .child(match quick {
                                        Some(actions) => actions,
                                        None => {
                                            let date = div()
                                                .id(SharedString::from(format!("list-date-{}", email.id)))
                                                .role(Role::Paragraph)
                                                .test_support()
                                                .flex_none()
                                                .text_xs()
                                                .text_color(date_color)
                                                .when(unread, |el| el.font_weight(FontWeight::SEMIBOLD))
                                                .child(format::short_date(&email.received_at, language, now, &tz));
                                            if just_left {
                                                date.with_animation(
                                                    SharedString::from(format!("date-in-{}", email.id)),
                                                    Animation::new(QUICK_FADE).with_easing(ease_in_out),
                                                    |date, delta| date.opacity(delta),
                                                )
                                                .into_any_element()
                                            } else {
                                                date.into_any_element()
                                            }
                                        }
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .truncate()
                                            .when(unread, |el| el.font_weight(FontWeight::SEMIBOLD))
                                            .child(subject),
                                    )
                                    .when(compact, |el| el.children(attachment.clone()).children(flag.clone())),
                            )
                            .when(!compact, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_start()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_sm()
                                                .text_color(theme.muted_foreground)
                                                .when(density == Density::Medium, |el| el.truncate())
                                                .when(density == Density::Informative, |el| el.line_clamp(2))
                                                .child(one_line(&email.preview)),
                                        )
                                        .children(attachment)
                                        .children(flag),
                                )
                            }),
                    )
                    .aria_selected(selected)
                    .on_drag(dragged, |dragged, _, _, cx| {
                        let label = dragged.label.clone();
                        cx.new(|_| DragPreview(label))
                    })
                    .on_click(cx.listener(move |this, event: &gpui_kit::ClickEvent, _, cx| {
                        let modifiers = event.modifiers();
                        this.click_row(thread_id.clone(), email_id.clone(), modifiers, cx)
                    }))
                    .context_menu({
                        let (view, thread) = (view.clone(), menu_thread);
                        move |menu, window, cx| list_menu(menu, &view, &thread, window, cx)
                    }),
            );
        }
        // The scrollbar shows where in the list the view is.
        div()
            .size_full()
            .child(list.children(self.render_older(cx)).children(self.render_elsewhere(cx)))
            .overflow_y_scrollbar()
            .id("message-scroll")
    }

    /// Below the results of a search: the other accounts with matches in
    /// their local index, each a button that searches there.
    /// The end of the list while there may be older conversations: loads
    /// them as soon as it scrolls into view, or when pressed.
    fn render_older(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.older == Older::None || self.searching.is_some() || self.listing.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let label = t(cx, if self.older == Older::Loading { "list-older-loading" } else { "list-older" });
        let view = cx.entity().downgrade();
        // Seen inside the scrolled area: load the next page.
        let watcher = gpui_kit::canvas(
            move |bounds, window, cx| {
                if window.content_mask().bounds.intersects(&bounds) {
                    cx.defer(move |cx| {
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |view, cx| view.load_older(cx));
                        }
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        Some(
            div()
                .id("list-older")
                .pressable(cx)
                .role(Role::Button)
                .test_support()
                .aria_label(label.clone())
                .relative()
                .px_4()
                .py_3()
                .text_sm()
                .text_center()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|el| el.bg(theme.list_hover))
                .child(label)
                .child(watcher)
                .on_click(cx.listener(|this, _, _, cx| this.load_older(cx)))
                .into_any_element(),
        )
    }

    fn render_elsewhere(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = self.searching.clone()?;
        if self.elsewhere.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let mut section = div()
            .id("search-elsewhere")
            .role(Role::Group)
            .test_support()
            .aria_label(t(cx, "search-elsewhere"))
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .child(div().text_xs().text_color(theme.muted_foreground).child(t(cx, "search-elsewhere")));
        for (account, name, count) in &self.elsewhere {
            let label = t_args(cx, "search-elsewhere-account", &[("account", name), ("count", &count.to_string())]);
            let (account, text) = (*account, text.clone());
            section =
                section.child(
                    div()
                        .id(SharedString::from(format!("search-in-{account}")))
                        .pressable(cx)
                        .role(Role::Button)
                        .test_support()
                        .aria_label(label.clone())
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(theme.radius)
                        .text_sm()
                        .cursor_pointer()
                        .hover(|el| el.bg(theme.list_hover))
                        .child(Icon::new(IconName::Search).small().text_color(theme.muted_foreground))
                        .child(label)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(MailViewEvent::SearchIn { account, text: text.clone() })
                        })),
                );
        }
        Some(section.into_any_element())
    }

    fn render_actions(email: &Email, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let compose = |mode: ComposeMode| cx.listener(move |_, _, _, cx| cx.emit(MailViewEvent::Compose(mode.clone())));
        let boxed = Box::new(email.clone());
        let mut row = div().flex().flex_wrap().gap_2();
        if email.has_keyword(kastell_core::model::keyword::DRAFT) {
            row = row.child(
                Button::new(SharedString::from(format!("edit-draft-{index}")))
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::SquarePen))
                    .label(t(cx, "reader-edit-draft"))
                    .on_click(compose(ComposeMode::SavedDraft(boxed))),
            );
            return row.into_any_element();
        }
        row.child(
            Button::new(SharedString::from(format!("reply-{index}")))
                .outline()
                .small()
                .icon(Icon::new(IconName::Reply))
                .label(t(cx, "reader-reply"))
                .on_click(compose(ComposeMode::Reply { original: boxed.clone(), all: false })),
        )
        .child(
            Button::new(SharedString::from(format!("reply-all-{index}")))
                .outline()
                .small()
                .icon(Icon::new(IconName::ReplyAll))
                .label(t(cx, "reader-reply-all"))
                .on_click(compose(ComposeMode::Reply { original: boxed.clone(), all: true })),
        )
        .child(
            Button::new(SharedString::from(format!("forward-{index}")))
                .outline()
                .small()
                .icon(Icon::new(IconName::Forward))
                .label(t(cx, "reader-forward"))
                .on_click(compose(ComposeMode::Forward(boxed))),
        )
        .into_any_element()
    }

    fn render_attachments(view: &MessageView, index: usize, files: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if view.attachments.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language();
        let (open_label, save_label) = (t(cx, "attachment-open"), t(cx, "attachment-save"));
        let files_label = t(cx, "attachment-save-files");
        let cards: Vec<_> = view
            .attachments
            .iter()
            .enumerate()
            .map(|(i, attachment)| {
                let icon = if attachment.media_type.starts_with("text/") || attachment.media_type == "application/pdf" {
                    IconName::FileText
                } else {
                    IconName::File
                };
                let size = (attachment.size > 0).then(|| format::file_size(attachment.size, language));
                div()
                    .id(SharedString::from(format!("attachment-{index}-{i}")))
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(SharedString::from(attachment.name.clone()))
                    .flex()
                    .items_center()
                    .gap_3()
                    .w(px(300.))
                    .p_3()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .size(px(36.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius)
                            .bg(theme.secondary)
                            .child(Icon::new(icon).small().text_color(theme.muted_foreground)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(attachment.name.clone()),
                            )
                            .flex_1()
                            .children(size.map(|size| div().text_xs().text_color(theme.muted_foreground).child(size))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("attachment-open-{index}-{i}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::ExternalLink))
                            .accessibility_label(open_label.clone())
                            .tooltip(open_label.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.open_attachment(index, i, cx))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("attachment-save-{index}-{i}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Download))
                            .accessibility_label(save_label.clone())
                            .tooltip(save_label.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.save_attachment(index, i, cx))),
                    )
                    .children(files.then(|| {
                        Button::new(SharedString::from(format!("attachment-files-{index}-{i}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::FolderOpen))
                            .accessibility_label(files_label.clone())
                            .tooltip(files_label.clone())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(MailViewEvent::SaveToFiles { message: index, index: i })
                            }))
                    }))
            })
            .collect();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_4()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(IconName::Paperclip).xsmall())
                        .child(SharedString::from(t(cx, "reader-attachments").to_uppercase())),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("attachments-{index}")))
                        .role(Role::List)
                        .test_support()
                        .aria_label(t(cx, "reader-attachments"))
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(cards),
                )
                .into_any_element(),
        )
    }

    /// The line that says whether a message is encrypted and who signed it.
    fn render_protection(protected: &Protected, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (icon, text, color) = match protected {
            Protected::Opening => (IconName::Lock, t(cx, "crypto-opening"), theme.muted_foreground),
            Protected::Failed(details) => {
                (IconName::ShieldAlert, t_args(cx, "crypto-failed", &[("details", details)]), theme.danger)
            }
            Protected::Opened(opened) => {
                let (key, detail) = reader::protection_text(opened);
                let color = match opened.signature {
                    kastell_core::crypto::SignatureStatus::Bad => theme.danger,
                    kastell_core::crypto::SignatureStatus::UnknownKey { .. }
                    | kastell_core::crypto::SignatureStatus::Untrusted { .. } => theme.warning,
                    _ => theme.success,
                };
                let icon = if opened.encrypted { IconName::Lock } else { IconName::ShieldCheck };
                (icon, t_args(cx, key, &[("signer", &detail)]), color)
            }
        };
        div()
            .id(SharedString::from(format!("protection-{index}")))
            .role(Role::Status)
            .test_support()
            .aria_label(text.clone())
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .text_color(color)
            .child(Icon::new(icon).small())
            .child(div().min_w_0().child(text))
            .into_any_element()
    }

    /// The card of a meeting invitation, with the buttons to answer it.
    fn render_invitation(invitation: &Invitation, index: usize, answering: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language().to_owned();
        let event = invitation.existing.as_ref().unwrap_or(&invitation.event);
        let when = reader::meeting_time(event, &language, &TimeZone::system());
        let location = event.location();
        let organizer = invitation
            .organizer()
            .map(|(name, email)| if name.is_empty() { email } else { format!("{name} <{email}>") })
            .unwrap_or_default();
        let status = t(cx, reader::invitation_status_key(invitation));
        let reply = invitation.reply();
        let answer = |id: &str, key: &str, icon: IconName, choice: Reply, cx: &mut Context<Self>| {
            Button::new(SharedString::from(format!("{id}-{index}")))
                .small()
                .outline()
                .icon(icon)
                .label(t(cx, key))
                .toggled(reply == Some(choice))
                .disabled(answering)
                .on_click(cx.listener(move |this, _, _, cx| this.answer_invitation(index, Some(choice), cx)))
        };
        let mut buttons = Vec::new();
        if invitation.is_open() {
            buttons.push(answer("invitation-accept", "invitation-accept", IconName::Check, Reply::Accepted, cx));
            buttons.push(answer("invitation-tentative", "invitation-maybe", IconName::Info, Reply::Tentative, cx));
            buttons.push(answer("invitation-decline", "invitation-decline", IconName::Close, Reply::Declined, cx));
        }
        if invitation.method == Method::Cancel && invitation.existing.is_some() {
            buttons.push(
                Button::new(SharedString::from(format!("invitation-remove-{index}")))
                    .small()
                    .outline()
                    .icon(IconName::Trash)
                    .label(t(cx, "invitation-remove"))
                    .disabled(answering)
                    .on_click(cx.listener(move |this, _, _, cx| this.answer_invitation(index, None, cx))),
            );
        }
        let line = |label: SharedString, value: String| {
            (!value.is_empty()).then(|| {
                div()
                    .flex()
                    .gap_2()
                    .text_sm()
                    .child(div().w(px(90.)).flex_none().text_color(theme.muted_foreground).child(label))
                    .child(div().min_w_0().child(value))
            })
        };
        div()
            .id(SharedString::from(format!("invitation-{index}")))
            .role(Role::Group)
            .test_support()
            .aria_label(SharedString::from(format!("{}: {}", t(cx, "invitation-title"), event.title())))
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(IconName::Calendar).text_color(theme.primary))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(event.title())),
            )
            .children(line(t(cx, "invitation-when"), when))
            .children(line(t(cx, "invitation-where"), location))
            .children(line(t(cx, "invitation-organizer"), organizer))
            .child(
                div()
                    .id(SharedString::from(format!("invitation-status-{index}")))
                    .role(Role::Status)
                    .test_support()
                    .aria_label(status.clone())
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(status),
            )
            .when(!buttons.is_empty(), |el| el.child(div().flex().flex_wrap().gap_2().children(buttons)))
            .into_any_element()
    }

    fn render_message(
        view: MessageView,
        email: &Email,
        contact: Option<Contact>,
        parts: MessageParts,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let actions = Self::render_actions(email, index, cx);
        let MessageParts { protection, invitation, attachments } = parts;
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language();
        let (sender, sender_email) =
            email.sender().map(|a| (a.display().to_owned(), a.email.clone())).unwrap_or_default();
        let recipients = |label: SharedString, value: &str| {
            (!value.is_empty()).then(|| {
                div()
                    .flex()
                    .gap_1()
                    .text_sm()
                    .min_w_0()
                    .child(div().flex_none().text_color(theme.muted_foreground).child(format!("{label}:")))
                    .child(div().min_w_0().truncate().child(value.to_owned()))
            })
        };
        let address = (!sender_email.is_empty() && sender_email != sender)
            .then(|| div().text_sm().text_color(theme.muted_foreground).truncate().child(format!("<{sender_email}>")));
        let body = match &view.body {
            Body::Html(html) => TextView::html(SharedString::from(format!("body-{}", view.id)), html.html.clone())
                .selectable(true)
                .into_any_element(),
            Body::Preview(text) => div().child(text.clone()).into_any_element(),
        };
        div()
            .id(SharedString::from(format!("message-{index}")))
            .flex()
            .flex_col()
            .gap_4()
            .p_5()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                div()
                    .id(SharedString::from(format!("message-header-{index}")))
                    .role(Role::Group)
                    .test_support()
                    .aria_label(SharedString::from(view.from.clone()))
                    .flex()
                    .items_start()
                    .gap_3()
                    .pb_4()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(avatar(&sender, &sender_email, px(40.), cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap_2()
                                    .min_w_0()
                                    .child({
                                        let hint = t(
                                            cx,
                                            if contact.is_some() {
                                                "sender-open-contact"
                                            } else {
                                                "sender-create-contact"
                                            },
                                        );
                                        let (name, address) = (sender.clone(), sender_email.clone());
                                        let target = email.sender().cloned();
                                        div()
                                            .id(SharedString::from(format!("sender-{index}")))
                                            .role(Role::Link)
                                            .test_support()
                                            .pressable(cx)
                                            .aria_label(SharedString::from(sender.clone()))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .cursor_pointer()
                                            .hover(|el| el.underline())
                                            .child(sender)
                                            .tooltip(move |window, cx| {
                                                sender_tooltip(
                                                    contact.as_ref(),
                                                    &name,
                                                    &address,
                                                    Some(hint.clone()),
                                                    window,
                                                    cx,
                                                )
                                            })
                                            .when_some(target, |el, target| {
                                                el.on_click(cx.listener(move |_, _, _, cx| {
                                                    cx.emit(MailViewEvent::ShowContact(target.clone()))
                                                }))
                                            })
                                    })
                                    .children(address),
                            )
                            .children(recipients(t(cx, "reader-to"), &view.to))
                            .children(recipients(t(cx, "reader-cc"), &view.cc)),
                    )
                    .child(div().flex_none().text_xs().text_color(theme.muted_foreground).child(format::long_date(
                        &view.received_at,
                        language,
                        &TimeZone::system(),
                    ))),
            )
            .children(protection)
            .children(invitation)
            .child(body)
            .children(attachments)
            .child(actions)
            .into_any_element()
    }

    fn render_reader(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.checked.is_empty() {
            return self.render_selection(cx);
        }
        if self.opening.is_some() {
            return loading::reader(t(cx, "reader-loading"), cx);
        }
        let theme = cx.theme().clone();
        let Some(thread) = &self.thread else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::Mail).large())
                .child(t(cx, "reader-empty"))
                .into_any_element();
        };
        let shown = thread.shown();
        let views: Vec<MessageView> =
            shown.iter().map(|e| reader::message_view_with(e, thread.remote_images, &thread.inline_images)).collect();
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
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .bg(theme.info)
                .text_color(theme.info_foreground)
                .text_sm()
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    Button::new("load-images")
                        .small()
                        .label(t(cx, "reader-load-images"))
                        .on_click(cx.listener(|this, _, _, cx| this.load_remote_images(cx))),
                )
        });
        let subject = reader::thread_subject(&shown);
        let toolbar = self.render_toolbar(thread, cx);
        let protections: Vec<Option<Protected>> =
            thread.emails.iter().map(|e| thread.protected.get(&e.id).cloned()).collect();
        let invitations: Vec<Option<Invitation>> =
            thread.emails.iter().map(|e| thread.invitations.get(&e.id).cloned()).collect();
        let answering = thread.answering.is_some();
        let files = self.files;
        let emails = shown;
        let messages: Vec<AnyElement> = views
            .into_iter()
            .zip(&emails)
            .enumerate()
            .map(|(i, (view, email))| {
                let contact =
                    contact_for(&self.contacts, email.sender().map(|a| a.email.as_str()).unwrap_or("")).cloned();
                let protection = protections[i].as_ref().map(|p| Self::render_protection(p, i, cx));
                let invitation = invitations[i].as_ref().map(|inv| Self::render_invitation(inv, i, answering, cx));
                let attachments = Self::render_attachments(&view, i, files, cx);
                let parts = MessageParts { protection, invitation, attachments };
                Self::render_message(view, email, contact, parts, i, cx)
            })
            .collect();
        div()
            .id("reader")
            .role(Role::Article)
            .test_support()
            .aria_label(SharedString::from(subject.clone()))
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div().id("reader-scroll").flex_1().min_h_0().overflow_y_scrollbar().child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .px_8()
                        .py_6()
                        .child(div().text_2xl().font_weight(FontWeight::BOLD).child(subject))
                        .children(banner)
                        .children(messages),
                ),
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
        div()
            .size_full()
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
            .child(div().flex_1().min_w_0().h_full().child(self.render_reader(cx)))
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
