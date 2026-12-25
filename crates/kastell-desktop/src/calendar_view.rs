//! The calendars of all accounts: a day, a week, a month or a year of
//! events, a sidebar to manage the calendars, and a form to create, edit or
//! delete an event.
//!
//! The events come from the local cache at once and are refreshed from the
//! server. Recurring events are expanded by the core for the span on screen.
//! Saving and deleting go to the server first; the cache follows.

use std::collections::HashMap;
use std::ops::Deref;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, Focusable, FontWeight, Hsla, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Render, Role, ScrollHandle, SharedString, Styled, Subscription, TestSupportExt,
    Window, div, point, prelude::*, px, relative,
};
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use kastell_core::account::{Account, AccountId};
use kastell_core::model::{
    Calendar, CalendarChange, Event, EventDraft, Occurrence, Repeat, ShareRights, default_calendar,
};

use crate::a11y::Pressable;
pub use crate::calendar_period::{CalendarMode, week_start};
use crate::calendar_period::{lay_out_side_by_side, month_weeks, week_number};
use crate::calendar_settings::{calendar_settings, update_calendar_settings};
use crate::i18n::{self, I18n, t, t_args};
use crate::state::AppState;
use crate::text_size::{SmallestButton as _, SmallestText as _, sized, sized_px};
use crate::toast;

mod editor;
mod grid;
mod manage;
mod printing;

/// The weekday keys, Monday first.
const WEEKDAYS: [&str; 7] =
    ["calendar-mon", "calendar-tue", "calendar-wed", "calendar-thu", "calendar-fri", "calendar-sat", "calendar-sun"];

/// The full weekday names, Monday first.
const WEEKDAY_NAMES: [&str; 7] = [
    "calendar-monday",
    "calendar-tuesday",
    "calendar-wednesday",
    "calendar-thursday",
    "calendar-friday",
    "calendar-saturday",
    "calendar-sunday",
];

/// The repeat choices in the order a click cycles them.
const REPEATS: [Repeat; 5] = [Repeat::Never, Repeat::Daily, Repeat::Weekly, Repeat::Monthly, Repeat::Yearly];

/// The height of one hour in the day and week views.
const HOUR_HEIGHT: f32 = 44.;
/// The width of the column with the hours, wide enough for "Ganztägig".
const HOURS_WIDTH: f32 = 68.;
/// The hour the day and week views scroll to first.
const FIRST_HOUR: f32 = 7.;
/// The events a day of the month view lists before "+N more".
const MONTH_DAY_EVENTS: usize = 3;

pub fn repeat_key(repeat: Repeat) -> &'static str {
    match repeat {
        Repeat::Never => "calendar-repeat-never",
        Repeat::Daily => "calendar-repeat-daily",
        Repeat::Weekly => "calendar-repeat-weekly",
        Repeat::Monthly => "calendar-repeat-monthly",
        Repeat::Yearly => "calendar-repeat-yearly",
        Repeat::Custom => "calendar-repeat-custom",
    }
}

/// How the view tells calendars and events apart: their id, after the
/// owner's for those someone shares with the user (ids repeat across owners).
pub fn owned_key(owner: &str, id: &str) -> String {
    if owner.is_empty() { id.to_owned() } else { format!("{owner}/{id}") }
}

/// The owner (empty for the user's own) and the id in a key.
pub fn split_key(key: &str) -> (&str, &str) {
    key.split_once('/').unwrap_or(("", key))
}

/// The element id of an event on a day, unique across accounts.
pub fn event_element_id(account: AccountId, event: &str, date: Date) -> SharedString {
    SharedString::from(format!("calendar-event-{account}-{event}-{date}"))
}

/// The translation key of a month's name, 1 for January.
pub fn month_key(month: i8) -> String {
    format!("calendar-month-{month}")
}

/// A date as the language writes it: "24.12.2026" or "2026-12-24".
pub fn format_date(date: Date, language: &str) -> String {
    if language == "de" { date.strftime("%d.%m.%Y").to_string() } else { date.strftime("%Y-%m-%d").to_string() }
}

/// Reads "24.12.2026", "24.12.26", "24.12." (this year) or "2026-12-24".
pub fn parse_date(text: &str, this_year: i16) -> Option<Date> {
    let text = text.trim();
    if let Ok(date) = text.parse::<Date>() {
        return Some(date);
    }
    let mut parts = text.split('.').map(str::trim);
    let day: i8 = parts.next()?.parse().ok()?;
    let month: i8 = parts.next()?.parse().ok()?;
    let year = match parts.next() {
        None | Some("") => this_year,
        Some(year) if year.len() == 2 => 2000 + year.parse::<i16>().ok()?,
        Some(year) => year.parse().ok()?,
    };
    if parts.next().is_some() {
        return None;
    }
    Date::new(year, month, day).ok()
}

