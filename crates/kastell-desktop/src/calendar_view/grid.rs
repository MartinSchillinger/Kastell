//! The day, week, month, year and agenda views.
//!
//! All of them draw from the occurrences the calendar view has loaded for the
//! shown time. Repeating events are already expanded there, and times are in
//! the user's time zone.

use super::*;
use crate::text_size::{sized, text_size};

impl CalendarView {
    /// The time an occurrence shows on a day: "Ganztägig", "Fortsetzung"
    /// or its start.
    pub(super) fn time_label(&self, occurrence: &Shown, date: Date, cx: &App) -> String {
        if occurrence.all_day {
            t(cx, "calendar-all-day").to_string()
        } else if occurrence.start < self.day_start(date) {
            t(cx, "calendar-continues").to_string()
        } else {
            occurrence.start.to_zoned_datetime(self.zone.clone()).strftime("%H:%M").to_string()
        }
    }

    pub(super) fn title_of(occurrence: &Shown, cx: &App) -> String {
        if occurrence.title.is_empty() { t(cx, "calendar-no-title").to_string() } else { occurrence.title.clone() }
    }

    /// One event as a small entry of a day: in the all-day row, the month
    /// view and a short list.
    pub(super) fn render_chip(&self, occurrence: &Shown, date: Date, cx: &mut Context<Self>) -> AnyElement {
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
            .text_smallest(cx)
            .when(!occurrence.all_day, |el| el.child(div().flex_none().opacity(0.8).child(time)))
            .child(div().font_weight(FontWeight::MEDIUM).truncate().child(title))
            .on_click(cx.listener(move |this, _, window, cx| this.edit(account, &id, window, cx)))
            .access_number(event_element_id(occurrence.account, &occurrence.key, date))
            .into_any_element()
    }

