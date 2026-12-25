//! The dialog that searches everything: mail, contacts, events and files, of
//! one account or of all.
//!
//! What is on this device shows while typing. A moment later the servers add
//! what only they know. Without a filter the results are grouped by kind.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Icon, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, HighlightStyle,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, Role, ScrollHandle, SharedString, Styled,
    StyledText, Subscription, Task, TestSupportExt, Window, div, prelude::*,
};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use kastell_core::account::{Account, AccountId};
use kastell_core::model::{Email, FileNode, format_addresses};
use kastell_core::search::Query;
use kastell_core::service::{Found, FoundContact, FoundEvent, FoundFile, FoundMail};

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys;
use crate::calendar_view::{owned_key, parse_color};
use crate::clock;
use crate::contacts_view::contact_key;
use crate::files_view::file_icon;
use crate::format::{file_size, format_date, short_date};
use crate::i18n::{I18n, t, t_args};
use crate::mail_view::one_line;
use crate::main_window::avatar;
use crate::state::AppState;
use crate::text_size::{SmallestText as _, sized, sized_px};
use crate::theme;
use crate::toast;

/// How long after the last key this device is searched.
pub const LOCAL_DELAY: Duration = Duration::from_millis(120);

/// How long after that the servers are asked, so that they do not search for
/// every letter.
pub const SERVER_DELAY: Duration = Duration::from_millis(500);

/// How many results of each kind there are at most.
const LIMIT: usize = 50;

/// How many of each kind show while all kinds do, so that every group is
/// in view.
pub const PER_GROUP: usize = 3;

/// What can be found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mail,
    Contacts,
    Events,
    Files,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Mail, Kind::Contacts, Kind::Events, Kind::Files];

    /// The name in element ids and translation keys.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Mail => "mail",
            Kind::Contacts => "contacts",
            Kind::Events => "events",
            Kind::Files => "files",
        }
    }
}

/// A result, to recognize it when the list changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitId {
    pub kind: Kind,
    pub account: AccountId,
    pub id: String,
}

impl HitId {
    pub fn element_id(&self) -> SharedString {
        format!("everywhere-{}-{}-{}", self.kind.as_str(), self.account, self.id).into()
    }
}

/// A result to show where it belongs.
#[derive(Debug, Clone)]
pub enum Hit {
    Mail {
        account: AccountId,
        email: Box<Email>,
    },
    /// `key` as [`contact_key`] makes it.
    Contact {
        account: AccountId,
        key: String,
    },
    /// `key` as [`owned_key`] makes it.
    Event {
        account: AccountId,
        key: String,
        date: Date,
    },
    File {
        account: AccountId,
        file: FileNode,
    },
}

#[derive(Debug, Clone)]
pub enum GlobalSearchEvent {
    Open(Hit),
    Closed,
}

/// An account that can be searched.
#[derive(Debug, Clone)]
pub struct SearchAccount {
    pub account: Account,
    pub name: SharedString,
    /// Whether its server keeps files.
    pub files: bool,
}

/// How far a search is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Nothing is typed.
    Idle,
    /// This device is being searched, or about to be.
    Local,
    /// The results of this device show, the servers are being asked.
    Servers,
    Done,
}

pub struct GlobalSearchView {
    accounts: Vec<SearchAccount>,
    /// The account to search; `None` for all.
    scope: Option<AccountId>,
    /// The kind to show; `None` for all, in groups.
    kind: Option<Kind>,
    input: Entity<InputState>,
    query: Query,
    found: Found,
    stage: Stage,
    /// Why results are missing, by account.
    problems: Vec<(AccountId, SharedString)>,
    /// The result Enter opens; the first one, if it is not shown.
    marked: Option<HitId>,
    scroll: ScrollHandle,
    focus_handle: FocusHandle,
    /// The running search; replacing it drops its results.
    search: Task<()>,
    _subscription: Subscription,
}

impl EventEmitter<GlobalSearchEvent> for GlobalSearchView {}