/// Reads "9", "9:30", "09:30" or "9.30".
pub fn parse_time(text: &str) -> Option<Time> {
    let text = text.trim();
    let (hour, minute) = match text.split_once([':', '.']) {
        Some((hour, minute)) => (hour.trim().parse().ok()?, minute.trim().parse().ok()?),
        None => (text.parse().ok()?, 0),
    };
    Time::new(hour, minute, 0, 0).ok()
}

/// The form for a new or an existing event.
pub struct Editor {
    /// `None` for a new event.
    pub event: Option<Event>,
    /// The account the event goes to: its own, or the one of the calendar
    /// chosen for it.
    pub account: AccountId,
    /// Who shares the chosen calendar; empty for the user's own.
    pub owner: String,
    /// The account the event is in now (its owner is [`Event::owner`]).
    /// When the chosen calendar has another account or owner, saving
    /// moves the event there.
    pub from: AccountId,
    pub title: Entity<InputState>,
    pub start_date: Entity<InputState>,
    pub start_time: Entity<InputState>,
    pub end_date: Entity<InputState>,
    pub end_time: Entity<InputState>,
    pub location: Entity<InputState>,
    pub description: Entity<crate::rich_text::RichTextEditor>,
    /// The description as it came, kept as it is unless it is edited:
    /// the editor cannot show everything HTML can.
    pub original_description: (String, Option<String>),
    pub all_day: bool,
    pub repeat: Repeat,
    pub calendar_id: String,
    pub time_zone: Option<String>,
    /// What the form showed when it opened.
    opened: Typed,
}

/// Everything the user can change in the form.
#[derive(Debug, Clone, PartialEq, Default)]
struct Typed {
    fields: Vec<String>,
    all_day: bool,
    repeat: Repeat,
    calendar: (Option<AccountId>, String, String),
}

/// Why the form cannot be saved yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormError {
    Title,
    Date,
    Order,
}

impl FormError {
    fn key(self) -> &'static str {
        match self {
            Self::Title => "calendar-error-title",
            Self::Date => "calendar-error-date",
            Self::Order => "calendar-error-order",
        }
    }
}

impl Editor {
    pub fn draft(&self, this_year: i16, cx: &App) -> Result<EventDraft, FormError> {
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let title = value(&self.title);
        if title.trim().is_empty() {
            return Err(FormError::Title);
        }
        let start_date = parse_date(&value(&self.start_date), this_year).ok_or(FormError::Date)?;
        let end_date = parse_date(&value(&self.end_date), this_year).ok_or(FormError::Date)?;
        let (start, end) = if self.all_day {
            (start_date.to_datetime(Time::midnight()), end_date.to_datetime(Time::midnight()))
        } else {
            let start_time = parse_time(&value(&self.start_time)).ok_or(FormError::Date)?;
            let end_time = parse_time(&value(&self.end_time)).ok_or(FormError::Date)?;
            (start_date.to_datetime(start_time), end_date.to_datetime(end_time))
        };
        if end < start || (!self.all_day && end == start) {
            return Err(FormError::Order);
        }
        let editor = self.description.read(cx);
        let description = if editor.is_dirty() {
            (editor.text().trim().to_owned(), (!editor.is_plain()).then(|| editor.html()))
        } else {
            self.original_description.clone()
        };
        Ok(EventDraft {
            title,
            calendar_id: self.calendar_id.clone(),
            all_day: self.all_day,
            start,
            end,
            time_zone: self.time_zone.clone(),
            location: value(&self.location),
            description: description.0,
            description_html: description.1,
            repeat: self.repeat,
        })
    }
}

/// The calendars and events of one account.
pub struct Source {
    pub account: Account,
    pub calendars: Vec<Calendar>,
    pub events: Vec<Event>,
}

impl Source {
    /// The calendar with a key from [`owned_key`].
    pub fn calendar(&self, key: &str) -> Option<&Calendar> {
        let (owner, id) = split_key(key);
        self.calendars.iter().find(|c| c.owner == owner && c.id == id)
    }

