//! The calendar of one account: a week of events and a form to create,
//! edit or delete one.
//!
//! The week comes from the local cache at once and is refreshed from the
//! server. Recurring events are expanded by the core. Saving and deleting go
//! to the server first; the cache follows.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, Focusable, FontWeight, IntoElement, ParentElement, Render, Role,
    SharedString, Styled, TestSupportExt, Window, div, prelude::*, px,
};
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use kastell_core::account::Account;
use kastell_core::jmap::{Calendar, Event, EventDraft, Occurrence, Repeat, default_calendar};

use crate::a11y::Pressable;
use crate::i18n::{I18n, t, t_args};
use crate::state::AppState;

/// The weekday keys, Monday first.
const WEEKDAYS: [&str; 7] =
    ["calendar-mon", "calendar-tue", "calendar-wed", "calendar-thu", "calendar-fri", "calendar-sat", "calendar-sun"];

/// The repeat choices in the order a click cycles them.
const REPEATS: [Repeat; 5] = [Repeat::Never, Repeat::Daily, Repeat::Weekly, Repeat::Monthly, Repeat::Yearly];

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

/// The Monday of the week that holds `date`.
pub fn week_start(date: Date) -> Date {
    let offset = i64::from(date.weekday().to_monday_zero_offset());
    date.checked_sub(offset.days()).unwrap_or(date)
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

pub struct CalendarView {
    account: Account,
    calendars: Vec<Calendar>,
    events: Vec<Event>,
    zone: TimeZone,
    week: Date,
    editor: Option<Editor>,
    loading: bool,
    busy: bool,
    confirm_delete: bool,
    error: Option<SharedString>,
}

impl CalendarView {
    pub fn new(account: Account, cx: &mut Context<Self>) -> Self {
        let core = cx.global::<AppState>().core.clone();
        let events = core.cached_events(account.id).unwrap_or_default();
        let calendars = core.cached_calendars(account.id).unwrap_or_default();
        let zone = TimeZone::system();
        let week = week_start(ZonedDateTime::now().with_time_zone(zone.clone()).date());
        let mut this = Self {
            account,
            loading: calendars.is_empty(),
            calendars,
            events,
            zone,
            week,
            editor: None,
            busy: false,
            confirm_delete: false,
            error: None,
        };
        this.refresh(cx);
        this
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn events(&self) -> &[Event] {
        &self.events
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

    /// The Monday of the week on screen.
    pub fn week(&self) -> Date {
        self.week
    }

    fn day_start(&self, date: Date) -> Timestamp {
        date.to_zoned_datetime(self.zone.clone()).map_or_else(|_| Timestamp::UNIX_EPOCH, |z| z.timestamp())
    }

    /// Every occurrence of the week on screen, ordered by start.
    pub fn week_occurrences(&self) -> Vec<Occurrence> {
        let from = self.day_start(self.week);
        let to = self.day_start(self.week.checked_add(7.days()).unwrap_or(self.week));
        let mut list: Vec<Occurrence> =
            self.events.iter().flat_map(|event| event.occurrences(from, to, &self.zone)).collect();
        list.sort_by(|a, b| (!a.all_day, a.start, &a.title).cmp(&(!b.all_day, b.start, &b.title)));
        list
    }

    /// The calendars new events can go to.
    pub fn writable_calendars(&self) -> Vec<&Calendar> {
        self.calendars.iter().filter(|c| c.may_write()).collect()
    }

    /// Shows the cache again, for example after a sync elsewhere.
    pub fn reload_cached(&mut self, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        match core
            .cached_events(self.account.id)
            .and_then(|events| Ok((events, core.cached_calendars(self.account.id)?)))
        {
            Ok((events, calendars)) => {
                self.events = events;
                self.calendars = calendars;
            }
            Err(error) => self.error = Some(t_args(cx, "error-load", &[("details", &error.to_string())])),
        }
        cx.notify();
    }

    /// Fetches what changed on the server.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.sync_calendars(&account).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(_) => this.reload_cached(cx),
                    Err(error) => {
                        this.error = Some(t_args(cx, "error-load", &[("details", &error.to_string())]));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Moves the week on screen by `weeks`, or back to today with 0.
    pub fn go(&mut self, weeks: i64, cx: &mut Context<Self>) {
        self.week = if weeks == 0 {
            week_start(ZonedDateTime::now().with_time_zone(self.zone.clone()).date())
        } else {
            self.week.checked_add((weeks * 7).days()).unwrap_or(self.week)
        };
        cx.notify();
    }

    fn open_editor(&mut self, draft: EventDraft, event: Option<Event>, window: &mut Window, cx: &mut Context<Self>) {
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

    /// A new one-hour event: at the next full hour today, or at nine on the
    /// Monday of another week.
    pub fn new_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = ZonedDateTime::now().with_time_zone(self.zone.clone());
        let start = if week_start(now.date()) == self.week {
            let next = now.datetime().checked_add(1.hour()).unwrap_or(now.datetime());
            next.with().minute(0).second(0).subsec_nanosecond(0).build().unwrap_or(next)
        } else {
            self.week.to_datetime(Time::new(9, 0, 0, 0).unwrap_or_default())
        };
        let calendar_id = default_calendar(&self.calendars).map(|c| c.id.clone()).unwrap_or_default();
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
        self.open_editor(draft, None, window, cx);
    }

    /// Opens the form for an event (for a recurring one, the whole series).
    pub fn edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(event) = self.events.iter().find(|e| e.id == id).cloned() else { return };
        let draft = EventDraft::from_event(&event, &self.zone);
        self.open_editor(draft, Some(event), window, cx);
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
        let ids: Vec<String> = self.writable_calendars().iter().map(|c| c.id.clone()).collect();
        if let Some(editor) = &mut self.editor
            && !ids.is_empty()
        {
            let next = ids.iter().position(|id| *id == editor.calendar_id).map_or(0, |i| (i + 1) % ids.len());
            editor.calendar_id = ids[next].clone();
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
        self.busy = true;
        self.error = None;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.save_event(&account, existing.as_ref(), &draft).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(event) => {
                        this.editor = None;
                        if let Some(start) = event.local_start() {
                            this.week = week_start(start.date());
                        }
                        this.reload_cached(cx);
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
        let Some(id) = self.editor.as_ref().and_then(|e| e.event.as_ref()).map(|e| e.id.clone()) else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        self.confirm_delete = false;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run({
            let id = id.clone();
            async move { core.delete_event(&account, &id).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        this.events.retain(|e| e.id != id);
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
                .text_sm()
                .text_color(cx.theme().danger)
                .child(text)
                .into_any_element()
        })
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language();
        let last = self.week.checked_add(6.days()).unwrap_or(self.week);
        let range = format!("{} – {}", format_date(self.week, language), format_date(last, language));
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_4()
            .pt_4()
            .pb_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().text_xl().font_weight(FontWeight::BOLD).child(t(cx, "nav-calendar")))
                    .child(
                        div()
                            .id("calendar-range")
                            .role(Role::Heading)
                            .test_support()
                            .aria_label(SharedString::from(range.clone()))
                            .text_color(theme.muted_foreground)
                            .child(range),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("calendar-prev")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::ChevronLeft))
                            .tooltip(t(cx, "calendar-prev"))
                            .on_click(cx.listener(|this, _, _, cx| this.go(-1, cx))),
                    )
                    .child(
                        Button::new("calendar-today")
                            .outline()
                            .small()
                            .label(t(cx, "calendar-today"))
                            .on_click(cx.listener(|this, _, _, cx| this.go(0, cx))),
                    )
                    .child(
                        Button::new("calendar-next")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::ChevronRight))
                            .tooltip(t(cx, "calendar-next"))
                            .on_click(cx.listener(|this, _, _, cx| this.go(1, cx))),
                    )
                    .child(
                        Button::new("calendar-new")
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::Plus))
                            .label(t(cx, "calendar-new"))
                            .on_click(cx.listener(|this, _, window, cx| this.new_event(window, cx))),
                    ),
            )
    }

    fn render_week(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let today = ZonedDateTime::now().with_time_zone(self.zone.clone()).date();
        let occurrences = self.week_occurrences();
        let mut grid = div()
            .id("calendar-week")
            .role(Role::Grid)
            .test_support()
            .aria_label(t(cx, "nav-calendar"))
            .flex_1()
            .min_h_0()
            .flex();
        for (index, key) in WEEKDAYS.iter().enumerate() {
            let date = self.week.checked_add((index as i64).days()).unwrap_or(self.week);
            let (from, to) = (self.day_start(date), self.day_start(date.checked_add(1.day()).unwrap_or(date)));
            let is_today = date == today;
            let day_label = format!("{} {}", t(cx, key), date.day());
            let mut column = div()
                .id(SharedString::from(format!("calendar-day-{date}")))
                .role(Role::List)
                .test_support()
                .aria_label(SharedString::from(day_label.clone()))
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .gap_1()
                .p_1()
                .when(index > 0, |el| el.border_l_1())
                .border_color(theme.border)
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_1()
                        .px_1()
                        .pb_1()
                        .text_sm()
                        .child(div().text_color(theme.muted_foreground).child(t(cx, key)))
                        .child(
                            div()
                                .px_1p5()
                                .rounded_full()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(is_today, |el| el.bg(theme.primary).text_color(theme.primary_foreground))
                                .child(date.day().to_string()),
                        ),
                );
            for occurrence in occurrences.iter().filter(|o| o.start < to && (o.end > from || o.start >= from)) {
                let id = occurrence.event_id.clone();
                let time = if occurrence.all_day {
                    t(cx, "calendar-all-day").to_string()
                } else if occurrence.start < from {
                    t(cx, "calendar-continues").to_string()
                } else {
                    occurrence.start.to_zoned_datetime(self.zone.clone()).strftime("%H:%M").to_string()
                };
                let title = if occurrence.title.is_empty() {
                    t(cx, "calendar-no-title").to_string()
                } else {
                    occurrence.title.clone()
                };
                let label = format!("{time} {title}");
                column = column.child(
                    div()
                        .id(SharedString::from(format!("calendar-event-{}-{date}", occurrence.event_id)))
                        .pressable(cx)
                        .role(Role::ListItem)
                        .test_support()
                        .aria_label(SharedString::from(label))
                        .flex()
                        .flex_col()
                        .px_1p5()
                        .py_1()
                        .rounded_md()
                        .border_l_2()
                        .border_color(theme.primary)
                        .when(occurrence.all_day, |el| el.bg(theme.primary).text_color(theme.primary_foreground))
                        .when(!occurrence.all_day, |el| el.bg(theme.secondary).hover(|el| el.bg(theme.list_hover)))
                        .cursor_pointer()
                        .text_xs()
                        .when(!occurrence.all_day, |el| {
                            el.child(div().text_color(theme.muted_foreground).child(time.clone()))
                        })
                        .child(div().font_weight(FontWeight::MEDIUM).truncate().child(title))
                        .children(
                            (!occurrence.location.is_empty())
                                .then(|| div().truncate().opacity(0.8).child(occurrence.location.clone())),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| this.edit(&id, window, cx))),
                );
            }
            grid = grid.child(column);
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.render_error(cx))
            .when(self.loading && self.events.is_empty(), |el| {
                el.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(t(cx, "calendar-loading")))
            })
            .child(grid)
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
        let calendars = self.writable_calendars();
        let calendar_name =
            calendars.iter().find(|c| c.id == editor.calendar_id).map(|c| c.name.clone()).unwrap_or_default();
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
        let delete = editor.event.is_some().then(|| {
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
        div()
            .id("calendar-editor")
            .role(Role::Form)
            .test_support()
            .aria_label(title.clone())
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .px_8()
                    .py_6()
                    .max_w(px(720.))
                    .child(div().text_2xl().font_weight(FontWeight::BOLD).child(title))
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
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("calendar-save")
                                    .primary()
                                    .label(t(cx, if self.busy { "contacts-saving" } else { "settings-save" }))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                            )
                            .child(
                                Button::new("calendar-cancel")
                                    .ghost()
                                    .label(t(cx, "add-account-cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx))),
                            ),
                    )
                    .children(delete),
            )
            .into_any_element()
    }
}

impl Render for CalendarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.editor {
            Some(editor) => self.render_editor(editor, cx),
            None => self.render_week(cx),
        };
        div()
            .id("calendar")
            .size_full()
            .flex()
            .flex_col()
            .when(self.editor.is_none(), |el| el.child(self.render_header(cx)))
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weeks_start_on_monday() {
        let thursday = Date::new(2026, 12, 24).unwrap();
        assert_eq!(week_start(thursday), Date::new(2026, 12, 21).unwrap());
        let monday = Date::new(2026, 12, 21).unwrap();
        assert_eq!(week_start(monday), monday);
        let sunday = Date::new(2027, 1, 3).unwrap();
        assert_eq!(week_start(sunday), Date::new(2026, 12, 28).unwrap());
    }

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
    fn reads_times() {
        assert_eq!(parse_time("9"), Some(Time::new(9, 0, 0, 0).unwrap()));
        assert_eq!(parse_time("09:30"), Some(Time::new(9, 30, 0, 0).unwrap()));
        assert_eq!(parse_time("14.45"), Some(Time::new(14, 45, 0, 0).unwrap()));
        assert_eq!(parse_time("25:00"), None);
        assert_eq!(parse_time("abends"), None);
    }
}