impl Focusable for GlobalSearchView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl GlobalSearchView {
    /// Searches `scope` at first, one of `accounts`.
    pub fn new(
        accounts: Vec<SearchAccount>,
        scope: Option<AccountId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "everywhere-placeholder");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.search(LOCAL_DELAY, cx),
            InputEvent::PressEnter { .. } => this.open_marked(cx),
            _ => {}
        });
        Self {
            accounts,
            scope,
            kind: None,
            input,
            query: Query::default(),
            found: Found::default(),
            stage: Stage::Idle,
            problems: Vec::new(),
            marked: None,
            scroll: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            search: Task::ready(()),
            _subscription: subscription,
        }
    }

    pub fn scope(&self) -> Option<AccountId> {
        self.scope
    }

    pub fn kind(&self) -> Option<Kind> {
        self.kind
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    pub fn found(&self) -> &Found {
        &self.found
    }

    /// Searches another account, or all of them.
    pub fn set_scope(&mut self, scope: Option<AccountId>, window: &mut Window, cx: &mut Context<Self>) {
        self.scope = scope;
        if self.kind == Some(Kind::Files) && !self.has_files() {
            self.kind = None;
        }
        window.focus(&self.input.focus_handle(cx), cx);
        self.search(Duration::ZERO, cx);
    }

    /// Shows one kind only, or all in groups.
    pub fn set_kind(&mut self, kind: Option<Kind>, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        self.marked = None;
        self.scroll.scroll_to_item(0);
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    fn searched(&self) -> impl Iterator<Item = &SearchAccount> {
        self.accounts.iter().filter(|a| self.scope.is_none_or(|scope| scope == a.account.id))
    }

    fn has_files(&self) -> bool {
        self.searched().any(|a| a.files)
    }

    /// Starts over with what is typed.
    fn search(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_owned();
        let query = Query::parse(&text);
        self.problems.clear();
        if query.is_empty() {
            self.query = query;
            self.found = Found::default();
            self.stage = Stage::Idle;
            self.search = Task::ready(());
            cx.notify();
            return;
        }
        // Until the new results are there, the old ones stay on screen.
        self.stage = Stage::Local;
        let accounts: Vec<SearchAccount> = self.searched().cloned().collect();
        let state = cx.global::<AppState>().clone();
        let now = clock::now(cx);
        self.search = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let ids: Vec<AccountId> = accounts.iter().map(|a| a.account.id).collect();
            let found = state.run({
                let (core, text) = (state.core.clone(), text.clone());
                async move { core.search_everything(&ids, &text, now, &TimeZone::system(), LIMIT) }
            });
            let found = found.await;
            let shown = this.update(cx, |this, cx| {
                this.query = query.clone();
                this.scroll.scroll_to_item(0);
                this.marked = None;
                this.found = toast::stored(found, cx).unwrap_or_default();
                this.stage = Stage::Servers;
                cx.notify();
            });
            // One letter finds too much to bother the servers.
            if shown.is_ok() && text.chars().count() > 1 {
                cx.background_executor().timer(SERVER_DELAY).await;
                // All at once: a slow server does not hold up the others.
                let searches: Vec<Task<()>> = accounts
                    .into_iter()
                    .map(|account| ask_server(account, &text, &query, &state, this.clone(), cx))
                    .collect();
                for search in searches {
                    search.await;
                }
            }
            this.update(cx, |this, cx| {
                this.stage = Stage::Done;
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    fn add_problem(&mut self, account: AccountId, error: &kastell_core::Error, cx: &App) {
        tracing::warn!(%error, "a server could not be searched");
        let text = toast::error_text(error, cx);
        if !self.problems.iter().any(|(id, known)| *id == account && *known == text) {
            self.problems.push((account, text));
        }
    }

    fn ids(&self, kind: Kind) -> Vec<HitId> {
        let hit = |account, id| HitId { kind, account, id };
        match kind {
            Kind::Mail => self.found.mails.iter().map(|m| hit(m.account, m.entry.email.thread_id.clone())).collect(),
            Kind::Contacts => self.found.contacts.iter().map(|c| hit(c.account, contact_key(&c.contact))).collect(),
            Kind::Events => {
                self.found.events.iter().map(|e| hit(e.account, owned_key(&e.event.owner, &e.event.id))).collect()
            }
            Kind::Files => self.found.files.iter().map(|f| hit(f.account, f.file.id.clone())).collect(),
        }
    }

    /// The results on screen by kind, with how many there are of it.
    fn groups(&self) -> Vec<(Kind, usize, Vec<HitId>)> {
        let kinds = Kind::ALL.into_iter().filter(|kind| self.kind.is_none_or(|chosen| chosen == *kind));
        kinds
            .map(|kind| {
                let mut ids = self.ids(kind);
                let total = ids.len();
                if self.kind.is_none() {
                    ids.truncate(PER_GROUP);
                }
                (kind, total, ids)
            })
            .filter(|(_, total, _)| *total > 0)
            .collect()
    }

    /// The results on screen, from top to bottom.
    pub fn shown(&self) -> Vec<HitId> {
        self.groups().into_iter().flat_map(|(_, _, ids)| ids).collect()
    }

    /// The result Enter opens.
    pub fn marked(&self) -> Option<HitId> {
        let shown = self.shown();
        shown.iter().find(|id| Some(*id) == self.marked.as_ref()).or(shown.first()).cloned()
    }

    /// Marks the next or the previous result.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let groups = self.groups();
        let marked = self.marked();
        // Each group starts with its heading.
        let rows: Vec<(usize, HitId)> = groups
            .into_iter()
            .flat_map(|(_, _, ids)| std::iter::once(None).chain(ids.into_iter().map(Some)))
            .enumerate()
            .filter_map(|(row, id)| Some((row, id?)))
            .collect();
        let Some(at) = rows.iter().position(|(_, id)| Some(id) == marked.as_ref()) else { return };
        let to = at.saturating_add_signed(by).min(rows.len() - 1);
        self.scroll.scroll_to_item(if to == 0 { 0 } else { rows[to].0 });
        self.marked = Some(rows[to].1.clone());
        cx.notify();
    }

    fn open_marked(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.marked() {
            self.open(&id, cx);
        }
    }

    pub fn open(&mut self, id: &HitId, cx: &mut Context<Self>) {
        let Some(index) = self.ids(id.kind).iter().position(|other| other == id) else { return };
        let account = id.account;
        let hit = match id.kind {
            Kind::Mail => Hit::Mail { account, email: Box::new(self.found.mails[index].entry.email.clone()) },
            Kind::Contacts => Hit::Contact { account, key: id.id.clone() },
            Kind::Events => {
                let start = self.found.events[index].occurrence.start;
                let date = start.to_zoned_datetime(TimeZone::system()).date();
                Hit::Event { account, key: id.id.clone(), date }
            }
            Kind::Files => Hit::File { account, file: self.found.files[index].file.clone() },
        };
        cx.emit(GlobalSearchEvent::Open(hit));
    }

    /// The name of an account, where results of several show.
    fn account_name(&self, id: AccountId) -> Option<SharedString> {
        if self.scope.is_some() || self.accounts.len() < 2 {
            return None;
        }
        self.name_of(id)
    }

    fn name_of(&self, id: AccountId) -> Option<SharedString> {
        self.accounts.iter().find(|a| a.account.id == id).map(|a| a.name.clone())
    }

    fn render_scope(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.accounts.len() < 2 {
            return None;
        }
        let all = t(cx, "everywhere-all-accounts");
        let name = self.scope.and_then(|id| self.name_of(id)).unwrap_or_else(|| all.clone());
        let mut choices = vec![(None, all)];
        choices.extend(self.accounts.iter().map(|a| (Some(a.account.id), a.name.clone())));
        let (scope, weak) = (self.scope, cx.entity().downgrade());
        let label = t(cx, "everywhere-accounts");
        Some(
            Button::new("everywhere-scope")
                .outline()
                .dropdown_caret(true)
                .accessibility_label(t_args(cx, "everywhere-account", &[("account", &name)]))
                .child(div().max_w(sized(180.)).truncate().child(name))
                .dropdown_menu(move |mut menu, _, cx| {
                    menu = menu.accessibility_label(label.clone()).scrollable(true).max_h(sized_px(360., cx));
                    for (id, name) in &choices {
                        let (id, weak) = (*id, weak.clone());
                        menu = menu.item(PopupMenuItem::new(name.clone()).checked(scope == id).on_click(
                            move |_, window, cx| {
                                weak.update(cx, |this, cx| this.set_scope(id, window, cx)).ok();
                            },
                        ));
                        if id.is_none() {
                            menu = menu.separator();
                        }
                    }
                    menu
                })
                .access_key(t(cx, "everywhere-accounts"))
                .into_any_element(),
        )
    }

    fn render_kinds(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let files = self.has_files();
        let kinds = Kind::ALL.into_iter().filter(|kind| *kind != Kind::Files || files).map(Some);
        let tabs: Vec<AnyElement> = std::iter::once(None)
            .chain(kinds)
            .map(|kind| {
                let name = kind.map_or("all", Kind::as_str);
                let label = t(cx, &format!("everywhere-{name}"));
                let active = self.kind == kind;
                div()
                    .id(SharedString::from(format!("everywhere-kind-{name}")))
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
                    .on_click(cx.listener(move |this, _, window, cx| this.set_kind(kind, window, cx)))
                    .access_key(t(cx, &format!("everywhere-{name}")))
                    .into_any_element()
            })
            .collect();
        div()
            .id("everywhere-kinds")
            .role(Role::TabList)
            .test_support()
            .aria_label(t(cx, "everywhere-kinds"))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .children(tabs)
    }

    /// A line of a result, with what matches the search in bold.
    fn line(&self, text: impl Into<SharedString>) -> StyledText {
        let text = text.into();
        let bold = HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() };
        let ranges: Vec<_> = self.query.highlights(&text).into_iter().map(|range| (range, bold)).collect();
        StyledText::new(text).with_highlights(ranges)
    }

    fn render_heading(&self, kind: Kind, total: usize, shown: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let name = t(cx, &format!("everywhere-{}", kind.as_str()));
        let count = if total >= LIMIT { format!("{LIMIT}+") } else { total.to_string() };
        let more = (shown < total).then(|| {
            Button::new(SharedString::from(format!("everywhere-more-{}", kind.as_str())))
                .link()
                .small()
                .label(t(cx, "everywhere-show-all"))
                .accessibility_label(t_args(cx, "everywhere-show-all-of", &[("kind", &name)]))
                .on_click(cx.listener(move |this, _, window, cx| this.set_kind(Some(kind), window, cx)))
                .access_key(t_args(cx, "everywhere-show-all-of", &[("kind", &name)]))
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(sized(32.))
            .px_3()
            .text_smallest(cx)
            .text_color(theme.muted_foreground)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(SharedString::from(name.to_uppercase())))
            .child(count)
            .child(div().flex_1())
            .children(more)
            .into_any_element()
    }

    /// The frame every result shares: a picture, two lines and what is on
    /// the right.
    fn render_row(&self, id: HitId, marked: bool, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let account = self.account_name(id.account);
        let label = [Some(&row.title), Some(&row.detail), row.side.as_ref(), account.as_ref()]
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .map(SharedString::as_ref)
            .collect::<Vec<_>>()
            .join(", ");
        let (text, muted) = match marked {
            true => (theme::open_row_text(&theme), theme::open_row_muted(&theme)),
            false => (theme.popover_foreground, theme.muted_foreground),
        };
        let right = div()
            .flex()
            .flex_none()
            .flex_col()
            .items_end()
            .gap_0p5()
            .text_smallest(cx)
            .text_color(muted)
            .children(row.side)
            .children(account.map(|name| div().max_w(sized(140.)).truncate().child(name)));
        let number_id = id.element_id();
        div()
            .id(id.element_id())
            .pressable(cx)
            .role(Role::ListItem)
            .test_support()
            .aria_label(SharedString::from(label))
            .aria_selected(marked)
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .cursor_pointer()
            .text_color(text)
            .when(marked, |el| el.bg(theme::open_row(&theme)))
            .when(!marked, |el| el.hover(|el| el.bg(theme.list_hover)))
            .child(row.picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().child(self.line(row.title)))
                    .when(!row.detail.is_empty(), |el| {
                        el.child(div().truncate().text_sm().text_color(muted).child(self.line(row.detail)))
                    }),
            )
            .child(right)
            .on_click(cx.listener(move |this, _, _, cx| this.open(&id, cx)))
            .access_number(number_id)
            .into_any_element()
    }

    fn row(&self, kind: Kind, index: usize, cx: &App) -> Row {
        match kind {
            Kind::Mail => mail_row(&self.found.mails[index], cx),
            Kind::Contacts => contact_row(&self.found.contacts[index], cx),
            Kind::Events => event_row(&self.found.events[index], cx),
            Kind::Files => file_row(&self.found.files[index], cx),
        }
    }

    fn render_results(&self, cx: &mut Context<Self>) -> AnyElement {
        let groups = self.groups();
        if groups.is_empty() {
            return self.render_nothing(cx);
        }
        let marked = self.marked();
        let mut rows = Vec::new();
        for (kind, total, ids) in groups {
            rows.push(self.render_heading(kind, total, ids.len(), cx));
            for (index, id) in ids.into_iter().enumerate() {
                let is_marked = marked.as_ref() == Some(&id);
                rows.push(self.render_row(id, is_marked, self.row(kind, index, cx), cx));
            }
            if self.kind.is_some() && total >= LIMIT {
                let text = t_args(cx, "everywhere-limit", &[("count", &LIMIT.to_string())]);
                rows.push(div().p_3().text_sm().text_color(cx.theme().muted_foreground).child(text).into_any_element());
            }
        }
        div()
            .id("everywhere-results")
            .role(Role::List)
            .test_support()
            .aria_label(t(cx, "search-results"))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_2()
            .pb_2()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(rows)
            .into_any_element()
    }

    /// What shows instead of results: a hint, or that there are none. That
    /// is only said once every server has answered.
    fn render_nothing(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = match (self.stage, self.scope.and_then(|id| self.account_with_name(id))) {
            (Stage::Idle, _) => t(cx, "everywhere-hint"),
            (Stage::Local | Stage::Servers, _) => t(cx, "everywhere-searching"),
            (Stage::Done, Some(name)) => t_args(cx, "everywhere-empty-in", &[("account", &name)]),
            (Stage::Done, None) => t(cx, "search-empty"),
        };
        let widen = (self.stage == Stage::Done && self.scope.is_some() && self.accounts.len() > 1).then(|| {
            Button::new("everywhere-widen")
                .outline()
                .label(t(cx, "everywhere-widen"))
                .on_click(cx.listener(|this, _, window, cx| this.set_scope(None, window, cx)))
                .access_key(t(cx, "everywhere-widen"))
        });
        // The kind that is chosen may hide results of the others.
        let others = (self.stage == Stage::Done && self.kind.is_some() && !self.found.is_empty()).then(|| {
            Button::new("everywhere-other-kinds")
                .outline()
                .label(t(cx, "everywhere-other-kinds"))
                .on_click(cx.listener(|this, _, window, cx| this.set_kind(None, window, cx)))
                .access_key(t(cx, "everywhere-other-kinds"))
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .text_color(cx.theme().muted_foreground)
            .child(Icon::new(IconName::Search).large())
            .child(
                div()
                    .id("everywhere-nothing")
                    .role(Role::Status)
                    .test_support()
                    .aria_label(text.clone())
                    .text_center()
                    .child(text),
            )
            .child(div().flex().gap_2().children(others).children(widen))
            .into_any_element()
    }

    fn account_with_name(&self, id: AccountId) -> Option<SharedString> {
        self.name_of(id).filter(|_| self.accounts.len() > 1)
    }

    /// Which servers did not answer, whether others still do, and the keys.
    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let problems = self.problems.iter().map(|(account, details)| {
            let name = self.name_of(*account).unwrap_or_default();
            let text = t_args(cx, "everywhere-incomplete", &[("account", &name), ("details", details)]);
            div()
                .id(SharedString::from(format!("everywhere-problem-{account}")))
                .role(Role::Status)
                .test_support()
                .aria_label(text.clone())
                .text_color(theme.warning)
                .child(text)
        });
        let state = if self.stage == Stage::Servers { "everywhere-servers" } else { "everywhere-keys" };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .px_5()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .text_smallest(cx)
            .children(problems.collect::<Vec<_>>())
            .child(div().text_color(theme.muted_foreground).child(t(cx, state)))
    }
}

/// Asks the server of one account, and adds what it finds.
fn ask_server(
    account: SearchAccount,
    text: &str,
    query: &Query,
    state: &AppState,
    view: gpui_kit::WeakEntity<GlobalSearchView>,
    cx: &mut gpui_kit::AsyncApp,
) -> Task<()> {
    let SearchAccount { account, files, .. } = account;
    let id = account.id;
    let asked = std::time::Instant::now();
    let mails = account.has_mail().then(|| {
        let (core, account, text) = (state.core.clone(), account.clone(), text.to_owned());
        state.run(async move { core.search_completely(&account, &text, LIMIT).await })
    });
    // The fields of messages, such as "from:", mean nothing to files.
    let files = (files && query.terms.iter().all(|term| term.field.is_none())).then(|| {
        let (core, account, text) = (state.core.clone(), account, query.words());
        state.run(async move {
            let found = core.search_files(&account, &text, LIMIT).await?;
            Ok::<_, kastell_core::Error>((found, core.cached_files(account.id)?))
        })
    });
    cx.spawn(async move |cx| {
        if let Some(mails) = mails {
            let result = mails.await;
            view.update(cx, |this, cx| {
                match result {
                    Ok(search) => {
                        let core = cx.global::<AppState>().core.clone();
                        this.found.set_mails(id, core.without_leaving(id, None, asked, search.entries), LIMIT);
                        if let Some(error) = &search.incomplete {
                            this.add_problem(id, error, cx);
                        }
                    }
                    Err(error) => this.add_problem(id, &error, cx),
                }
                cx.notify();
            })
            .ok();
        }
        if let Some(files) = files {
            let result = files.await;
            view.update(cx, |this, cx| {
                match result {
                    Ok((found, all)) => this.found.add_files(id, found, &all, LIMIT),
                    Err(error) => this.add_problem(id, &error, cx),
                }
                cx.notify();
            })
            .ok();
        }
    })
}

/// What a result shows.
struct Row {
    picture: AnyElement,
    title: SharedString,
    detail: SharedString,
    /// On the right: a date or a size.
    side: Option<SharedString>,
}

/// The size of the pictures of the results.
const PICTURE: f32 = 34.;

fn tile(icon: IconName, color: gpui_kit::Hsla, cx: &App) -> AnyElement {
    div()
        .size(sized(PICTURE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(cx.theme().radius_lg)
        .bg(color.opacity(0.16))
        .child(Icon::new(icon).small().text_color(color))
        .into_any_element()
}

/// Puts what is there of `parts` in one line.
fn joined(parts: &[&str]) -> SharedString {
    parts.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" · ").into()
}

fn mail_row(found: &FoundMail, cx: &App) -> Row {
    let email = &found.entry.email;
    let subject = email.subject.as_deref().map(one_line).filter(|subject| !subject.is_empty());
    let from = email.from.iter().flatten().next();
    let sender = from.map(|from| match from.name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => name.to_owned(),
        None => from.email.clone(),
    });
    let sender = sender.unwrap_or_else(|| format_addresses(email.to.as_deref().unwrap_or_default()));
    Row {
        picture: tile(IconName::Mail, cx.theme().primary, cx),
        title: subject.map_or_else(|| t(cx, "list-no-subject"), Into::into),
        detail: joined(&[&sender, &one_line(&email.preview)]),
        side: Some(short_date(&email.received_at, cx.global::<I18n>(), clock::now(cx), &TimeZone::system()).into()),
    }
}

fn contact_row(found: &FoundContact, cx: &App) -> Row {
    let contact = &found.contact;
    let name = contact.display_name();
    let email = contact.emails().into_iter().next().map(|email| email.address).unwrap_or_default();
    let organization = contact.organization().unwrap_or_default();
    let parts: Vec<&str> = [email.as_str(), organization.as_str()].into_iter().filter(|part| *part != name).collect();
    Row {
        picture: avatar(&name, if email.is_empty() { &name } else { &email }, sized(PICTURE), cx).into_any_element(),
        detail: joined(&parts),
        title: name.into(),
        side: None,
    }
}

fn event_row(found: &FoundEvent, cx: &App) -> Row {
    let occurrence = &found.occurrence;
    let calendar = found.calendar.as_ref();
    let color = calendar.and_then(|c| c.color.as_deref()).and_then(parse_color).unwrap_or(cx.theme().primary);
    let start = occurrence.start.to_zoned_datetime(TimeZone::system());
    let date = format_date(start.date(), cx.global::<I18n>().language());
    let time = match occurrence.all_day {
        true => t(cx, "calendar-all-day"),
        false => start.strftime("%H:%M").to_string().into(),
    };
    let when = format!("{date}, {time}");
    Row {
        picture: tile(IconName::Calendar, color, cx),
        title: match occurrence.title.as_str() {
            "" => t(cx, "calendar-no-title"),
            title => one_line(title).into(),
        },
        detail: joined(&[&occurrence.location, calendar.map_or("", |c| c.name.as_str())]),
        side: Some(when.into()),
    }
}

fn file_row(found: &FoundFile, cx: &App) -> Row {
    let file = &found.file;
    let icon = if file.is_folder() { IconName::Folder } else { file_icon(file.media_type()) };
    let top = t(cx, "files-title");
    let folders: Vec<&str> = std::iter::once(top.as_ref()).chain(found.folders.iter().map(String::as_str)).collect();
    Row {
        picture: tile(icon, cx.theme().muted_foreground, cx),
        title: file.name.clone().into(),
        detail: folders.join(" / ").into(),
        side: (!file.is_folder()).then(|| file_size(file.size, cx.global::<I18n>().language()).into()),
    }
}

impl Render for GlobalSearchView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scope = self.render_scope(cx);
        let kinds = self.render_kinds(cx);
        let results = self.render_results(cx);
        let footer = self.render_footer(cx);
        let theme = cx.theme();
        let input = Input::new(&self.input)
            .id("everywhere-input")
            .aria_label(t(cx, "everywhere-title"))
            .prefix(Icon::new(IconName::Search).small().text_color(theme.muted_foreground))
            .access_field(t(cx, "everywhere-title"));
        div()
            .id("everywhere")
            .role(Role::Dialog)
            .test_support()
            .aria_label(t(cx, "everywhere-title"))
            .track_focus(&self.focus_handle)
            .w(sized(720.))
            .max_w_full()
            .h(sized(640.))
            .max_h_full()
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(GlobalSearchEvent::Closed);
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .pt_4()
                    .pb_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            // The input has no lines to move between.
                            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                                cx.stop_propagation();
                                this.step(1, cx);
                            }))
                            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                                cx.stop_propagation();
                                this.step(-1, cx);
                            }))
                            .child(input),
                    )
                    .children(scope)
                    .child(
                        Button::new("everywhere-close")
                            .ghost()
                            .icon(Icon::new(IconName::Close))
                            .accessibility_label(t(cx, "everywhere-close"))
                            .tooltip(t(cx, "everywhere-close"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(GlobalSearchEvent::Closed)))
                            .access_key(t(cx, "everywhere-close")),
                    ),
            )
            .child(div().flex_none().px_4().pb_2().border_b_1().border_color(theme.border).child(kinds))
            .child(results)
            .child(footer)
    }
}