    /// Calendars in the order the user gave them: the user's own first,
    /// then those of each person sharing some.
    pub fn ordered(&self) -> Vec<&Calendar> {
        let mut list: Vec<&Calendar> = self.calendars.iter().collect();
        list.sort_by(|a, b| {
            (!a.owner.is_empty(), &a.owner, a.sort_order, &a.name).cmp(&(
                !b.owner.is_empty(),
                &b.owner,
                b.sort_order,
                &b.name,
            ))
        });
        list
    }

    /// The people who share calendars with the user: owner id and name.
    pub fn owners(&self) -> Vec<(String, String)> {
        let mut owners: Vec<(String, String)> = Vec::new();
        for calendar in self.ordered() {
            if !calendar.owner.is_empty() && !owners.iter().any(|(id, _)| *id == calendar.owner) {
                owners.push((calendar.owner.clone(), calendar.owner_name.clone()));
            }
        }
        owners
    }
}

/// The key of a calendar.
pub fn calendar_key(calendar: &Calendar) -> String {
    owned_key(&calendar.owner, &calendar.id)
}

/// An occurrence on screen, with its account and the colour of its calendar.
#[derive(Debug, Clone)]
pub struct Shown {
    pub account: AccountId,
    /// The key of the event, see [`owned_key`].
    pub key: String,
    pub occurrence: Occurrence,
    pub color: Option<Hsla>,
}

impl Deref for Shown {
    type Target = Occurrence;

    fn deref(&self) -> &Occurrence {
        &self.occurrence
    }
}

/// The colours offered for calendars, with the keys of their names. They
/// stay readable on light and dark backgrounds.
pub const CALENDAR_COLORS: [(&str, &str); 8] = [
    ("#2f6fde", "calendar-color-blue"),
    ("#0f9d8f", "calendar-color-teal"),
    ("#3a9a3a", "calendar-color-green"),
    ("#c99a06", "calendar-color-gold"),
    ("#e07a1f", "calendar-color-orange"),
    ("#d64545", "calendar-color-red"),
    ("#c2457a", "calendar-color-pink"),
    ("#6b7a90", "calendar-color-slate"),
];

/// Reads a CSS colour as `#rgb` or `#rrggbb`.
pub fn parse_color(text: &str) -> Option<Hsla> {
    let hex = text.trim().strip_prefix('#')?;
    let value = match hex.len() {
        3 => {
            let digits: Vec<u32> = hex.chars().map(|c| c.to_digit(16)).collect::<Option<_>>()?;
            digits.iter().fold(0, |acc, d| (acc << 8) | (d * 17))
        }
        6 => u32::from_str_radix(hex, 16).ok()?,
        _ => return None,
    };
    Some(gpui_kit::rgb(value).into())
}

/// The calendar whose management panel is open.
struct Managing {
    account: AccountId,
    /// The calendar's key, see [`owned_key`].
    calendar: String,
    name: Entity<InputState>,
    confirm_delete: bool,
    /// The address to share the calendar with.
    share: Entity<InputState>,
    /// Names of the people it is shared with, by principal id.
    names: HashMap<String, String>,
}

pub struct CalendarView {
    sources: Vec<Source>,
    /// New events go to this account's default calendar.
    current: AccountId,
    zone: TimeZone,
    mode: CalendarMode,
    /// The day in focus; the span on screen is the one of `mode` around it.
    focus: Date,
    hours: ScrollHandle,
    /// Scroll the hours to the morning at the next frame.
    scroll_to_morning: bool,
    jump: Option<(Entity<InputState>, Subscription)>,
    editor: Option<Editor>,
    managing: Option<Managing>,
    creating: Option<(AccountId, Entity<InputState>, Subscription)>,
    loading: bool,
    /// Syncs still running.
    syncing: usize,
    busy: bool,
    confirm_delete: bool,
    error: Option<SharedString>,
}

impl CalendarView {
    /// The calendar of `accounts`; new events go to `current`.
    pub fn new(accounts: Vec<Account>, current: AccountId, cx: &mut Context<Self>) -> Self {
        let core = cx.global::<AppState>().core.clone();
        let sources: Vec<Source> = accounts
            .into_iter()
            .map(|account| Source {
                events: toast::stored(core.cached_events(account.id), cx).unwrap_or_default(),
                calendars: toast::stored(core.cached_calendars(account.id), cx).unwrap_or_default(),
                account,
            })
            .collect();
        let zone = TimeZone::system();
        let focus = ZonedDateTime::now().with_time_zone(zone.clone()).date();
        let mut this = Self {
            loading: sources.iter().all(|s| s.calendars.is_empty()),
            sources,
            current,
            zone,
            mode: calendar_settings(cx).mode,
            focus,
            hours: ScrollHandle::new(),
            scroll_to_morning: true,
            jump: None,
            editor: None,
            managing: None,
            creating: None,
            syncing: 0,
            busy: false,
            confirm_delete: false,
            error: None,
        };
        this.refresh(cx);
        this
    }

