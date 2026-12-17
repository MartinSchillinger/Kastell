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
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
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
use kastell_core::jmap::{
    Calendar, CalendarChange, Event, EventDraft, Occurrence, Repeat, ShareRights, default_calendar,
};

use crate::a11y::Pressable;
pub use crate::calendar_period::{CalendarMode, week_start};
use crate::calendar_period::{lay_out_side_by_side, month_weeks, week_number};
use crate::calendar_settings::{calendar_settings, update_calendar_settings};
use crate::i18n::{I18n, t, t_args};
use crate::state::AppState;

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
/// The width of the column with the hours.
const HOURS_WIDTH: f32 = 52.;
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
    /// The account the event belongs to, or goes to.
    pub account: AccountId,
    /// Who shares the calendar the event is in; empty for the user's own.
    pub owner: String,
    pub title: Entity<InputState>,
    pub start_date: Entity<InputState>,
    pub start_time: Entity<InputState>,
    pub end_date: Entity<InputState>,
    pub end_time: Entity<InputState>,
    pub location: Entity<InputState>,
    pub description: Entity<TextareaState>,
    pub all_day: bool,
    pub repeat: Repeat,
    pub calendar_id: String,
    pub time_zone: Option<String>,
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
        Ok(EventDraft {
            title,
            calendar_id: self.calendar_id.clone(),
            all_day: self.all_day,
            start,
            end,
            time_zone: self.time_zone.clone(),
            location: value(&self.location),
            description: self.description.read(cx).value().to_string(),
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
                events: core.cached_events(account.id).unwrap_or_default(),
                calendars: core.cached_calendars(account.id).unwrap_or_default(),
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
            Err(error) => self.error = Some(t_args(cx, "error-load", &[("details", &error.to_string())])),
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
                        this.error = Some(t_args(cx, "error-load", &[("details", &error.to_string())]));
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
                    this.error = Some(t_args(cx, "calendar-error-manage", &[("details", &error.to_string())]));
                }
                this.reload_account(account, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Changes calendars of an account: on screen at once, then on the server.
    pub fn change_calendars(
        &mut self,
        account: AccountId,
        changes: Vec<(String, CalendarChange)>,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.source_mut(account) else { return };
        for (key, change) in &changes {
            let (owner, id) = split_key(key);
            let Some(calendar) = source.calendars.iter_mut().find(|c| c.owner == owner && c.id == id) else {
                continue;
            };
            if let Some(name) = &change.name {
                calendar.name = name.clone();
            }
            if let Some(color) = &change.color {
                calendar.color = Some(color.clone());
            }
            if let Some(visible) = change.is_visible {
                calendar.is_visible = visible;
            }
            if let Some(subscribed) = change.is_subscribed {
                calendar.is_subscribed = subscribed;
            }
            if let Some(order) = change.sort_order {
                calendar.sort_order = order;
            }
        }
        let user = source.account.clone();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let mut by_owner: Vec<(String, Vec<(String, CalendarChange)>)> = Vec::new();
        for (key, change) in changes {
            let (owner, id) = split_key(&key);
            let entry = match by_owner.iter().position(|(o, _)| o == owner) {
                Some(index) => index,
                None => {
                    by_owner.push((owner.to_owned(), Vec::new()));
                    by_owner.len() - 1
                }
            };
            by_owner[entry].1.push((id.to_owned(), change));
        }
        let task = state.run(async move {
            for (owner, changes) in by_owner {
                core.update_calendars(&user, &owner, &changes).await?;
            }
            Ok(())
        });
        self.calendar_task(account, task, cx);
    }

    fn change_calendar(&mut self, account: AccountId, id: &str, change: CalendarChange, cx: &mut Context<Self>) {
        self.change_calendars(account, vec![(id.to_owned(), change)], cx);
    }

    /// Shows or hides the events of a calendar.
    pub fn toggle_visible(&mut self, account: AccountId, id: &str, cx: &mut Context<Self>) {
        let Some(calendar) = self.source(account).and_then(|s| s.calendar(id)) else { return };
        let change = CalendarChange { is_visible: Some(!calendar.is_visible), ..Default::default() };
        self.change_calendar(account, id, change, cx);
    }

    /// Shows every calendar of an account, or hides them all when any shows.
    pub fn toggle_account(&mut self, account: AccountId, cx: &mut Context<Self>) {
        let Some(source) = self.source(account) else { return };
        let show = !source.calendars.iter().any(|c| c.is_subscribed && c.is_visible);
        let changes = source
            .calendars
            .iter()
            .filter(|c| c.is_subscribed && c.is_visible != show)
            .map(|c| (calendar_key(c), CalendarChange { is_visible: Some(show), ..Default::default() }))
            .collect();
        self.change_calendars(account, changes, cx);
    }

    /// Switches a calendar off (its events hide and it greys out) or on.
    pub fn toggle_subscribed(&mut self, account: AccountId, id: &str, cx: &mut Context<Self>) {
        let Some(calendar) = self.source(account).and_then(|s| s.calendar(id)) else { return };
        let change = CalendarChange { is_subscribed: Some(!calendar.is_subscribed), ..Default::default() };
        self.change_calendar(account, id, change, cx);
    }

    pub fn set_color(&mut self, account: AccountId, id: &str, color: &str, cx: &mut Context<Self>) {
        let change = CalendarChange { color: Some(color.to_owned()), ..Default::default() };
        self.change_calendar(account, id, change, cx);
    }

    /// Moves a calendar up (-1) or down (1) in its account's list.
    pub fn move_calendar(&mut self, account: AccountId, id: &str, delta: i32, cx: &mut Context<Self>) {
        let Some(source) = self.source(account) else { return };
        let owner = split_key(id).0;
        let mut ids: Vec<String> =
            source.ordered().into_iter().filter(|c| c.owner == owner).map(calendar_key).collect();
        let Some(from) = ids.iter().position(|c| c == id) else { return };
        let to = (from as i64 + i64::from(delta)).clamp(0, ids.len() as i64 - 1) as usize;
        if from == to {
            return;
        }
        let moved = ids.remove(from);
        ids.insert(to, moved);
        let changes = ids
            .into_iter()
            .enumerate()
            .filter(|(order, id)| source.calendar(id).is_some_and(|c| c.sort_order != *order as u32))
            .map(|(order, id)| (id, CalendarChange { sort_order: Some(order as u32), ..Default::default() }))
            .collect();
        self.change_calendars(account, changes, cx);
    }

    /// Makes a calendar the one new events of its account go to.
    pub fn set_default(&mut self, account: AccountId, id: &str, cx: &mut Context<Self>) {
        let Some(source) = self.source_mut(account) else { return };
        for calendar in source.calendars.iter_mut().filter(|c| c.owner.is_empty()) {
            calendar.is_default = calendar.id == id;
        }
        let user = source.account.clone();
        let id = id.to_owned();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run(async move { core.set_default_calendar(&user, &id).await });
        self.calendar_task(account, task, cx);
    }

    /// Opens or closes the settings of a calendar in the sidebar.
    pub fn manage(&mut self, account: AccountId, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.managing.as_ref().is_some_and(|m| m.account == account && m.calendar == id) {
            self.managing = None;
        } else {
            let calendar = self.source(account).and_then(|s| s.calendar(id));
            let name = calendar.map(|c| c.name.clone()).unwrap_or_default();
            let shared_with: Vec<String> =
                calendar.and_then(|c| c.share_with.as_ref()).map(|m| m.keys().cloned().collect()).unwrap_or_default();
            let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
            let placeholder = t(cx, "calendar-share-placeholder");
            let share = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            self.managing = Some(Managing {
                account,
                calendar: id.to_owned(),
                name: input,
                confirm_delete: false,
                share,
                names: HashMap::new(),
            });
            self.load_share_names(account, shared_with, cx);
        }
        cx.notify();
    }

    /// Saves the name typed into the open calendar settings.
    pub fn rename_managed(&mut self, cx: &mut Context<Self>) {
        let Some(managing) = &self.managing else { return };
        let name = managing.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.error = Some(t(cx, "calendar-error-name"));
            cx.notify();
            return;
        }
        let (account, id) = (managing.account, managing.calendar.clone());
        self.change_calendar(account, &id, CalendarChange { name: Some(name), ..Default::default() }, cx);
    }

    pub fn ask_delete_calendar(&mut self, cx: &mut Context<Self>) {
        if let Some(managing) = &mut self.managing {
            managing.confirm_delete = !managing.confirm_delete;
            cx.notify();
        }
    }

    /// Deletes the calendar whose settings are open, with its events.
    pub fn delete_managed(&mut self, cx: &mut Context<Self>) {
        let Some(managing) = self.managing.take() else { return };
        let Some(source) = self.source_mut(managing.account) else { return };
        source.calendars.retain(|c| calendar_key(c) != managing.calendar);
        let user = source.account.clone();
        let id = managing.calendar;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run(async move { core.delete_calendar(&user, &id).await });
        self.calendar_task(managing.account, task, cx);
    }

    /// Looks up the names of the people a calendar is shared with, for the
    /// open settings.
    fn load_share_names(&mut self, account: AccountId, ids: Vec<String>, cx: &mut Context<Self>) {
        let Some(user) = self.source(account).map(|s| s.account.clone()) else { return };
        if ids.is_empty() {
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run(async move { core.principal_names(&user, &ids).await });
        cx.spawn(async move |this, cx| {
            // Without names the list shows the ids; nothing else to report.
            let Ok(names) = task.await else { return };
            this.update(cx, |this, cx| {
                if let Some(managing) = this.managing.as_mut().filter(|m| m.account == account) {
                    managing.names.extend(names);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The people the calendar whose settings are open is shared with, and
    /// what they may do.
    pub fn shares(&self) -> Vec<(String, ShareRights)> {
        let Some(managing) = &self.managing else { return Vec::new() };
        self.source(managing.account)
            .and_then(|s| s.calendar(&managing.calendar))
            .and_then(|c| c.share_with.as_ref())
            .map(|map| map.iter().map(|(id, rights)| (id.clone(), ShareRights::from_json(rights))).collect())
            .unwrap_or_default()
    }

    /// Shares the calendar whose settings are open with the address typed.
    pub fn share_managed(&mut self, rights: ShareRights, window: &mut Window, cx: &mut Context<Self>) {
        let Some(managing) = &self.managing else { return };
        let email = managing.share.read(cx).value().trim().to_owned();
        if !email.contains('@') {
            self.error = Some(t(cx, "calendar-error-share-address"));
            cx.notify();
            return;
        }
        managing.share.update(cx, |input, cx| input.set_value("", window, cx));
        let (account, key) = (managing.account, managing.calendar.clone());
        let Some(user) = self.source(account).map(|s| s.account.clone()) else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let id = split_key(&key).1.to_owned();
        let task = state.run(async move { core.share_calendar(&user, &id, &email, Some(rights)).await });
        self.share_task(account, task, cx);
    }

    /// Changes what someone may do with the calendar whose settings are
    /// open, or stops sharing it with them (`None`).
    pub fn change_share(&mut self, principal: &str, rights: Option<ShareRights>, cx: &mut Context<Self>) {
        let Some(managing) = &self.managing else { return };
        let (account, key) = (managing.account, managing.calendar.clone());
        let Some(user) = self.source(account).map(|s| s.account.clone()) else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let id = split_key(&key).1.to_owned();
        let principal = principal.to_owned();
        let task = state.run(async move { core.set_calendar_share(&user, &id, &principal, rights).await });
        self.share_task(account, task, cx);
    }

    /// Runs a change to sharing; errors get words of their own, since the
    /// server's directory may be closed or the address unknown.
    fn share_task(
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
                    this.error = Some(match &error {
                        kastell_core::Error::Jmap { kind, .. } if kind == "notFound" => {
                            t(cx, "calendar-error-share-unknown")
                        }
                        kastell_core::Error::Jmap { kind, .. } if kind == "forbidden" => {
                            t(cx, "calendar-error-share-forbidden")
                        }
                        _ => t_args(cx, "calendar-error-manage", &[("details", &error.to_string())]),
                    });
                }
                this.reload_account(account, cx);
                let ids: Vec<String> = this.shares().into_iter().map(|(id, _)| id).collect();
                let unknown: Vec<String> = ids
                    .into_iter()
                    .filter(|id| this.managing.as_ref().is_some_and(|m| !m.names.contains_key(id)))
                    .collect();
                this.load_share_names(account, unknown, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows the field for a new calendar's name under an account.
    pub fn start_create(&mut self, account: AccountId, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = t(cx, "calendar-create-placeholder");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.create(cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.creating = Some((account, input, subscription));
        cx.notify();
    }

    pub fn cancel_create(&mut self, cx: &mut Context<Self>) {
        self.creating = None;
        cx.notify();
    }

    /// Creates a calendar with the typed name and the next free colour.
    pub fn create(&mut self, cx: &mut Context<Self>) {
        let Some((account, input, _)) = &self.creating else { return };
        let account = *account;
        let name = input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.error = Some(t(cx, "calendar-error-name"));
            cx.notify();
            return;
        }
        let Some(source) = self.source(account) else { return };
        let used: Vec<&str> = source.calendars.iter().filter_map(|c| c.color.as_deref()).collect();
        let color = CALENDAR_COLORS
            .iter()
            .map(|(color, _)| *color)
            .find(|color| !used.contains(color))
            .unwrap_or(CALENDAR_COLORS[0].0)
            .to_owned();
        let user = source.account.clone();
        self.creating = None;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run(async move { core.create_calendar(&user, &name, Some(&color), false).await.map(drop) });
        self.calendar_task(account, task, cx);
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

    fn open_editor(
        &mut self,
        account: AccountId,
        owner: String,
        draft: EventDraft,
        event: Option<Event>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let language = cx.global::<I18n>().language();
        let input = |value: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let time = |at: DateTime| at.strftime("%H:%M").to_string();
        let title = input(draft.title.clone(), window, cx);
        let start_date = input(format_date(draft.start.date(), language), window, cx);
        let start_time = input(time(draft.start), window, cx);
        let end_date = input(format_date(draft.end.date(), language), window, cx);
        let end_time = input(time(draft.end), window, cx);
        let location = input(draft.location.clone(), window, cx);
        let text = draft.description.clone();
        let description = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
        window.focus(&title.focus_handle(cx), cx);
        self.editor = Some(Editor {
            event,
            account,
            owner,
            title,
            start_date,
            start_time,
            end_date,
            end_time,
            location,
            description,
            all_day: draft.all_day,
            repeat: draft.repeat,
            calendar_id: draft.calendar_id,
            time_zone: draft.time_zone,
        });
        self.confirm_delete = false;
        self.error = None;
        cx.notify();
    }

    /// A new one-hour event: at the next full hour today when today is on
    /// screen, otherwise at nine on the first day on screen.
    pub fn new_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = ZonedDateTime::now().with_time_zone(self.zone.clone());
        let (first, end) = (self.mode.start(self.focus), self.mode.end(self.focus));
        let start = if first <= now.date() && now.date() < end {
            let next = now.datetime().checked_add(1.hour()).unwrap_or(now.datetime());
            next.with().minute(0).second(0).subsec_nanosecond(0).build().unwrap_or(next)
        } else {
            let day = if self.mode == CalendarMode::Day { self.focus } else { first };
            day.to_datetime(Time::new(9, 0, 0, 0).unwrap_or_default())
        };
        self.new_event_at(start, window, cx);
    }

    /// A new one-hour event at a given time, for a double click into the
    /// calendar.
    pub fn new_event_at(&mut self, start: DateTime, window: &mut Window, cx: &mut Context<Self>) {
        let usable = |source: &Source| {
            let calendars: Vec<Calendar> =
                source.calendars.iter().filter(|c| c.is_subscribed && c.owner.is_empty()).cloned().collect();
            default_calendar(&calendars).map(|c| (source.account.id, c.id.clone()))
        };
        let (account, calendar_id) = self
            .source(self.current)
            .and_then(usable)
            .or_else(|| self.sources.iter().find_map(usable))
            .unwrap_or((self.current, String::new()));
        let draft = EventDraft {
            title: String::new(),
            calendar_id,
            all_day: false,
            start,
            end: start.checked_add(1.hour()).unwrap_or(start),
            time_zone: self.zone.iana_name().map(str::to_owned),
            location: String::new(),
            description: String::new(),
            repeat: Repeat::Never,
        };
        self.open_editor(account, String::new(), draft, None, window, cx);
    }

    /// Opens the form for an event (for a recurring one, the whole series),
    /// by its key (see [`owned_key`]).
    pub fn edit(&mut self, account: AccountId, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (owner, id) = split_key(key);
        let Some(event) =
            self.source(account).and_then(|s| s.events.iter().find(|e| e.owner == owner && e.id == id)).cloned()
        else {
            return;
        };
        let draft = EventDraft::from_event(&event, &self.zone);
        self.open_editor(account, event.owner.clone(), draft, Some(event), window, cx);
    }

    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        self.error = None;
        self.confirm_delete = false;
        cx.notify();
    }

    pub fn toggle_all_day(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            editor.all_day = !editor.all_day;
            cx.notify();
        }
    }

    /// Never, daily, weekly, monthly, yearly, never, ...
    pub fn cycle_repeat(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            let next = REPEATS.iter().position(|r| *r == editor.repeat).map_or(0, |i| (i + 1) % REPEATS.len());
            editor.repeat = REPEATS[next];
            cx.notify();
        }
    }

    /// Moves the event to the next writable calendar.
    pub fn cycle_calendar(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        let only = editor.event.is_some().then_some((editor.account, editor.owner.as_str()));
        let ids: Vec<(AccountId, String, String)> = self
            .writable_calendars(only)
            .into_iter()
            .map(|(account, c)| (account, c.owner.clone(), c.id.clone()))
            .collect();
        if let Some(editor) = &mut self.editor
            && !ids.is_empty()
        {
            let next = ids
                .iter()
                .position(|(account, owner, id)| {
                    *account == editor.account && *owner == editor.owner && *id == editor.calendar_id
                })
                .map_or(0, |i| (i + 1) % ids.len());
            (editor.account, editor.owner, editor.calendar_id) = ids[next].clone();
            cx.notify();
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        if self.busy {
            return;
        }
        let this_year = ZonedDateTime::now().with_time_zone(self.zone.clone()).year();
        let draft = match editor.draft(this_year, cx) {
            Ok(draft) => draft,
            Err(error) => {
                self.error = Some(t(cx, error.key()));
                cx.notify();
                return;
            }
        };
        let existing = editor.event.clone();
        let owner = editor.owner.clone();
        let Some(account) = self.source(editor.account).map(|s| s.account.clone()) else { return };
        self.busy = true;
        self.error = None;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account_id = account.id;
        let task = state.run(async move { core.save_event_in(&account, &owner, existing.as_ref(), &draft).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(event) => {
                        this.editor = None;
                        if let Some(start) = event.local_start() {
                            this.focus = start.date();
                        }
                        this.reload_account(account_id, cx);
                    }
                    Err(error) => {
                        this.error = Some(t_args(cx, "calendar-error-save", &[("details", &error.to_string())]));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn ask_delete(&mut self, cx: &mut Context<Self>) {
        self.confirm_delete = true;
        cx.notify();
    }

    pub fn delete_edited(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        let Some(id) = editor.event.as_ref().map(|e| e.id.clone()) else { return };
        let owner = editor.owner.clone();
        let Some(account) = self.source(editor.account).map(|s| s.account.clone()) else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        self.confirm_delete = false;
        let account_id = account.id;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run({
            let (id, owner) = (id.clone(), owner.clone());
            async move { core.delete_event_in(&account, &owner, &id).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        if let Some(source) = this.source_mut(account_id) {
                            source.events.retain(|e| e.owner != owner || e.id != id);
                        }
                        this.editor = None;
                    }
                    Err(error) => {
                        this.error = Some(t_args(cx, "calendar-error-delete", &[("details", &error.to_string())]));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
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
                .text_xs()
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
            div().w(px(124.)).child(Input::new(input).id("calendar-jump").small().aria_label(t(cx, "calendar-jump")))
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
                        Button::new("calendar-new")
                            .primary()
                            .icon(Icon::new(IconName::Plus))
                            .label(t(cx, "calendar-new"))
                            .on_click(cx.listener(|this, _, window, cx| this.new_event(window, cx))),
                    ),
            )
    }

    /// The time an occurrence shows on a day: "Ganztägig", "Fortsetzung"
    /// or its start.
    fn time_label(&self, occurrence: &Shown, date: Date, cx: &App) -> String {
        if occurrence.all_day {
            t(cx, "calendar-all-day").to_string()
        } else if occurrence.start < self.day_start(date) {
            t(cx, "calendar-continues").to_string()
        } else {
            occurrence.start.to_zoned_datetime(self.zone.clone()).strftime("%H:%M").to_string()
        }
    }

    fn title_of(occurrence: &Shown, cx: &App) -> String {
        if occurrence.title.is_empty() { t(cx, "calendar-no-title").to_string() } else { occurrence.title.clone() }
    }

    /// One event as a small entry of a day: in the all-day row, the month
    /// view and a short list.
    fn render_chip(&self, occurrence: &Shown, date: Date, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let id = occurrence.key.clone();
        let account = occurrence.account;
        let time = self.time_label(occurrence, date, cx);
        let title = Self::title_of(occurrence, cx);
        let color = occurrence.color.unwrap_or(theme.primary);
        div()
            .id(event_element_id(occurrence.account, &occurrence.key, date))
            .pressable(cx)
            .role(Role::ListItem)
            .test_support()
            .aria_label(SharedString::from(format!("{time} {title}")))
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .px_1p5()
            .py_0p5()
            .rounded_md()
            .border_1()
            .border_color(color.opacity(0.45))
            .when(occurrence.all_day, |el| el.bg(color.opacity(0.35)))
            .when(!occurrence.all_day, |el| el.bg(color.opacity(0.16)))
            .hover(|el| el.bg(color.opacity(0.4)))
            .cursor_pointer()
            .text_xs()
            .when(!occurrence.all_day, |el| el.child(div().flex_none().opacity(0.8).child(time)))
            .child(div().font_weight(FontWeight::MEDIUM).truncate().child(title))
            .on_click(cx.listener(move |this, _, window, cx| this.edit(account, &id, window, cx)))
            .into_any_element()
    }

    /// One timed event as a block in the hour grid of a day.
    fn render_block(
        &self,
        occurrence: &Shown,
        date: Date,
        (column, columns): (usize, usize),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let id = occurrence.key.clone();
        let account = occurrence.account;
        let (top, bottom) = self.minutes_on_day(occurrence, date);
        let height = ((bottom - top).max(20) as f32) * HOUR_HEIGHT / 60.;
        let time = self.time_label(occurrence, date, cx);
        let title = Self::title_of(occurrence, cx);
        let width = 1. / columns as f32;
        let color = occurrence.color.unwrap_or(theme.primary);
        div()
            .id(event_element_id(occurrence.account, &occurrence.key, date))
            .pressable(cx)
            .role(Role::ListItem)
            .test_support()
            .aria_label(SharedString::from(format!("{time} {title}")))
            .absolute()
            .top(px(top as f32 * HOUR_HEIGHT / 60.))
            .h(px(height))
            .left(relative(column as f32 * width))
            .w(relative(width))
            .p_0p5()
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .px_1p5()
                    .py_0p5()
                    .rounded_md()
                    .border_l_2()
                    .border_color(color)
                    .bg(theme.background.blend(color.opacity(0.15)))
                    .hover(|el| el.bg(theme.background.blend(color.opacity(0.35))))
                    .cursor_pointer()
                    .text_xs()
                    .child(div().text_color(theme.muted_foreground).child(time))
                    .child(div().font_weight(FontWeight::MEDIUM).truncate().child(title))
                    .children(
                        (!occurrence.location.is_empty())
                            .then(|| div().truncate().opacity(0.8).child(occurrence.location.clone())),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.edit(account, &id, window, cx)))
            .into_any_element()
    }

    /// Start and end of an occurrence in minutes after midnight of `date`,
    /// cut to the day.
    fn minutes_on_day(&self, occurrence: &Shown, date: Date) -> (i32, i32) {
        let from = self.day_start(date);
        let to = self.day_start(date.tomorrow().unwrap_or(date));
        let minutes = |at: Timestamp| {
            let at = at.clamp(from, to);
            (at.as_second() - from.as_second()) as i32 / 60
        };
        let day_length = minutes(to);
        (minutes(occurrence.start).min(day_length), minutes(occurrence.end).min(day_length))
    }

    /// The day and week views: the days side by side, all-day events on
    /// top and the hours below.
    fn render_hours(&self, days: Vec<Date>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let today = self.today();
        let first = days[0];
        let end = days[days.len() - 1].tomorrow().unwrap_or(first);
        let occurrences = self.occurrences_between(first, end);
        let multiple = days.len() > 1;

        let mut heads =
            div().flex().border_b_1().border_color(theme.border).child(div().flex_none().w(px(HOURS_WIDTH)));
        let mut all_day = div().flex().border_b_1().border_color(theme.border).child(
            div()
                .flex_none()
                .w(px(HOURS_WIDTH))
                .px_1()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t(cx, "calendar-all-day")),
        );
        let mut columns = div().flex_1().flex().relative().h(px(24. * HOUR_HEIGHT));
        for (index, date) in days.iter().copied().enumerate() {
            let weekday = WEEKDAYS[date.weekday().to_monday_zero_offset() as usize];
            let is_today = date == today;
            let day_label = format!("{} {}", t(cx, weekday), date.day());
            let head = div()
                .flex()
                .items_baseline()
                .gap_1()
                .px_2()
                .py_1()
                .text_sm()
                .child(div().text_color(theme.muted_foreground).child(t(cx, weekday)))
                .child(
                    div()
                        .px_1p5()
                        .rounded_full()
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(is_today, |el| el.bg(theme.primary).text_color(theme.primary_foreground))
                        .child(date.day().to_string()),
                );
            let head = if multiple {
                div()
                    .id(SharedString::from(format!("calendar-open-day-{date}")))
                    .pressable(cx)
                    .role(Role::Button)
                    .test_support()
                    .aria_label(SharedString::from(day_label.clone()))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.list_hover))
                    .when(index > 0, |el| el.border_l_1())
                    .border_color(theme.border)
                    .child(head)
                    .on_click(cx.listener(move |this, _, _, cx| this.open(CalendarMode::Day, date, cx)))
                    .into_any_element()
            } else {
                div().flex_1().min_w_0().child(head).into_any_element()
            };
            heads = heads.child(head);

            let on_day = self.on_day(&occurrences, date);
            let mut chips = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .p_0p5()
                .min_h(px(24.))
                .when(index > 0, |el| el.border_l_1())
                .border_color(theme.border);
            for occurrence in on_day.iter().filter(|o| o.all_day) {
                chips = chips.child(self.render_chip(occurrence, date, cx));
            }
            all_day = all_day.child(chips);

            let timed: Vec<&Shown> = on_day.into_iter().filter(|o| !o.all_day).collect();
            let spans: Vec<(i32, i32)> = timed.iter().map(|o| self.minutes_on_day(o, date)).collect();
            let places = lay_out_side_by_side(&spans);
            let mut column = div()
                .id(SharedString::from(format!("calendar-day-{date}")))
                .role(Role::List)
                .test_support()
                .aria_label(SharedString::from(day_label))
                .flex_1()
                .min_w_0()
                .h_full()
                .relative()
                .when(index > 0, |el| el.border_l_1())
                .border_color(theme.border);
            for hour in 0..24i8 {
                let start = date.to_datetime(Time::new(hour, 0, 0, 0).unwrap_or_default());
                column = column.child(
                    div()
                        .absolute()
                        .top(px(f32::from(hour) * HOUR_HEIGHT))
                        .h(px(HOUR_HEIGHT))
                        .w_full()
                        .when(hour > 0, |el| el.border_t_1())
                        .border_color(theme.border.opacity(0.5))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                if event.click_count == 2 {
                                    this.new_event_at(start, window, cx);
                                }
                            }),
                        ),
                );
            }
            for (occurrence, place) in timed.iter().zip(places) {
                column = column.child(self.render_block(occurrence, date, place, cx));
            }
            if is_today {
                let now = ZonedDateTime::now().with_time_zone(self.zone.clone());
                let minutes = f32::from(now.hour()) * 60. + f32::from(now.minute());
                column = column
                    .child(div().absolute().top(px(minutes * HOUR_HEIGHT / 60.)).w_full().h(px(2.)).bg(theme.danger));
            }
            columns = columns.child(column);
        }

        let mut hours = div().flex_none().w(px(HOURS_WIDTH)).relative().h(px(24. * HOUR_HEIGHT));
        for hour in 1..24 {
            hours = hours.child(
                div()
                    .absolute()
                    .top(px(hour as f32 * HOUR_HEIGHT - 8.))
                    .right(px(6.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{hour:02}:00")),
            );
        }
        div()
            .id(if multiple { "calendar-week" } else { "calendar-day" })
            .role(Role::Grid)
            .test_support()
            .aria_label(t(cx, "nav-calendar"))
            .size_full()
            .flex()
            .flex_col()
            .child(heads)
            .child(all_day)
            .child(
                div()
                    .id("calendar-hours")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.hours)
                    .child(div().flex().child(hours).child(columns)),
            )
            .into_any_element()
    }

    /// The month view: whole weeks, each day with its first events.
    fn render_month(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language();
        let today = self.today();
        let weeks = month_weeks(self.focus);
        let first = weeks[0][0];
        let end = weeks[weeks.len() - 1][6].tomorrow().unwrap_or(first);
        let occurrences = self.occurrences_between(first, end);
        let month = self.focus.month();

        let mut heads = div().flex().border_b_1().border_color(theme.border);
        for key in WEEKDAYS {
            heads = heads.child(
                div()
                    .flex_1()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(t(cx, key).to_uppercase()),
            );
        }
        let mut grid = div().flex_1().min_h_0().flex().flex_col();
        for week in &weeks {
            let mut row = div().flex_1().min_h(px(84.)).flex().border_b_1().border_color(theme.border);
            for (index, date) in week.iter().copied().enumerate() {
                let on_day = self.on_day(&occurrences, date);
                let in_month = date.month() == month;
                let is_today = date == today;
                let label = format_date(date, language);
                let more = on_day.len().saturating_sub(MONTH_DAY_EVENTS);
                let at_nine = date.to_datetime(Time::new(9, 0, 0, 0).unwrap_or_default());
                let mut cell = div()
                    .id(SharedString::from(format!("calendar-day-{date}")))
                    .role(Role::List)
                    .test_support()
                    .aria_label(SharedString::from(label.clone()))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .p_1p5()
                    .when(index > 0, |el| el.border_l_1())
                    .border_color(theme.border)
                    .when(!in_month, |el| el.bg(theme.muted.opacity(0.4)))
                    .when(date == self.focus, |el| {
                        el.bg(theme.primary.opacity(0.08)).border_1().border_color(theme.primary.opacity(0.5))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if event.click_count == 2 {
                                this.new_event_at(at_nine, window, cx);
                            }
                        }),
                    )
                    .child(
                        div().flex().child(
                            div()
                                .id(SharedString::from(format!("calendar-select-day-{date}")))
                                .pressable(cx)
                                .role(Role::Button)
                                .test_support()
                                .aria_label(SharedString::from(label))
                                .size(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .text_sm()
                                .cursor_pointer()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(!in_month, |el| el.text_color(theme.muted_foreground))
                                .when(is_today, |el| el.bg(theme.primary).text_color(theme.primary_foreground))
                                .when(!is_today, |el| el.hover(|el| el.bg(theme.list_hover)))
                                .child(date.day().to_string())
                                .on_click(cx.listener(move |this, _, _, cx| this.select_day(date, cx))),
                        ),
                    );
                for occurrence in on_day.iter().take(MONTH_DAY_EVENTS) {
                    cell = cell.child(self.render_chip(occurrence, date, cx));
                }
                if more > 0 {
                    let text = t_args(cx, "calendar-more", &[("count", &more.to_string())]);
                    cell = cell.child(
                        div()
                            .id(SharedString::from(format!("calendar-more-{date}")))
                            .pressable(cx)
                            .role(Role::Button)
                            .test_support()
                            .aria_label(text.clone())
                            .px_1p5()
                            .text_xs()
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|el| el.text_color(theme.foreground))
                            .child(text)
                            .on_click(cx.listener(move |this, _, _, cx| this.open(CalendarMode::Day, date, cx))),
                    );
                }
                row = row.child(cell);
            }
            grid = grid.child(row);
        }
        div()
            .id("calendar-month")
            .role(Role::Grid)
            .test_support()
            .aria_label(t(cx, "nav-calendar"))
            .size_full()
            .flex()
            .flex_col()
            .child(heads)
            .child(grid)
            .into_any_element()
    }

    /// The year view: twelve small months; days with events are marked.
    fn render_year(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let today = self.today();
        let first = self.focus.first_of_year();
        let end = first.checked_add(1.year()).unwrap_or(first);
        let mut busy: HashMap<Date, usize> = HashMap::new();
        for occurrence in self.occurrences_between(first, end) {
            let start = occurrence.start.to_zoned_datetime(self.zone.clone()).date();
            // All-day and timed events end at midnight of the day after.
            let last = occurrence
                .end
                .checked_sub(1.second())
                .map(|at| at.to_zoned_datetime(self.zone.clone()).date())
                .unwrap_or(start)
                .max(start);
            let mut day = start.max(first);
            while day <= last && day < end {
                *busy.entry(day).or_default() += 1;
                let Ok(next) = day.tomorrow() else { break };
                day = next;
            }
        }
        let mut months = div().flex().flex_wrap().gap_6().p_4();
        for month in 1..=12i8 {
            let Ok(date) = Date::new(first.year(), month, 1) else { continue };
            let name = t(cx, &month_key(month));
            let mut table = div().flex().flex_col().gap_0p5().child(
                div()
                    .id(SharedString::from(format!("calendar-open-month-{month}")))
                    .pressable(cx)
                    .role(Role::Button)
                    .test_support()
                    .aria_label(name.clone())
                    .px_1()
                    .rounded_md()
                    .cursor_pointer()
                    .font_weight(FontWeight::SEMIBOLD)
                    .hover(|el| el.bg(theme.list_hover))
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| this.open(CalendarMode::Month, date, cx))),
            );
            let mut heads = div().flex();
            for key in WEEKDAYS {
                heads = heads.child(
                    div().w(px(26.)).text_center().text_xs().text_color(theme.muted_foreground).child(t(cx, key)),
                );
            }
            table = table.child(heads);
            for week in month_weeks(date) {
                let mut row = div().flex();
                for day in week {
                    if day.month() != month {
                        row = row.child(div().w(px(26.)).h(px(24.)));
                        continue;
                    }
                    let count = busy.get(&day).copied().unwrap_or_default();
                    let is_today = day == today;
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("calendar-year-day-{day}")))
                            .w(px(26.))
                            .h(px(24.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_xs()
                            .when(is_today, |el| el.bg(theme.primary).text_color(theme.primary_foreground))
                            .when(!is_today, |el| el.hover(|el| el.bg(theme.list_hover)))
                            .when(count > 0, |el| el.font_weight(FontWeight::BOLD))
                            .child(day.day().to_string())
                            .child(div().size(px(4.)).rounded_full().when(count > 0, |el| {
                                el.bg(if is_today { theme.primary_foreground } else { theme.primary })
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| this.open(CalendarMode::Day, day, cx))),
                    );
                }
                table = table.child(row);
            }
            months = months.child(table);
        }
        div()
            .id("calendar-year")
            .role(Role::Grid)
            .test_support()
            .aria_label(t(cx, "nav-calendar"))
            .size_full()
            .overflow_y_scroll()
            .child(months)
            .into_any_element()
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
            .w(px(260.))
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
                            .text_xs()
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
                            .text_xs()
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
                            .text_xs()
                            .hover(|el| el.bg(theme.list_hover))
                            .child(div().flex_none().size(px(8.)).rounded_full().bg(dot))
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
                                        .xsmall()
                                        .label(t(cx, "calendar-create-save"))
                                        .disabled(self.busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                                )
                                .child(
                                    Button::new("calendar-create-cancel")
                                        .ghost()
                                        .xsmall()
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
                            .text_xs()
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
                                    .size(px(18.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(5.))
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
                                        .text_xs()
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

    /// The settings of one calendar: colour, name, default, on/off, order
    /// and delete.
    fn render_manage(
        &self,
        account: AccountId,
        calendar: &Calendar,
        managing: &Managing,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let id = calendar_key(calendar);
        // Someone else's calendar: the user picks its colour, order and
        // whether it shows; its name, sharing and life stay with the owner.
        let own = calendar.owner.is_empty();
        let mut swatches = div().flex().flex_wrap().gap_1();
        for (index, (color, key)) in CALENDAR_COLORS.iter().enumerate() {
            let fill = parse_color(color).unwrap_or(theme.primary);
            let chosen = calendar.color.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(color));
            let id = id.clone();
            swatches = swatches.child(
                div()
                    .id(SharedString::from(format!("calendar-color-{index}")))
                    .pressable(cx)
                    .role(Role::Button)
                    .test_support()
                    .aria_label(t(cx, key))
                    .size(px(20.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(fill)
                    .when(chosen, |el| el.border_2().border_color(theme.foreground))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_color(account, &id, color, cx))),
            );
        }
        let small = |id: &'static str, key: &str, cx: &App| Button::new(id).outline().xsmall().label(t(cx, key));
        let delete = (own && calendar.may_delete()).then(|| {
            if managing.confirm_delete {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().child(t(cx, "calendar-delete-calendar-text")))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                Button::new("calendar-delete-calendar-confirm")
                                    .danger()
                                    .xsmall()
                                    .label(t(cx, "calendar-delete-calendar"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.delete_managed(cx))),
                            )
                            .child(
                                Button::new("calendar-delete-calendar-cancel")
                                    .ghost()
                                    .xsmall()
                                    .label(t(cx, "add-account-cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.ask_delete_calendar(cx))),
                            ),
                    )
                    .into_any_element()
            } else {
                Button::new("calendar-delete-calendar")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Trash))
                    .label(t(cx, "calendar-delete-calendar"))
                    .on_click(cx.listener(|this, _, _, cx| this.ask_delete_calendar(cx)))
                    .into_any_element()
            }
        });
        div()
            .id("calendar-manage-panel")
            .role(Role::Group)
            .test_support()
            .aria_label(t_args(cx, "calendar-manage", &[("name", &calendar.name)]))
            .ml_4()
            .p_2()
            .rounded_md()
            .bg(theme.secondary)
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-color")))
            .child(swatches)
            .when(own, |el| {
                el.child(div().text_xs().font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-name"))).child(
                    div()
                        .flex()
                        .gap_1()
                        .child(div().flex_1().min_w_0().child(
                            Input::new(&managing.name).id("calendar-rename").small().aria_label(t(cx, "calendar-name")),
                        ))
                        .child(
                            small("calendar-rename-save", "settings-save", cx)
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.rename_managed(cx))),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .when(own && !calendar.is_default && calendar.may_write() && calendar.is_subscribed, |el| {
                        let id = id.clone();
                        el.child(
                            small("calendar-set-default", "calendar-set-default", cx)
                                .on_click(cx.listener(move |this, _, _, cx| this.set_default(account, &id, cx))),
                        )
                    })
                    .child({
                        let id = id.clone();
                        small(
                            "calendar-toggle-active",
                            if calendar.is_subscribed { "calendar-deactivate" } else { "calendar-activate" },
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_subscribed(account, &id, cx)))
                    })
                    .child({
                        let id = id.clone();
                        Button::new("calendar-move-up")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ArrowUp))
                            .tooltip(t(cx, "calendar-move-up"))
                            .on_click(cx.listener(move |this, _, _, cx| this.move_calendar(account, &id, -1, cx)))
                    })
                    .child({
                        let id = id.clone();
                        Button::new("calendar-move-down")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ArrowDown))
                            .tooltip(t(cx, "calendar-move-down"))
                            .on_click(cx.listener(move |this, _, _, cx| this.move_calendar(account, &id, 1, cx)))
                    }),
            )
            .when(own, |el| el.child(self.render_sharing(managing, cx)))
            .children(delete)
            .into_any_element()
    }

    /// Whom a calendar of the user's own is shared with, and a field to
    /// share it with someone else on the server.
    fn render_sharing(&self, managing: &Managing, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut list = div().flex().flex_col().gap_1();
        for (index, (principal, rights)) in self.shares().into_iter().enumerate() {
            let name = managing.names.get(&principal).cloned().unwrap_or_else(|| principal.clone());
            let (rights_key, other) = match rights {
                ShareRights::Read => ("calendar-share-read", ShareRights::Write),
                ShareRights::Write => ("calendar-share-write", ShareRights::Read),
            };
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().text_xs().truncate().child(name.clone()))
                    .child({
                        let principal = principal.clone();
                        Button::new(SharedString::from(format!("calendar-share-rights-{index}")))
                            .ghost()
                            .xsmall()
                            .label(t(cx, rights_key))
                            .tooltip(t_args(cx, "calendar-share-change", &[("name", &name)]))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.change_share(&principal, Some(other), cx)))
                    })
                    .child(
                        Button::new(SharedString::from(format!("calendar-share-remove-{index}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip(t_args(cx, "calendar-share-remove", &[("name", &name)]))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.change_share(&principal, None, cx))),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .border_t_1()
            .border_color(theme.border)
            .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-share")))
            .child(list)
            .child(Input::new(&managing.share).id("calendar-share-email").small().aria_label(t(cx, "calendar-share")))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        Button::new("calendar-share-add-read")
                            .outline()
                            .xsmall()
                            .label(t(cx, "calendar-share-add-read"))
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.share_managed(ShareRights::Read, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("calendar-share-add-write")
                            .outline()
                            .xsmall()
                            .label(t(cx, "calendar-share-add-write"))
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.share_managed(ShareRights::Write, window, cx)),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// How long an occurrence takes: "45 Min", "2 Std", "1 Std 30 Min".
    fn duration_label(occurrence: &Shown, cx: &App) -> String {
        let minutes = (occurrence.end.as_second() - occurrence.start.as_second()).max(0) / 60;
        let (hours, rest) = (minutes / 60, minutes % 60);
        let hours_text = t_args(cx, "calendar-duration-hours", &[("count", &hours.to_string())]);
        let minutes_text = t_args(cx, "calendar-duration-minutes", &[("count", &rest.to_string())]);
        match (hours, rest) {
            (0, _) => minutes_text.to_string(),
            (_, 0) => hours_text.to_string(),
            _ => format!("{hours_text} {minutes_text}"),
        }
    }

    /// The day in focus as a list of cards beside the month and year views.
    fn render_agenda(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let date = self.focus;
        let weekday = WEEKDAY_NAMES[date.weekday().to_monday_zero_offset() as usize];
        let heading = format!("{}, {}", t(cx, weekday), format_date(date, cx.global::<I18n>().language()));
        let list = self.occurrences_between(date, date.tomorrow().unwrap_or(date));
        let mut cards = div().flex().flex_col().gap_3().p_4();
        if list.is_empty() {
            cards =
                cards.child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, "calendar-agenda-empty")));
        }
        for (index, occurrence) in list.iter().enumerate() {
            let color = occurrence.color.unwrap_or(theme.primary);
            let title = Self::title_of(occurrence, cx);
            let when = if occurrence.all_day {
                t(cx, "calendar-all-day").to_string()
            } else {
                format!("{} · {}", self.time_label(occurrence, date, cx), Self::duration_label(occurrence, cx))
            };
            let (owner, _) = split_key(&occurrence.key);
            let source = self.source(occurrence.account);
            let calendar = source.and_then(|s| s.calendar(&owned_key(owner, &occurrence.calendar_id)));
            let description = source
                .and_then(|s| s.events.iter().find(|e| owned_key(&e.owner, &e.id) == occurrence.key))
                .map(Event::description)
                .unwrap_or_default();
            let tag = match (source, calendar) {
                (Some(source), Some(calendar)) => format!("{} · {}", source.account.display_name, calendar.name),
                (Some(source), None) => source.account.display_name.clone(),
                _ => String::new(),
            };
            let id = occurrence.key.clone();
            let account = occurrence.account;
            let location = occurrence.location.clone();
            cards = cards.child(
                div()
                    .id(SharedString::from(format!("calendar-agenda-{index}")))
                    .pressable(cx)
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(SharedString::from(format!("{when} {title}")))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .cursor_pointer()
                    .hover(|el| el.border_color(color.opacity(0.6)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_none().size(px(10.)).rounded_full().bg(color))
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(title)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                div().flex().items_center().gap_1().child(Icon::new(IconName::Clock).xsmall()).child(
                                    div().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(when),
                                ),
                            )
                            .when(!location.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .min_w_0()
                                        .child(Icon::new(IconName::MapPin).xsmall())
                                        .child(div().truncate().child(location)),
                                )
                            }),
                    )
                    .when(!description.is_empty(), |el| {
                        el.child(
                            div()
                                .pt_2()
                                .border_t_1()
                                .border_color(theme.border)
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .line_clamp(3)
                                .child(description),
                        )
                    })
                    .when(!tag.is_empty(), |el| {
                        el.child(
                            div().flex().child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(color.opacity(0.45))
                                    .bg(color.opacity(0.14))
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(tag),
                            ),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.edit(account, &id, window, cx))),
            );
        }
        div()
            .id("calendar-agenda")
            .role(Role::Complementary)
            .test_support()
            .aria_label(t_args(cx, "calendar-agenda-of", &[("date", &heading)]))
            .flex_none()
            .w(px(320.))
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .child(t(cx, "calendar-agenda").to_uppercase()),
                            )
                            .child(
                                div()
                                    .id("calendar-agenda-date")
                                    .role(Role::Heading)
                                    .test_support()
                                    .aria_label(SharedString::from(heading.clone()))
                                    .font_weight(FontWeight::BOLD)
                                    .child(heading),
                            ),
                    )
                    .child(
                        Button::new("calendar-agenda-open-day")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::CalendarDays))
                            .tooltip(t(cx, "calendar-agenda-open-day"))
                            .on_click(cx.listener(move |this, _, _, cx| this.open(CalendarMode::Day, date, cx))),
                    ),
            )
            .child(div().id("calendar-agenda-list").flex_1().min_h_0().overflow_y_scroll().child(cards))
            .into_any_element()
    }

    fn render_calendar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let body = match self.mode {
            CalendarMode::Day => self.render_hours(vec![self.focus], cx),
            CalendarMode::Week => {
                let monday = week_start(self.focus);
                let days = (0..7).map(|i| monday.checked_add(i.days()).unwrap_or(monday)).collect();
                self.render_hours(days, cx)
            }
            CalendarMode::Month => self.render_month(cx),
            CalendarMode::Year => self.render_year(cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.editor.is_none().then(|| self.render_error(cx)).flatten())
            .when(self.loading && self.sources.iter().all(|s| s.events.is_empty()), |el| {
                el.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(t(cx, "calendar-loading")))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_sidebar(cx))
                    .child(div().flex_1().min_w_0().h_full().child(body))
                    .when(self.shows_agenda(), |el| el.child(self.render_agenda(cx))),
            )
            .into_any_element()
    }

    fn render_editor(&self, editor: &Editor, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let title = t(cx, if editor.event.is_some() { "calendar-edit-title" } else { "calendar-new-title" });
        let field = |id: &'static str, key: &str, input: &Entity<InputState>, cx: &App| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, key)))
                .child(Input::new(input).id(id).aria_label(t(cx, key)))
        };
        let when = |date_id: &'static str,
                    time_id: &'static str,
                    key: &str,
                    date: &Entity<InputState>,
                    time: &Entity<InputState>,
                    cx: &App| {
            div().flex().gap_3().child(field(date_id, key, date, cx)).when(!editor.all_day, |el| {
                el.child(div().w(px(110.)).child(field(time_id, "calendar-time", time, cx)))
            })
        };
        let calendars = self.writable_calendars(editor.event.is_some().then_some((editor.account, &editor.owner)));
        let several_accounts = self.sources.len() > 1;
        let label = |account: AccountId, c: &Calendar| {
            let name = if c.owner.is_empty() { c.name.clone() } else { format!("{} ({})", c.name, c.owner_name) };
            match self.source(account) {
                Some(source) if several_accounts => format!("{name} · {}", source.account.email),
                _ => name,
            }
        };
        let calendar_name = calendars
            .iter()
            .find(|(account, c)| *account == editor.account && c.owner == editor.owner && c.id == editor.calendar_id)
            .map(|(account, c)| label(*account, c))
            .unwrap_or_default();
        // Events in a calendar someone shares only for reading stay as they are.
        let read_only = self
            .source(editor.account)
            .and_then(|s| s.calendar(&owned_key(&editor.owner, &editor.calendar_id)))
            .is_some_and(|c| !c.may_write());
        let calendar_choice = (calendars.len() > 1).then(|| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-calendar")))
                .child(
                    Button::new("calendar-calendar")
                        .outline()
                        .small()
                        .icon(Icon::new(IconName::Calendar))
                        .label(SharedString::from(calendar_name))
                        .on_click(cx.listener(|this, _, _, cx| this.cycle_calendar(cx))),
                )
        });
        let delete = (editor.event.is_some() && !read_only).then(|| {
            let control = if self.confirm_delete {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_sm().child(t(cx, "calendar-delete-confirm-text")))
                    .child(
                        Button::new("calendar-delete-confirm")
                            .danger()
                            .small()
                            .label(t(cx, "calendar-delete"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.delete_edited(cx))),
                    )
                    .child(
                        Button::new("calendar-delete-cancel")
                            .ghost()
                            .small()
                            .label(t(cx, "add-account-cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_delete = false;
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            } else {
                Button::new("calendar-delete")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Trash))
                    .label(t(cx, "calendar-delete"))
                    .on_click(cx.listener(|this, _, _, cx| this.ask_delete(cx)))
                    .into_any_element()
            };
            div().pt_4().border_t_1().border_color(theme.border).child(control)
        });
        let form = div()
            .id("calendar-editor")
            .role(Role::Form)
            .test_support()
            .aria_label(title.clone())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .px_6()
                    .pt_2()
                    .pb_6()
                    .child(field("calendar-title", "calendar-event-title", &editor.title, cx))
                    .child(
                        Checkbox::new("calendar-all-day")
                            .label(t(cx, "calendar-all-day"))
                            .checked(editor.all_day)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_all_day(cx))),
                    )
                    .child(when(
                        "calendar-start-date",
                        "calendar-start-time",
                        "calendar-start",
                        &editor.start_date,
                        &editor.start_time,
                        cx,
                    ))
                    .child(when(
                        "calendar-end-date",
                        "calendar-end-time",
                        "calendar-end",
                        &editor.end_date,
                        &editor.end_time,
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-repeat")))
                            .child(
                                Button::new("calendar-repeat")
                                    .outline()
                                    .small()
                                    .label(t(cx, repeat_key(editor.repeat)))
                                    .on_click(cx.listener(|this, _, _, cx| this.cycle_repeat(cx))),
                            ),
                    )
                    .children(calendar_choice)
                    .child(field("calendar-location", "calendar-location", &editor.location, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-description")))
                            .child(
                                div().h(px(120.)).child(
                                    Textarea::new(&editor.description)
                                        .accessibility_id("calendar-description")
                                        .aria_label(t(cx, "calendar-description"))
                                        .h_full(),
                                ),
                            ),
                    )
                    .children(self.render_error(cx))
                    .when(read_only, |el| {
                        el.child(
                            div()
                                .id("calendar-read-only")
                                .role(Role::Status)
                                .test_support()
                                .aria_label(t(cx, "calendar-read-only"))
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(t(cx, "calendar-read-only")),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when(!read_only, |el| {
                                el.child(
                                    Button::new("calendar-save")
                                        .primary()
                                        .label(t(cx, if self.busy { "contacts-saving" } else { "settings-save" }))
                                        .disabled(self.busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                                )
                            })
                            .child(
                                Button::new("calendar-cancel")
                                    .ghost()
                                    .label(t(cx, "add-account-cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx))),
                            ),
                    )
                    .children(delete),
            );
        // A dialog over the calendar, closed with its button or Escape.
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .bg(theme.overlay)
            .occlude()
            .child(
                div()
                    .id("calendar-editor-dialog")
                    .role(Role::Dialog)
                    .test_support()
                    .aria_label(title.clone())
                    .w(px(640.))
                    .max_w_full()
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .bg(theme.popover)
                    .on_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.cancel_edit(cx);
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_6()
                            .pt_5()
                            .pb_3()
                            .child(div().text_xl().font_weight(FontWeight::BOLD).child(title))
                            .child(
                                Button::new("calendar-editor-close")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::Close))
                                    .tooltip(t(cx, "calendar-editor-close"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx))),
                            ),
                    )
                    .child(form),
            )
            .into_any_element()
    }
}

impl Render for CalendarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.jump.is_none() {
            let placeholder = t(cx, "calendar-jump-placeholder");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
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
            self.hours.set_offset(point(px(0.), px(-FIRST_HOUR * HOUR_HEIGHT)));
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