    /// One timed event as a block in the hour grid of a day.
    pub(super) fn render_block(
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
        // The text stays as it is at "small" while the hours get lower, so
        // the same event has room for less.
        let scale = text_size(cx).scale().min(1.);
        let minutes = ((bottom - top) as f32).max(20. / scale);
        let height = minutes * HOUR_HEIGHT / 60.;
        // Only whole lines: time and title share one if there is no room for
        // two, and the location needs a third. Short events set them closer.
        let room = minutes * scale;
        let one_line = room < 45.;
        let tight = room < 55.;
        let location = (room >= 80. && !occurrence.location.is_empty()).then(|| occurrence.location.clone());
        let time = self.time_label(occurrence, date, cx);
        let title = Self::title_of(occurrence, cx);
        let width = 1. / columns as f32;
        let color = occurrence.color.unwrap_or(theme.primary);
        let element_id = event_element_id(occurrence.account, &occurrence.key, date);
        let number_id = element_id.clone();
        div()
            .id(element_id.clone())
            .pressable(cx)
            .role(Role::ListItem)
            .test_support()
            .aria_label(SharedString::from(format!("{time} {title}")))
            .absolute()
            .top(sized(top as f32 * HOUR_HEIGHT / 60.))
            .h(sized(height))
            .left(relative(column as f32 * width))
            .w(relative(width))
            .px_0p5()
            .map(|el| if one_line { el.py(px(1.)) } else { el.py_0p5() })
            .child(
                div()
                    .size_full()
                    .flex()
                    .when(one_line, |el| el.items_center().gap_1().line_height(relative(1.2)))
                    .when(!one_line, |el| el.flex_col())
                    .when(!one_line && tight, |el| el.line_height(relative(1.3)))
                    .when(!tight, |el| el.py_0p5())
                    .overflow_hidden()
                    .px_1p5()
                    .rounded_md()
                    .border_l_2()
                    .border_color(color)
                    .bg(theme.background.blend(color.opacity(0.15)))
                    .hover(|el| el.bg(theme.background.blend(color.opacity(0.35))))
                    .cursor_pointer()
                    .text_smallest(cx)
                    .child(div().flex_none().whitespace_nowrap().text_color(theme.muted_foreground).child(time))
                    .child(
                        div()
                            .id(SharedString::from(format!("{element_id}-title")))
                            .role(Role::Label)
                            .test_support()
                            .font_weight(FontWeight::MEDIUM)
                            .map(|el| if one_line { el.min_w_0() } else { el.flex_none() })
                            .truncate()
                            .child(title),
                    )
                    .children(location.map(|location| div().flex_none().truncate().opacity(0.8).child(location))),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.edit(account, &id, window, cx)))
            .access_number(number_id)
            .into_any_element()
    }

    /// Start and end of an occurrence in minutes after midnight of `date`,
    /// cut to the day.
    pub(super) fn minutes_on_day(&self, occurrence: &Shown, date: Date) -> (i32, i32) {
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
    pub(super) fn render_hours(&self, days: Vec<Date>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let today = self.today();
        let first = days[0];
        let end = days[days.len() - 1].tomorrow().unwrap_or(first);
        let occurrences = self.occurrences_between(first, end);
        let multiple = days.len() > 1;

        let mut heads =
            div().flex().border_b_1().border_color(theme.border).child(div().flex_none().w(sized(HOURS_WIDTH)));
        let mut all_day = div().flex().border_b_1().border_color(theme.border).child(
            div()
                .flex_none()
                .w(sized(HOURS_WIDTH))
                .px_1()
                .py_1()
                .text_smallest(cx)
                .text_color(theme.muted_foreground)
                .whitespace_nowrap()
                .child(t(cx, "calendar-all-day")),
        );
        let mut columns = div().flex_1().flex().relative().h(sized(24. * HOUR_HEIGHT));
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
                    .access_key(t(cx, weekday))
                    .minor()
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
                .min_h(sized(24.))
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
                        .top(sized(f32::from(hour) * HOUR_HEIGHT))
                        .h(sized(HOUR_HEIGHT))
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
                column = column.child(
                    div().absolute().top(sized(minutes * HOUR_HEIGHT / 60.)).w_full().h(px(2.)).bg(theme.danger),
                );
            }
            columns = columns.child(column);
        }

        let mut hours = div().flex_none().w(sized(HOURS_WIDTH)).relative().h(sized(24. * HOUR_HEIGHT));
        for hour in 1..24 {
            hours = hours.child(
                div()
                    .absolute()
                    .top(sized(hour as f32 * HOUR_HEIGHT - 8.))
                    .right(sized(6.))
                    .text_smallest(cx)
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
    pub(super) fn render_month(&self, cx: &mut Context<Self>) -> AnyElement {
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
                    .text_smallest(cx)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(t(cx, key).to_uppercase()),
            );
        }
        let mut grid = div().flex_1().min_h_0().flex().flex_col();
        for week in &weeks {
            let mut row = div().flex_1().min_h(sized(84.)).flex().border_b_1().border_color(theme.border);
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
                                .size(sized(26.))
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
                            .text_smallest(cx)
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|el| el.text_color(theme.foreground))
                            .child(text)
                            .on_click(cx.listener(move |this, _, _, cx| this.open(CalendarMode::Day, date, cx)))
                            .access_number(format!("calendar-more-{date}")),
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

    /// How many events each day from `first` to before `end` has.
    pub(super) fn events_per_day(&self, first: Date, end: Date) -> HashMap<Date, usize> {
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
        busy
    }

    /// The year view: twelve small months; days with events are marked.
    pub(super) fn render_year(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let today = self.today();
        let first = self.focus.first_of_year();
        let busy = self.events_per_day(first, first.checked_add(1.year()).unwrap_or(first));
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
                    .on_click(cx.listener(move |this, _, _, cx| this.open(CalendarMode::Month, date, cx)))
                    .access_key(t(cx, &month_key(month)))
                    .minor(),
            );
            let mut heads = div().flex();
            for key in WEEKDAYS {
                heads = heads.child(
                    div()
                        .w(sized(26.))
                        .text_center()
                        .text_smallest(cx)
                        .text_color(theme.muted_foreground)
                        .child(t(cx, key)),
                );
            }
            table = table.child(heads);
            for week in month_weeks(date) {
                let mut row = div().flex();
                for day in week {
                    if day.month() != month {
                        row = row.child(div().w(sized(26.)).h(sized(24.)));
                        continue;
                    }
                    let count = busy.get(&day).copied().unwrap_or_default();
                    let is_today = day == today;
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("calendar-year-day-{day}")))
                            .w(sized(26.))
                            .h(sized(24.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_smallest(cx)
                            .when(is_today, |el| el.bg(theme.primary).text_color(theme.primary_foreground))
                            .when(!is_today, |el| el.hover(|el| el.bg(theme.list_hover)))
                            .when(count > 0, |el| el.font_weight(FontWeight::BOLD))
                            .child(day.day().to_string())
                            .child(div().size(sized(4.)).rounded_full().when(count > 0, |el| {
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

    /// How long an occurrence takes: "45 Min", "2 Std", "1 Std 30 Min".
    pub(super) fn duration_label(occurrence: &Shown, cx: &App) -> String {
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
    pub(super) fn render_agenda(&self, cx: &mut Context<Self>) -> AnyElement {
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
                .map(Event::description_text)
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
                            .child(div().flex_none().size(sized(10.)).rounded_full().bg(color))
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(title)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .text_smallest(cx)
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
                                    .id(SharedString::from(format!("calendar-agenda-{index}-calendar")))
                                    .role(Role::Label)
                                    .test_support()
                                    .min_w_0()
                                    .truncate()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(color.opacity(0.45))
                                    .bg(color.opacity(0.14))
                                    .text_smallest(cx)
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(tag),
                            ),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.edit(account, &id, window, cx)))
                    .access_number(format!("calendar-agenda-{index}")),
            );
        }
        div()
            .id("calendar-agenda")
            .role(Role::Complementary)
            .test_support()
            .aria_label(t_args(cx, "calendar-agenda-of", &[("date", &heading)]))
            .flex_none()
            .w(sized(320.))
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
                                    .text_smallest(cx)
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
                            .on_click(cx.listener(move |this, _, _, cx| this.open(CalendarMode::Day, date, cx)))
                            .access_key(t(cx, "calendar-agenda-open-day")),
                    ),
            )
            .child(div().id("calendar-agenda-list").flex_1().min_h_0().overflow_y_scroll().child(cards))
            .into_any_element()
    }

    /// The view the user chose; the month and the year have the agenda beside
    /// them.
    pub(super) fn render_calendar(&self, cx: &mut Context<Self>) -> AnyElement {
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
}
