//! Printing the calendar on screen, or the event that is open.
//!
//! Paper cannot be scrolled or clicked: weeks and months list every event
//! of a day one below the other, instead of placing them by the hour or
//! ending with "+N more".

use kastell_core::html::{InlineImages, RemoteCopies};
use kastell_core::print::{self, Appointment, Body, Day, Entry, Month, Page};

use super::*;
use crate::printing;

impl CalendarView {
    /// Prints the day, week, month or year on screen. While an event is
    /// open, prints that, as its form holds it.
    pub fn print(&mut self, cx: &mut Context<Self>) {
        let page = match &self.editor {
            Some(editor) => match self.printed_event(editor, cx) {
                Ok(page) => page,
                Err(error) => {
                    self.error = Some(t(cx, error.key()));
                    cx.notify();
                    return;
                }
            },
            None => self.printed_view(cx),
        };
        printing::print(page, cx);
    }

    fn printed_view(&self, cx: &App) -> Page {
        let (first, end) = (self.mode.start(self.focus), self.mode.end(self.focus));
        let landscape = self.mode != CalendarMode::Day;
        let mut frame = printing::frame(self.range_label(cx), landscape, cx);
        let weekdays: Vec<String> = WEEKDAYS.iter().map(|key| t(cx, key).to_string()).collect();
        match self.mode {
            CalendarMode::Day => {
                let list = self.occurrences_between(first, end);
                let appointments: Vec<Appointment> =
                    list.iter().map(|occurrence| self.appointment(occurrence, first, true, cx)).collect();
                print::agenda(&frame, &appointments, &t(cx, "calendar-agenda-empty"))
            }
            CalendarMode::Week => {
                let number = t_args(cx, "calendar-week-number", &[("number", &week_number(first).to_string())]);
                frame.heading = format!("{} ({number})", frame.heading);
                print::weeks(&frame, &weekdays, &[self.printed_days(first, end, None, cx)])
            }
            CalendarMode::Month => {
                let weeks: Vec<Vec<Day>> = month_weeks(first)
                    .into_iter()
                    .map(|week| {
                        let end = week[6].tomorrow().unwrap_or(week[6]);
                        self.printed_days(week[0], end, Some(first.month()), cx)
                    })
                    .collect();
                print::weeks(&frame, &weekdays, &weeks)
            }
            CalendarMode::Year => {
                let busy = self.events_per_day(first, end);
                let months: Vec<Month> = (1..=12i8)
                    .filter_map(|month| Date::new(first.year(), month, 1).ok())
                    .map(|date| Month {
                        name: t(cx, &month_key(date.month())).to_string(),
                        weeks: month_weeks(date)
                            .into_iter()
                            .map(|week| {
                                let day = |day: Date| {
                                    (day.month() == date.month()).then(|| (day.day(), busy.contains_key(&day)))
                                };
                                week.into_iter().map(day).collect()
                            })
                            .collect(),
                    })
                    .collect();
                print::year(&frame, &weekdays, &months)
            }
        }
    }

    /// The days from `first` to before `end`. Those outside `month`, if one
    /// is given, are marked.
    fn printed_days(&self, first: Date, end: Date, month: Option<i8>, cx: &App) -> Vec<Day> {
        let list = self.occurrences_between(first, end);
        first
            .series(1.day())
            .take_while(|date| *date < end)
            .map(|date| Day {
                label: date.day().to_string(),
                appointments: self
                    .on_day(&list, date)
                    .into_iter()
                    .map(|occurrence| self.appointment(occurrence, date, false, cx))
                    .map(|appointment| match month {
                        // Little room: the time and the title have to do.
                        Some(_) => Appointment { location: String::new(), ..appointment },
                        None => appointment,
                    })
                    .collect(),
                outside: month.is_some_and(|month| date.month() != month),
            })
            .collect()
    }

