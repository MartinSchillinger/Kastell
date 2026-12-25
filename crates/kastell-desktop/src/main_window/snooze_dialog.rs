//! The dialog that asks until when conversations are snoozed: some times to
//! choose from, or a date and time of the user's own.

use gpui_kit::component::input::InputEvent;
use jiff::{civil::DateTime, tz::TimeZone};
use kastell_core::service::{SnoozeSuggestion, snooze_suggestions};

use super::snoozing::Conversations;
use super::*;
use crate::calendar_view::parse_time;
use crate::format::{self, format_date, parse_date};
use crate::i18n::I18n;

pub(super) struct SnoozeDialog {
    conversations: Conversations,
    /// They are snoozed already, and get another time.
    snoozed: bool,
    suggestions: Vec<(SnoozeSuggestion, DateTime)>,
    date: Entity<InputState>,
    time: Entity<InputState>,
    /// What is wrong with the date or time.
    error: Option<SharedString>,
    /// The first suggestion.
    first: FocusHandle,
    _enter: [Subscription; 2],
}

/// What the clock shows now.
fn local_now(cx: &App) -> DateTime {
    crate::clock::now(cx).to_zoned_datetime(TimeZone::system()).datetime()
}

fn suggestion_key(suggestion: SnoozeSuggestion) -> &'static str {
    match suggestion {
        SnoozeSuggestion::ThisEvening => "snooze-this-evening",
        SnoozeSuggestion::Tomorrow => "snooze-tomorrow",
        SnoozeSuggestion::Weekend => "snooze-weekend",
        SnoozeSuggestion::NextWeek => "snooze-next-week",
    }
}