    /// The accounts shown, in order.
    pub fn accounts(&self) -> Vec<AccountId> {
        self.sources.iter().map(|s| s.account.id).collect()
    }

    pub fn has_account(&self, id: AccountId) -> bool {
        self.sources.iter().any(|s| s.account.id == id)
    }

    /// Lists the accounts in this order.
    pub fn order_accounts(&mut self, ids: &[AccountId], cx: &mut Context<Self>) {
        self.sources.sort_by_key(|s| ids.iter().position(|id| *id == s.account.id));
        cx.notify();
    }

    /// The account new events go to.
    pub fn set_current(&mut self, id: AccountId) {
        if self.has_account(id) {
            self.current = id;
        }
    }

    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    fn source(&self, id: AccountId) -> Option<&Source> {
        self.sources.iter().find(|s| s.account.id == id)
    }

    fn source_mut(&mut self, id: AccountId) -> Option<&mut Source> {
        self.sources.iter_mut().find(|s| s.account.id == id)
    }

    /// Takes over an account's new name and settings.
    pub fn set_account(&mut self, account: &Account, cx: &mut Context<Self>) {
        if let Some(source) = self.source_mut(account.id) {
            source.account = account.clone();
            cx.notify();
        }
    }

    /// The cached events of every account.
    pub fn events(&self) -> Vec<&Event> {
        self.sources.iter().flat_map(|s| &s.events).collect()
    }