    fn appointment(&self, occurrence: &Shown, date: Date, details: bool, cx: &App) -> Appointment {
        let (owner, _) = split_key(&occurrence.key);
        let source = self.source(occurrence.account);
        let calendar = source.and_then(|s| s.calendar(&owned_key(owner, &occurrence.calendar_id)));
        let mut more = Vec::new();
        if details {
            more.extend(calendar.map(|calendar| calendar.name.clone()));
            let event = source.and_then(|s| s.events.iter().find(|e| owned_key(&e.owner, &e.id) == occurrence.key));
            more.extend(event.map(|event| event.description_text().trim().to_owned()));
        }
        Appointment {
            time: self.time_range(occurrence, date, cx),
            title: Self::title_of(occurrence, cx),
            location: occurrence.location.clone(),
            color: calendar.and_then(|calendar| calendar.color.clone()).unwrap_or_default(),
            details: more,
        }
    }

    /// When an event takes place on a day: "Ganztägig", "10:00–11:30", or
    /// "22:00–…" and "…–02:00" where it goes over midnight.
    fn time_range(&self, occurrence: &Shown, date: Date, cx: &App) -> String {
        if occurrence.all_day {
            return t(cx, "calendar-all-day").to_string();
        }
        let (from, to) = (self.day_start(date), self.day_start(date.tomorrow().unwrap_or(date)));
        let time = |at: Timestamp| at.to_zoned_datetime(self.zone.clone()).strftime("%H:%M").to_string();
        let start = if occurrence.start < from { "…".to_owned() } else { time(occurrence.start) };
        match occurrence.end {
            end if end == occurrence.start => start,
            end if end > to && occurrence.start < from => t(cx, "calendar-continues").to_string(),
            end if end > to => format!("{start}–…"),
            end => format!("{start}–{}", time(end)),
        }
    }

    /// The open event as its form holds it.
    fn printed_event(&self, editor: &Editor, cx: &App) -> Result<Page, FormError> {
        let draft = editor.draft(self.today().year(), cx)?;
        let calendar =
            self.source(editor.account).and_then(|s| s.calendar(&owned_key(&editor.owner, &editor.calendar_id)));
        let mut rows = vec![("invitation-when", self.event_time(&draft, cx))];
        if draft.repeat != Repeat::Never {
            rows.push(("calendar-repeat", t(cx, repeat_key(draft.repeat)).to_string()));
        }
        rows.push(("calendar-location", draft.location.trim().to_owned()));
        rows.push(("calendar-calendar", calendar.map(|c| c.name.clone()).unwrap_or_default()));
        rows.retain(|(_, value)| !value.is_empty());
        // The description may come from whoever sent an invitation. Its
        // images stay away, as in the form.
        let body = match draft.html_description() {
            Some(html) => Some(Body::html(html, &InlineImages::default(), RemoteCopies::new())),
            None if draft.description.trim().is_empty() => None,
            None => Some(Body::text(draft.description.trim())),
        };
        let mut frame = printing::frame(draft.title.trim(), false, cx);
        frame.heading.clear();
        let entry = Entry {
            title: draft.title.trim().to_owned(),
            rows: rows.into_iter().map(|(key, value)| (t(cx, key).to_string(), value)).collect(),
            body,
            ..Entry::default()
        };
        Ok(print::entries(&frame, &[entry]))
    }

    /// "24.12.2026, 10:00–11:00", in the time zone of the event, which is
    /// named if it is not the one of the calendar.
    fn event_time(&self, draft: &EventDraft, cx: &App) -> String {
        let language = cx.global::<I18n>().language();
        let date = |at: DateTime| format_date(at.date(), language);
        let same_day = draft.start.date() == draft.end.date();
        if draft.all_day {
            return if same_day { date(draft.start) } else { format!("{} – {}", date(draft.start), date(draft.end)) };
        }
        let time = |at: DateTime| at.strftime("%H:%M").to_string();
        let mut text = if same_day {
            format!("{}, {}–{}", date(draft.start), time(draft.start), time(draft.end))
        } else {
            format!("{}, {} – {}, {}", date(draft.start), time(draft.start), date(draft.end), time(draft.end))
        };
        if let Some(zone) = draft.time_zone.as_deref().filter(|zone| self.zone.iana_name() != Some(*zone)) {
            text.push_str(&format!(" ({zone})"));
        }
        text
    }
}