/// Why a typed date and time is refused, as a translation key.
#[derive(Debug, PartialEq, Eq)]
struct Refused(&'static str);

/// Reads a date and time of the future. A date without a year that is over
/// this year means the next one.
fn read_time(date: &str, time: &str, language: &str, now: DateTime) -> Result<DateTime, Refused> {
    let incomplete = Refused("calendar-error-date");
    let Some(time) = parse_time(time) else { return Err(incomplete) };
    let at = |year: i16| Some(parse_date(date, language, year)?.to_datetime(time));
    let Some(first) = at(now.year()) else { return Err(incomplete) };
    let next = || at(now.year() + 1).filter(|at| *at > now);
    if first > now { Ok(first) } else { next().ok_or(Refused("snooze-error-past")) }
}

impl MainWindow {
    /// Asks until when the conversations of the mail list are snoozed.
    pub(super) fn open_snooze_dialog(&mut self, threads: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let Some((view, _)) = &self.mail_view else { return };
        let view = view.read(cx);
        if threads.is_empty() {
            return;
        }
        if !view.can_snooze(threads) {
            toast::info(t(cx, "snooze-only-inbox"), cx);
            return;
        }
        let (conversations, until) = (view.conversations(threads), view.snoozed_until(threads));
        let now = local_now(cx);
        let suggestions = snooze_suggestions(now);
        let tomorrow = suggestions.iter().find(|(suggestion, _)| *suggestion == SnoozeSuggestion::Tomorrow);
        let filled = until.or(tomorrow.map(|(_, at)| *at)).unwrap_or(now);
        let date = format_date(filled.date(), cx.global::<I18n>().language());
        let mut input = |value: String| cx.new(|cx| InputState::new(window, cx).default_value(value));
        let (date, time) = (input(date), input(filled.strftime("%H:%M").to_string()));
        let _enter = [&date, &time].map(|input| {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.snooze_until_typed(window, cx);
                }
            })
        });
        let first = cx.focus_handle();
        // After the menu or the palette, which hand the focus back when they
        // close.
        window.defer(cx, {
            let first = first.clone();
            move |window, cx| window.focus(&first, cx)
        });
        self.snooze_dialog = Some(SnoozeDialog {
            conversations,
            snoozed: until.is_some(),
            suggestions,
            date,
            time,
            error: None,
            first,
            _enter,
        });
        cx.notify();
    }

    /// The shortcut: the chosen conversations, or the open one.
    pub(super) fn snooze_by_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.mail_in_front(cx) {
            Some(view) => {
                let threads = view.read(cx).command_targets();
                self.open_snooze_dialog(&threads, window, cx);
            }
            None => cx.propagate(),
        }
    }

    pub fn has_snooze_dialog(&self) -> bool {
        self.snooze_dialog.is_some()
    }

    pub(super) fn close_snooze_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.take_snooze_dialog(window, cx);
    }

    fn take_snooze_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Conversations> {
        let dialog = self.snooze_dialog.take()?;
        window.focus(&self.focus_handle, cx);
        cx.notify();
        Some(dialog.conversations)
    }

    fn snooze_until(&mut self, until: DateTime, window: &mut Window, cx: &mut Context<Self>) {
        // The dialog may have been open for a while.
        if until <= local_now(cx) {
            let error = t(cx, "snooze-error-past");
            if let Some(dialog) = &mut self.snooze_dialog {
                dialog.error = Some(error);
            }
            cx.notify();
        } else if let Some(conversations) = self.take_snooze_dialog(window, cx) {
            self.snooze(conversations, until, cx);
        }
    }

    /// Takes the date and time from the fields.
    pub(super) fn snooze_until_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &self.snooze_dialog else { return };
        let (date, time) = (dialog.date.read(cx).value(), dialog.time.read(cx).value());
        match read_time(&date, &time, cx.global::<I18n>().language(), local_now(cx)) {
            Ok(until) => self.snooze_until(until, window, cx),
            Err(Refused(key)) => {
                let error = t(cx, key);
                if let Some(dialog) = &mut self.snooze_dialog {
                    dialog.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn render_snooze_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.snooze_dialog.as_ref()?;
        let theme = cx.theme().clone();
        let title = t(cx, if dialog.snoozed { "snooze-change-title" } else { "snooze-title" });
        let suggestions = dialog.suggestions.iter().enumerate().map(|(index, (suggestion, at))| {
            let (key, at) = (suggestion_key(*suggestion), *at);
            let (name, when) = (t(cx, key), format::weekday_and_time(at, cx.global::<I18n>()));
            Button::new(key)
                .outline()
                .w_full()
                .when(index == 0, |button| button.track_focus(&dialog.first))
                .accessibility_label(SharedString::from(format!("{name}, {when}")))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_between()
                        .gap_4()
                        .child(name)
                        .child(div().text_color(theme.muted_foreground).child(when)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.snooze_until(at, window, cx)))
                .access_key(t(cx, key))
        });
        let suggestions: Vec<_> = suggestions.collect();
        let field = |id: &'static str, key: &str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, key)))
                .child(Input::new(input).id(id).aria_label(t(cx, key)).access_field(t(cx, key)))
        };
        let own = div()
            .flex()
            .items_end()
            .gap_3()
            .child(field("snooze-date", "snooze-date", &dialog.date).flex_1().min_w_0())
            .child(field("snooze-time", "calendar-time", &dialog.time).w(sized(110.)))
            .child(
                Button::new("snooze-own")
                    .primary()
                    .label(t(cx, if dialog.snoozed { "settings-save" } else { "snooze-confirm" }))
                    .on_click(cx.listener(|this, _, window, cx| this.snooze_until_typed(window, cx)))
                    .access_key(t(cx, if dialog.snoozed { "settings-save" } else { "snooze-confirm" })),
            );
        let error = dialog.error.clone().map(|error| {
            div()
                .id("snooze-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(error.clone())
                .text_sm()
                .text_color(theme.danger)
                .child(error)
        });
        let hint = t(cx, "snooze-hint");
        let hint = div()
            .id("snooze-hint")
            .role(Role::Paragraph)
            .test_support()
            .aria_label(hint.clone())
            .text_smallest(cx)
            .text_color(theme.muted_foreground)
            .child(hint);
        let now = dialog.snoozed.then(|| {
            Button::new("snooze-return-now")
                .outline()
                .label(t(cx, "snooze-return-now"))
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(conversations) = this.take_snooze_dialog(window, cx) {
                        this.return_now(conversations, cx);
                    }
                }))
                .access_key(t(cx, "snooze-return-now"))
        });
        let cancel = Button::new("snooze-cancel")
            .ghost()
            .label(t(cx, "add-account-cancel"))
            .on_click(cx.listener(|this, _, window, cx| this.close_snooze_dialog(window, cx)))
            .access_key(t(cx, "add-account-cancel"));
        Some(
            crate::modal::backdrop(cx)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_snooze_dialog(window, cx)),
                )
                .child(
                    div()
                        .id("snooze-dialog")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(title.clone())
                        .w(sized(460.))
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .p_6()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // Escape closes the dialog, but the conversations stay
                        // chosen.
                        .on_action(cx.listener(|this, _: &commands::ClearSelection, window, cx| {
                            this.close_snooze_dialog(window, cx);
                        }))
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(div().flex().flex_col().gap_2().children(suggestions))
                        .child(own)
                        .children(error)
                        .child(hint)
                        .child(div().flex().justify_end().gap_2().child(cancel).children(now)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_time_has_to_be_in_the_future() {
        let now: DateTime = "2026-12-25T10:00".parse().unwrap();
        let read = |date: &str, time: &str| read_time(date, time, "de", now).map(|at| at.to_string());
        let at = |text: &str| Ok(format!("{text}:00"));
        assert_eq!(read("25.12.2026", "10:01"), at("2026-12-25T10:01"));
        assert_eq!(read("2.1.", "8"), at("2027-01-02T08:00"), "next January");
        assert_eq!(read("25.12.", "9:00"), at("2027-12-25T09:00"));
        for past in ["25.12.2026", "24.12.26", "2025-01-01"] {
            assert_eq!(read(past, "10:00"), Err(Refused("snooze-error-past")), "{past}");
        }
        for (date, time) in [("", "10:00"), ("30.2.2027", "10:00"), ("25.12.2027", ""), ("25.12.2027", "25:00")] {
            assert_eq!(read(date, time), Err(Refused("calendar-error-date")), "{date} {time}");
        }
    }
}