    pub fn editor(&self) -> Option<&Editor> {
        self.editor.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Day, week, month or year.
    pub fn mode(&self) -> CalendarMode {
        self.mode
    }

    /// The day in focus.
    pub fn focus(&self) -> Date {
        self.focus
    }

    /// The first day on screen.
    pub fn start(&self) -> Date {
        self.mode.start(self.focus)
    }

    /// The Monday of the week that holds the day in focus.
    pub fn week(&self) -> Date {
        week_start(self.focus)
    }

    fn today(&self) -> Date {
        ZonedDateTime::now().with_time_zone(self.zone.clone()).date()
    }

    fn day_start(&self, date: Date) -> Timestamp {
        date.to_zoned_datetime(self.zone.clone()).map_or_else(|_| Timestamp::UNIX_EPOCH, |z| z.timestamp())
    }

    /// Every occurrence between two days (the second one not included),
    /// all-day events first, then by start.
    /// Calendars that are hidden or switched off keep their events to
    /// themselves.
    pub fn occurrences_between(&self, first: Date, end: Date) -> Vec<Shown> {
        let (from, to) = (self.day_start(first), self.day_start(end));
        let mut list = Vec::new();
        for source in &self.sources {
            for event in &source.events {
                let calendar = source.calendar(&owned_key(&event.owner, &event.calendar_id()));
                if calendar.is_some_and(|c| !c.shows_events()) {
                    continue;
                }
                let color = calendar.and_then(|c| c.color.as_deref()).and_then(parse_color);
                let key = owned_key(&event.owner, &event.id);
                list.extend(event.occurrences(from, to, &self.zone).into_iter().map(|occurrence| Shown {
                    account: source.account.id,
                    key: key.clone(),
                    occurrence,
                    color,
                }));
            }
        }
        list.sort_by(|a, b| (!a.all_day, a.start, &a.title).cmp(&(!b.all_day, b.start, &b.title)));
        list
    }

    /// Every occurrence of the span on screen.
    pub fn visible_occurrences(&self) -> Vec<Shown> {
        self.occurrences_between(self.mode.start(self.focus), self.mode.end(self.focus))
    }

    /// The occurrences that touch a day, in the order of `list`.
    fn on_day<'a>(&self, list: &'a [Shown], date: Date) -> Vec<&'a Shown> {
        let (from, to) = (self.day_start(date), self.day_start(date.tomorrow().unwrap_or(date)));
        list.iter().filter(|o| o.start < to && (o.end > from || o.start >= from)).collect()
    }

    /// The calendars an event can go to: for a new event every writable,
    /// switched-on calendar of every account; for an existing one those of
    /// its own account and owner (events cannot move between accounts, nor
    /// between people's calendars).
    pub fn writable_calendars(&self, only: Option<(AccountId, &str)>) -> Vec<(AccountId, &Calendar)> {
        self.sources
            .iter()
            .filter(|s| only.is_none_or(|(id, _)| id == s.account.id))
            .flat_map(|s| s.ordered().into_iter().map(move |c| (s.account.id, c)))
            .filter(|(_, c)| only.is_none_or(|(_, owner)| owner == c.owner))
            .filter(|(_, c)| c.may_write() && c.is_subscribed)
            .collect()
    }

    /// Shows the cache again, for example after a sync elsewhere.
    pub fn reload_cached(&mut self, cx: &mut Context<Self>) {
        for id in self.accounts() {
            self.reload_account(id, cx);
        }
    }

    /// Shows the cache of one account again.
    pub fn reload_account(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        let loaded = core.cached_events(id).and_then(|events| Ok((events, core.cached_calendars(id)?)));
        match loaded {
            Ok((events, calendars)) => {
                if let Some(source) = self.source_mut(id) {
                    source.events = events;
                    source.calendars = calendars;
                }
            }
            Err(error) => self.error = Some(toast::load_failed(&error, cx)),
        }
        cx.notify();
    }

    /// Fetches what changed on the server, for every account.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.sources.is_empty() {
            self.loading = false;
        }
        for id in self.accounts() {
            self.refresh_account(id, cx);
        }
    }

    /// Fetches what changed on the server for one account.
    pub fn refresh_account(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let Some(account) = self.source(id).map(|s| s.account.clone()) else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        self.syncing += 1;
        let task = state.run(async move { core.sync_calendars(&account).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.syncing = this.syncing.saturating_sub(1);
                if this.syncing == 0 {
                    this.loading = false;
                }
                match result {
                    Ok(_) => this.reload_account(id, cx),
                    Err(error) => {
                        this.error = Some(toast::load_failed(&error, cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs a calendar change on the server, then shows the account's cache
    /// again. On failure the error shows and the cache undoes any change
    /// made on screen ahead of time.
    fn calendar_task(
        &mut self,
        account: AccountId,
        task: impl Future<Output = kastell_core::Result<()>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(error) = result {
                    toast::failed("calendar-error-manage", &error, cx);
                }
                this.reload_account(account, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Pages by `steps` spans of the current view, or back to today with 0.
    pub fn go(&mut self, steps: i32, cx: &mut Context<Self>) {
        self.focus = if steps == 0 { self.today() } else { self.mode.step(self.focus, steps) };
        cx.notify();
    }

    /// Switches to day, week, month or year and remembers the choice.
    pub fn set_mode(&mut self, mode: CalendarMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            self.scroll_to_morning = true;
            update_calendar_settings(cx, |settings| settings.mode = mode);
        }
        cx.notify();
    }

    /// Picks a day of the month view for the agenda beside it.
    pub fn select_day(&mut self, date: Date, cx: &mut Context<Self>) {
        self.focus = date;
        cx.notify();
    }

    /// Shows every switched-on calendar of every account.
    pub fn show_all(&mut self, cx: &mut Context<Self>) {
        let hidden: Vec<(AccountId, Vec<(String, CalendarChange)>)> = self
            .sources
            .iter()
            .map(|source| {
                let changes = source
                    .calendars
                    .iter()
                    .filter(|c| c.is_subscribed && !c.is_visible)
                    .map(|c| (calendar_key(c), CalendarChange { is_visible: Some(true), ..Default::default() }))
                    .collect::<Vec<_>>();
                (source.account.id, changes)
            })
            .filter(|(_, changes)| !changes.is_empty())
            .collect();
        for (account, changes) in hidden {
            self.change_calendars(account, changes, cx);
        }
    }

    /// Whether the agenda of the day in focus shows beside the calendar.
    pub fn shows_agenda(&self) -> bool {
        matches!(self.mode, CalendarMode::Month | CalendarMode::Year)
    }

    /// How many occurrences each calendar has in the span on screen, by
    /// account and calendar key.
    fn counts(&self) -> HashMap<(AccountId, String), usize> {
        let mut counts = HashMap::new();
        for shown in self.visible_occurrences() {
            let owner = split_key(&shown.key).0;
            *counts.entry((shown.account, owned_key(owner, &shown.calendar_id))).or_insert(0) += 1;
        }
        counts
    }

    /// Shows one day, or one month, from the month and year views.
    pub fn open(&mut self, mode: CalendarMode, date: Date, cx: &mut Context<Self>) {
        self.focus = date;
        self.set_mode(mode, cx);
    }

    /// Jumps to the day typed into the date field.
    pub fn jump_to(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let Some(date) = parse_date(text, self.today().year()) else {
            self.error = Some(t(cx, "calendar-error-jump"));
            cx.notify();
            return false;
        };
        self.error = None;
        self.focus = date;
        cx.notify();
        true
    }

    fn render_error(&self, cx: &App) -> Option<AnyElement> {
        self.error.clone().map(|text| {
            div()
                .id("calendar-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .px_4()
                .pt_2()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(text)
                .into_any_element()
        })
    }

    /// The span on screen in words: "Donnerstag, 24.12.2026",
    /// "21.12.2026 – 27.12.2026", "Dezember 2026" or "2026".
    pub fn range_label(&self, cx: &App) -> String {
        let language = cx.global::<I18n>().language();
        let start = self.mode.start(self.focus);
        match self.mode {
            CalendarMode::Day => {
                let weekday = WEEKDAY_NAMES[start.weekday().to_monday_zero_offset() as usize];
                format!("{}, {}", t(cx, weekday), format_date(start, language))
            }
            CalendarMode::Week => {
                let last = start.checked_add(6.days()).unwrap_or(start);
                format!("{} – {}", format_date(start, language), format_date(last, language))
            }
            CalendarMode::Month => format!("{} {}", t(cx, &month_key(start.month())), start.year()),
            CalendarMode::Year => start.year().to_string(),
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let range = self.range_label(cx);
        let (prev_key, next_key) = self.mode.step_keys();
        let week = (self.mode == CalendarMode::Week).then(|| {
            let label = t_args(cx, "calendar-week-number", &[("number", &week_number(self.focus).to_string())]);
            div()
                .id("calendar-week-number")
                .role(Role::Note)
                .test_support()
                .aria_label(label.clone())
                .px_2()
                .rounded_md()
                .bg(theme.secondary)
                .text_smallest(cx)
                .text_color(theme.muted_foreground)
                .child(label)
        });
        let modes = CalendarMode::ALL.into_iter().map(|mode| {
            Button::new(SharedString::from(format!("calendar-mode-{}", mode.as_str())))
                .small()
                .ghost()
                .selected(self.mode == mode)
                .label(t(cx, mode.label_key()))
                .on_click(cx.listener(move |this, _, _, cx| this.set_mode(mode, cx)))
        });
        let jump = self.jump.as_ref().map(|(input, _)| {
            div().w(sized(124.)).child(Input::new(input).id("calendar-jump").small().aria_label(t(cx, "calendar-jump")))
        });
        let nav = div()
            .flex()
            .items_center()
            .p_0p5()
            .gap_0p5()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary.opacity(0.5))
            .child(
                Button::new("calendar-prev")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ChevronLeft))
                    .tooltip(t(cx, prev_key))
                    .on_click(cx.listener(|this, _, _, cx| this.go(-1, cx))),
            )
            .child(
                Button::new("calendar-today")
                    .ghost()
                    .small()
                    .label(t(cx, "calendar-today"))
                    .on_click(cx.listener(|this, _, _, cx| this.go(0, cx))),
            )
            .child(
                Button::new("calendar-next")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ChevronRight))
                    .tooltip(t(cx, next_key))
                    .on_click(cx.listener(|this, _, _, cx| this.go(1, cx))),
            );
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .px_5()
            .py_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(
                        div()
                            .id("calendar-range")
                            .role(Role::Heading)
                            .test_support()
                            .aria_label(SharedString::from(range.clone()))
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .child(range),
                    )
                    .child(nav)
                    .children(week),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .p_0p5()
                            .gap_0p5()
                            .rounded_lg()
                            .border_1()
                            .border_color(theme.border)
                            .children(modes),
                    )
                    .children(jump)
                    .child(
                        Button::new("calendar-print")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Printer))
                            .accessibility_label(t(cx, "print"))
                            .tooltip(t(cx, "print"))
                            .on_click(cx.listener(|this, _, _, cx| this.print(cx))),
                    )
                    .child(
                        Button::new("calendar-new")
                            .primary()
                            .icon(Icon::new(IconName::Plus))
                            .label(t(cx, "calendar-new"))
                            .on_click(cx.listener(|this, _, window, cx| this.new_event(window, cx))),
                    ),
            )
    }

    /// The list of calendars, grouped by account, with a checkbox each to
    /// show or hide it and its settings behind a button.
    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut list = div()
            .id("calendar-sidebar")
            .role(Role::Navigation)
            .test_support()
            .aria_label(t(cx, "calendar-list"))
            .flex_none()
            .w(sized(260.))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .p_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Button::new("calendar-new-side")
                    .primary()
                    .w_full()
                    .icon(Icon::new(IconName::CalendarPlus))
                    .label(t(cx, "calendar-new"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_event(window, cx))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_1()
                    .child(
                        div()
                            .text_smallest(cx)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "calendar-mine").to_uppercase()),
                    )
                    .child(
                        div()
                            .id("calendar-show-all")
                            .pressable(cx)
                            .role(Role::Button)
                            .test_support()
                            .aria_label(t(cx, "calendar-show-all-hint"))
                            .text_smallest(cx)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                            .cursor_pointer()
                            .hover(|el| el.underline())
                            .child(t(cx, "calendar-show-all"))
                            .on_click(cx.listener(|this, _, _, cx| this.show_all(cx))),
                    ),
            );
        let counts = self.counts();
        for source in &self.sources {
            let account = source.account.id;
            let email = source.account.email.to_string();
            let name = source.account.display_name.clone();
            let toggle_label = t_args(cx, "calendar-toggle-account", &[("account", &email)]);
            let dot = source
                .ordered()
                .first()
                .and_then(|c| c.color.as_deref())
                .and_then(parse_color)
                .unwrap_or(theme.primary);
            let mut group = div().flex().flex_col().gap_1().child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(SharedString::from(format!("calendar-account-{account}")))
                            .pressable(cx)
                            .role(Role::Button)
                            .test_support()
                            .aria_label(toggle_label.clone())
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_1()
                            .py_0p5()
                            .rounded_md()
                            .cursor_pointer()
                            .text_smallest(cx)
                            .hover(|el| el.bg(theme.list_hover))
                            .child(div().flex_none().size(sized(8.)).rounded_full().bg(dot))
                            .when(name != email, |el| {
                                el.child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(name))
                            })
                            .child(div().min_w_0().truncate().text_color(theme.muted_foreground).child(email)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("calendar-add-{account}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Plus))
                            .tooltip(t(cx, "calendar-create"))
                            .on_click(cx.listener(move |this, _, window, cx| this.start_create(account, window, cx))),
                    ),
            );
            if let Some((creating, input, _)) = &self.creating
                && *creating == account
            {
                group = group.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            Input::new(input).id("calendar-create-name").small().aria_label(t(cx, "calendar-create")),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .child(
                                    Button::new("calendar-create-save")
                                        .primary()
                                        .smallest_button(cx)
                                        .label(t(cx, "calendar-create-save"))
                                        .disabled(self.busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                                )
                                .child(
                                    Button::new("calendar-create-cancel")
                                        .ghost()
                                        .smallest_button(cx)
                                        .label(t(cx, "add-account-cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| this.cancel_create(cx))),
                                ),
                        ),
                );
            }
            let mut last_owner = String::new();
            for calendar in source.ordered() {
                if calendar.owner != last_owner {
                    last_owner = calendar.owner.clone();
                    let who = if calendar.owner_name.is_empty() { &calendar.owner } else { &calendar.owner_name };
                    let label = t_args(cx, "calendar-shared-by", &[("name", who)]);
                    group = group.child(
                        div()
                            .id(SharedString::from(format!("calendar-shared-{account}-{}", calendar.owner)))
                            .role(Role::Heading)
                            .test_support()
                            .aria_label(label.clone())
                            .pt_1()
                            .px_1()
                            .text_smallest(cx)
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(label),
                    );
                }
                let id = calendar_key(calendar);
                let key = format!("{account}-{id}");
                let color = calendar.color.as_deref().and_then(parse_color).unwrap_or(theme.primary);
                let managed = self.managing.as_ref().filter(|m| m.account == account && m.calendar == id);
                let name = if calendar.is_default && calendar.owner.is_empty() {
                    format!("{} ({})", calendar.name, t(cx, "calendar-default"))
                } else {
                    calendar.name.clone()
                };
                let count = counts.get(&(account, id.clone())).copied().unwrap_or(0);
                let checked = calendar.is_visible && calendar.is_subscribed;
                let subscribed = calendar.is_subscribed;
                let row = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(!calendar.is_subscribed, |el| el.opacity(0.5))
                    .child(
                        div()
                            .id(SharedString::from(format!("calendar-visible-{key}")))
                            .when(subscribed, |el| el.pressable(cx).cursor_pointer())
                            .role(Role::CheckBox)
                            .test_support()
                            .aria_label(SharedString::from(name.clone()))
                            .aria_toggled(if checked { gpui_kit::Toggled::True } else { gpui_kit::Toggled::False })
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_1()
                            .py_1()
                            .rounded_md()
                            .hover(|el| el.bg(theme.list_hover))
                            .child(
                                div()
                                    .flex_none()
                                    .size(sized(18.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(sized(5.))
                                    .border_2()
                                    .border_color(color)
                                    .when(checked, |el| el.bg(color))
                                    .children(
                                        checked
                                            .then(|| Icon::new(IconName::Check).xsmall().text_color(gpui_kit::white())),
                                    ),
                            )
                            .child(div().flex_1().min_w_0().truncate().text_sm().child(name))
                            .when(count > 0, |el| {
                                el.child(
                                    div()
                                        .flex_none()
                                        .text_smallest(cx)
                                        .text_color(theme.muted_foreground)
                                        .child(count.to_string()),
                                )
                            })
                            .when(subscribed, |el| {
                                el.on_click(cx.listener({
                                    let id = id.clone();
                                    move |this, _, _, cx| this.toggle_visible(account, &id, cx)
                                }))
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("calendar-manage-{key}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Settings))
                            .selected(managed.is_some())
                            .tooltip(t_args(cx, "calendar-manage", &[("name", &calendar.name)]))
                            .on_click(cx.listener({
                                let id = id.clone();
                                move |this, _, window, cx| this.manage(account, &id, window, cx)
                            })),
                    );
                group = group.child(row);
                if let Some(managing) = managed {
                    group = group.child(self.render_manage(account, calendar, managing, cx));
                }
            }
            list = list.child(group);
        }
        list.into_any_element()
    }
}

impl Render for CalendarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.jump.is_none() {
            let input =
                cx.new(|cx| i18n::placeholder(InputState::new(window, cx), "calendar-jump-placeholder", window, cx));
            let subscription = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let text = input.read(cx).value().to_string();
                    this.jump_to(&text, cx);
                }
            });
            self.jump = Some((input, subscription));
        }
        if self.scroll_to_morning && matches!(self.mode, CalendarMode::Day | CalendarMode::Week) {
            self.scroll_to_morning = false;
            self.hours.set_offset(point(px(0.), sized_px(-FIRST_HOUR * HOUR_HEIGHT, cx)));
        }
        let editor = self.editor.as_ref().map(|editor| self.render_editor(editor, cx));
        div()
            .id("calendar")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().child(self.render_calendar(cx)))
            .children(editor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates_in_both_languages() {
        let christmas = Date::new(2026, 12, 24).unwrap();
        assert_eq!(parse_date("24.12.2026", 2030), Some(christmas));
        assert_eq!(parse_date(" 24.12.26 ", 2030), Some(christmas));
        assert_eq!(parse_date("24.12.", 2026), Some(christmas));
        assert_eq!(parse_date("2026-12-24", 2030), Some(christmas));
        assert_eq!(parse_date("31.02.2026", 2026), None);
        assert_eq!(parse_date("morgen", 2026), None);
        assert_eq!(parse_date("1.2.3.4", 2026), None);
        assert_eq!(format_date(christmas, "de"), "24.12.2026");
        assert_eq!(format_date(christmas, "en"), "2026-12-24");
    }

    #[test]
    fn reads_calendar_colours() {
        let red: Hsla = gpui_kit::rgb(0xd64545).into();
        assert_eq!(parse_color("#d64545"), Some(red));
        assert_eq!(parse_color(" #D64545 "), Some(red));
        assert_eq!(parse_color("#fff"), parse_color("#ffffff"));
        assert_eq!(parse_color("red"), None);
        assert_eq!(parse_color("#12345"), None);
        for (color, _) in CALENDAR_COLORS {
            assert!(parse_color(color).is_some());
        }
    }

    #[test]
    fn reads_times() {
        assert_eq!(parse_time("9"), Some(Time::new(9, 0, 0, 0).unwrap()));
        assert_eq!(parse_time("09:30"), Some(Time::new(9, 30, 0, 0).unwrap()));
        assert_eq!(parse_time("14.45"), Some(Time::new(14, 45, 0, 0).unwrap()));
        assert_eq!(parse_time("25:00"), None);
        assert_eq!(parse_time("abends"), None);
    }
}
