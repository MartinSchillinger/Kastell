//! Creating and editing events.

use super::*;
use crate::state::CoreTask;
use crate::text_size::{sized, sized_px};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};

/// How strongly the calendar's colour shows through a tinted editor.
const TINT: f32 = 0.18;

/// A calendar in the editor's dropdown.
struct CalendarEntry {
    /// The account's address, above its first calendar.
    header: Option<String>,
    account: AccountId,
    owner: String,
    id: String,
    name: SharedString,
    color: Hsla,
    chosen: bool,
}

impl Editor {
    fn typed(&self, cx: &App) -> Typed {
        let inputs = [&self.title, &self.start_date, &self.start_time, &self.end_date, &self.end_time, &self.location];
        let mut fields: Vec<String> = inputs.map(|input| input.read(cx).value().to_string()).into();
        fields.push(self.description.read(cx).html());
        Typed {
            fields,
            all_day: self.all_day,
            repeat: self.repeat,
            calendar: (Some(self.account), self.owner.clone(), self.calendar_id.clone()),
        }
    }

    /// Whether the user changed anything in the form.
    pub fn is_changed(&self, cx: &App) -> bool {
        self.typed(cx) != self.opened
    }
}

impl CalendarView {
    pub(super) fn open_editor(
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
        let original_description = (draft.description.clone(), draft.description_html.clone());
        let plain_hint = self.plain_description_hint(account);
        let description = cx.new(|cx| {
            let mut editor =
                crate::rich_text::RichTextEditor::new("calendar-description", "calendar-description", window, cx);
            editor.set_plain_only(plain_hint, cx);
            match &original_description {
                (_, Some(html)) => editor.set_html(html, cx),
                (text, None) => editor.set_text(text, cx),
            }
            editor
        });
        window.focus(&title.focus_handle(cx), cx);
        let mut editor = Editor {
            event,
            account,
            owner,
            from: account,
            title,
            start_date,
            start_time,
            end_date,
            end_time,
            location,
            description,
            original_description,
            all_day: draft.all_day,
            repeat: draft.repeat,
            calendar_id: draft.calendar_id,
            time_zone: draft.time_zone,
            opened: Typed::default(),
        };
        editor.opened = editor.typed(cx);
        self.editor = Some(editor);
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
            description_html: None,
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

    /// Shows the day of an event and opens the event. Returns whether it is
    /// there.
    pub fn show_event(
        &mut self,
        account: AccountId,
        key: &str,
        date: Date,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.focus = date;
        self.edit(account, key, window, cx);
        cx.notify();
        self.editor.is_some()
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

    /// Puts the event in the calendar chosen in the dropdown, which may
    /// belong to another account: saving moves it there.
    pub fn choose_calendar(&mut self, account: AccountId, owner: String, id: String, cx: &mut Context<Self>) {
        let writable =
            self.writable_calendars(None).iter().any(|(a, c)| *a == account && c.owner == owner && c.id == id);
        let hint = self.plain_description_hint(account);
        if let Some(editor) = &mut self.editor
            && writable
        {
            (editor.account, editor.owner, editor.calendar_id) = (account, owner, id);
            editor.description.update(cx, |description, cx| description.set_plain_only(hint, cx));
            cx.notify();
        }
    }

    /// Why an account's event descriptions can only be plain text, if they
    /// can, as a translation key: CalDAV keeps no formatting.
    fn plain_description_hint(&self, account: AccountId) -> Option<&'static str> {
        let source = self.sources.iter().find(|s| s.account.id == account)?;
        (!source.account.html_event_descriptions()).then_some("rich-plain-caldav")
    }

    /// Whether the event is in a calendar the user may only read.
    pub(super) fn is_read_only(&self, editor: &Editor) -> bool {
        self.source(editor.account)
            .and_then(|s| s.calendar(&owned_key(&editor.owner, &editor.calendar_id)))
            .is_some_and(|c| !c.may_write())
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        if self.busy || self.is_read_only(editor) {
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
        if let Some(event) = existing.clone().filter(|e| editor.from != editor.account || e.owner != owner) {
            let Some(from) = self.source(editor.from).map(|s| s.account.clone()) else { return };
            self.move_edited(from, event, account, owner, draft, cx);
            return;
        }
        self.busy = true;
        self.error = None;
        let account_id = account.id;
        cx.core_task(
            move |core| async move { core.save_event_in(&account, &owner, existing.as_ref(), &draft).await },
            move |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(event) => {
                        this.editor = None;
                        if let Some(start) = event.local_start() {
                            this.focus = start.date();
                        }
                        this.reload_account(account_id, cx);
                        toast::success(t(cx, "toast-saved"), cx);
                    }
                    Err(error) => {
                        this.take_current(account_id, &error, cx);
                        toast::failed("calendar-error-save", &error, cx);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// After a change was refused because the event had changed on another
    /// device: shows the current version in the calendar and puts it under
    /// the open form. What is typed there stays, and saving again is then a
    /// decision to replace that version.
    fn take_current(&mut self, account: AccountId, error: &kastell_core::Error, cx: &mut Context<Self>) {
        if !matches!(error, kastell_core::Error::ChangedElsewhere) {
            return;
        }
        self.reload_account(account, cx);
        let Some(edited) = self.editor.as_ref().filter(|e| e.from == account).and_then(|e| e.event.clone()) else {
            return;
        };
        let current = self
            .source(account)
            .and_then(|s| s.events.iter().find(|e| e.owner == edited.owner && e.id == edited.id))
            .cloned();
        if let Some(editor) = &mut self.editor {
            editor.event = current;
        }
    }

    /// Saves the event into a calendar of another account or owner: it is
    /// created there and deleted where it was.
    fn move_edited(
        &mut self,
        from: Account,
        event: Event,
        to: Account,
        owner: String,
        draft: EventDraft,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        let (from_id, to_id) = (from.id, to.id);
        cx.core_task(
            move |core| async move { core.move_event(&from, &event, &to, &owner, &draft).await },
            move |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(event) => {
                        this.editor = None;
                        if let Some(start) = event.local_start() {
                            this.focus = start.date();
                        }
                        toast::success(t(cx, "calendar-moved"), cx);
                    }
                    // The copy is there; the original is too.
                    Err(kastell_core::Error::NotMoved { source, .. }) => {
                        this.editor = None;
                        toast::failed("calendar-error-move-delete", &source, cx);
                    }
                    Err(error) => {
                        toast::failed("calendar-error-move", &error, cx);
                    }
                }
                this.reload_account(from_id, cx);
                this.reload_account(to_id, cx);
                cx.notify();
            },
        );
        cx.notify();
    }

    pub fn ask_delete(&mut self, cx: &mut Context<Self>) {
        self.confirm_delete = true;
        cx.notify();
    }

    pub fn delete_edited(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        let Some((id, owner)) = editor.event.as_ref().map(|e| (e.id.clone(), e.owner.clone())) else { return };
        let Some(account) = self.source(editor.from).map(|s| s.account.clone()) else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        self.confirm_delete = false;
        let account_id = account.id;
        let work = {
            let (id, owner) = (id.clone(), owner.clone());
            move |core: std::sync::Arc<kastell_core::service::Kastell>| async move {
                core.delete_event_in(&account, &owner, &id).await
            }
        };
        cx.core_task(work, move |this, result, cx| {
            this.busy = false;
            match result {
                Ok(()) => {
                    if let Some(source) = this.source_mut(account_id) {
                        source.events.retain(|e| e.owner != owner || e.id != id);
                    }
                    this.editor = None;
                }
                Err(error) => {
                    this.take_current(account_id, &error, cx);
                    toast::failed("calendar-error-delete", &error, cx);
                }
            }
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn render_editor(&self, editor: &Editor, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let title = t(cx, if editor.event.is_some() { "calendar-edit-title" } else { "calendar-new-title" });
        // The event's calendar, also when it is shared only for reading and
        // so not among the calendars to choose from.
        let current =
            self.source(editor.account).and_then(|s| s.calendar(&owned_key(&editor.owner, &editor.calendar_id)));
        let tint = current.map(|c| color_of(c, cx)).filter(|_| calendar_settings(cx).tinted_editor);
        let calendar_choice =
            current.map(|calendar| self.render_calendar_choice(editor, calendar, cx).into_any_element());
        // A dialog over the calendar, closed with its button or Escape.
        crate::modal::backdrop(cx)
            .p_6()
            .child(
                div()
                    .id("calendar-editor-dialog")
                    .role(Role::Dialog)
                    .test_support()
                    .aria_label(title.clone())
                    .w(sized(640.))
                    .max_w_full()
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .bg(theme.popover)
                    // Optionally the whole dialog takes the calendar's colour.
                    .when_some(tint, |el, color| {
                        el.border_color(color).border_t_4().bg(theme.popover.blend(color.opacity(TINT)))
                    })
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
                            .child(div().text_xl().font_weight(FontWeight::BOLD).child(title.clone()))
                            .child(
                                Button::new("calendar-editor-close")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::Close))
                                    .tooltip(t(cx, "calendar-editor-close"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx)))
                                    .access_key(t(cx, "calendar-editor-close")),
                            ),
                    )
                    .child(self.render_form(editor, title, calendar_choice, cx))
                    .child(self.render_footer(editor, cx)),
            )
            .into_any_element()
    }

    fn render_form(
        &self,
        editor: &Editor,
        title: SharedString,
        calendar_choice: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .id("calendar-editor")
            .role(Role::Form)
            .test_support()
            .aria_label(title)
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
                    .children(calendar_choice)
                    .child(field("calendar-title", "calendar-event-title", &editor.title, cx))
                    .child(
                        Checkbox::new("calendar-all-day")
                            .label(t(cx, "calendar-all-day"))
                            .checked(editor.all_day)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_all_day(cx)))
                            .access_key(t(cx, "calendar-all-day")),
                    )
                    .child(when(
                        "calendar-start-date",
                        "calendar-start-time",
                        "calendar-start",
                        (&editor.start_date, &editor.start_time),
                        editor.all_day,
                        cx,
                    ))
                    .child(when(
                        "calendar-end-date",
                        "calendar-end-time",
                        "calendar-end",
                        (&editor.end_date, &editor.end_time),
                        editor.all_day,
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
                                    .on_click(cx.listener(|this, _, _, cx| this.cycle_repeat(cx)))
                                    .access_key(t(cx, repeat_key(editor.repeat))),
                            ),
                    )
                    .child(field("calendar-location", "calendar-location", &editor.location, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-description")))
                            .child(
                                div()
                                    .h(sized(200.))
                                    .p_2()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(cx.theme().input)
                                    .child(editor.description.clone()),
                            ),
                    ),
            )
    }

    /// The calendar the event is in, as a menu of those it can move to. They
    /// are under the address of their account when there are several.
    fn render_calendar_choice(
        &self,
        editor: &Editor,
        calendar: &Calendar,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let read_only = self.is_read_only(editor);
        let calendars = self.writable_calendars(None);
        let several_accounts = self.sources.len() > 1;
        let label = |account: AccountId, c: &Calendar| {
            let name = if c.owner.is_empty() { c.name.clone() } else { format!("{} ({})", c.name, c.owner_name) };
            match self.source(account) {
                Some(source) if several_accounts => format!("{name} · {}", source.account.email),
                _ => name,
            }
        };
        let name = label(editor.account, calendar);
        // One entry per writable calendar, under the address of its
        // account when there are several.
        let mut entries: Vec<CalendarEntry> = Vec::new();
        for (account, c) in &calendars {
            let header = several_accounts
                .then(|| self.source(*account).map(|s| s.account.email.to_string()))
                .flatten()
                .filter(|email| entries.last().is_none_or(|e| e.account != *account) && !email.is_empty());
            let name = if c.owner.is_empty() { c.name.clone() } else { format!("{} ({})", c.name, c.owner_name) };
            entries.push(CalendarEntry {
                header,
                account: *account,
                owner: c.owner.clone(),
                id: c.id.clone(),
                name: SharedString::from(name),
                color: color_of(c, cx),
                chosen: *account == editor.account && c.owner == editor.owner && c.id == editor.calendar_id,
            });
        }
        let can_choose = entries.len() > 1 && !read_only;
        let weak = cx.entity().downgrade();
        let menu_label = t(cx, "calendar-calendar-menu");
        let dot = |color: Hsla| div().size(sized(10.)).flex_none().rounded_full().bg(color);
        let button = Button::new("calendar-calendar")
            .outline()
            .w_full()
            .dropdown_caret(can_choose)
            .disabled(!can_choose)
            .accessibility_label(SharedString::from(name.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(dot(color_of(calendar, cx)))
                    .child(div().min_w_0().text_ellipsis().whitespace_nowrap().child(name)),
            );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-calendar")))
            .child(
                button
                    .dropdown_menu(move |mut menu, _, cx| {
                        menu = menu.accessibility_label(menu_label.clone()).scrollable(true).max_h(sized_px(360., cx));
                        for entry in &entries {
                            if let Some(header) = &entry.header {
                                menu = menu.label(header.clone());
                            }
                            let (account, owner, id) = (entry.account, entry.owner.clone(), entry.id.clone());
                            let (name, color) = (entry.name.clone(), entry.color);
                            let weak = weak.clone();
                            menu = menu.item(
                                PopupMenuItem::element(move |_, _| {
                                    div().flex().items_center().gap_2().child(dot(color)).child(name.clone())
                                })
                                .accessibility_label(entry.name.clone())
                                .checked(entry.chosen)
                                .on_click(move |_, _, cx| {
                                    let (owner, id) = (owner.clone(), id.clone());
                                    weak.update(cx, |this, cx| this.choose_calendar(account, owner, id, cx)).ok();
                                }),
                            );
                        }
                        menu
                    })
                    .access_key(t(cx, "calendar-calendar"))
                    .available(can_choose),
            )
            .children(self.render_move_hint(editor, cx))
    }

    /// Saving into another account (or another user's calendar) moves the
    /// event; says so, and that invitations stay behind.
    fn render_move_hint(&self, editor: &Editor, cx: &App) -> Option<impl IntoElement + use<>> {
        let moving = editor.event.as_ref().filter(|e| editor.from != editor.account || e.owner != editor.owner);
        moving.map(|event| {
            let key = if event.has_participants() { "calendar-move-participants" } else { "calendar-move-hint" };
            let text = t(cx, key);
            div()
                .id("calendar-move-hint")
                .role(Role::Status)
                .test_support()
                .aria_label(text.clone())
                .text_smallest(cx)
                .text_color(cx.theme().muted_foreground)
                .child(text)
        })
    }

    /// The button that deletes the event; it asks first.
    fn render_delete(&self, editor: &Editor, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        (editor.event.is_some() && !self.is_read_only(editor)).then(|| {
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
                            .on_click(cx.listener(|this, _, _, cx| this.delete_edited(cx)))
                            .access_key(t(cx, "calendar-delete"))
                            .available(!self.busy),
                    )
                    .child(
                        Button::new("calendar-delete-cancel")
                            .ghost()
                            .small()
                            .label(t(cx, "add-account-cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_delete = false;
                                cx.notify();
                            }))
                            .access_key(t(cx, "add-account-cancel")),
                    )
                    .into_any_element()
            } else {
                Button::new("calendar-delete")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Trash))
                    .label(t(cx, "calendar-delete"))
                    .on_click(cx.listener(|this, _, _, cx| this.ask_delete(cx)))
                    .access_key(t(cx, "calendar-delete"))
                    .into_any_element()
            };
            div().child(control)
        })
    }

    fn render_actions(&self, editor: &Editor, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex()
            .gap_2()
            .when(!self.is_read_only(editor), |el| {
                el.child(
                    Button::new("calendar-save")
                        .primary()
                        .label(t(cx, if self.busy { "contacts-saving" } else { "settings-save" }))
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx)))
                        .access_key(t(cx, if self.busy { "contacts-saving" } else { "settings-save" }))
                        .available(!self.busy),
                )
            })
            .child(
                Button::new("calendar-event-print")
                    .outline()
                    .icon(Icon::new(IconName::Printer))
                    .label(t(cx, "print"))
                    .on_click(cx.listener(|this, _, _, cx| this.print(cx)))
                    .access_key(t(cx, "print")),
            )
            .child(
                Button::new("calendar-cancel")
                    .ghost()
                    .label(t(cx, "add-account-cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx)))
                    .access_key(t(cx, "add-account-cancel")),
            )
    }

    /// Errors and saving. They stay in view however long the form is.
    fn render_footer(&self, editor: &Editor, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let read_only = self.is_read_only(editor);
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .px_6()
            .py_4()
            .border_t_1()
            .border_color(cx.theme().border)
            .children(self.render_error(cx))
            .when(read_only, |el| {
                el.child(
                    div()
                        .id("calendar-read-only")
                        .role(Role::Status)
                        .test_support()
                        .aria_label(t(cx, "calendar-read-only"))
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t(cx, "calendar-read-only")),
                )
            })
            .child(self.render_actions(editor, cx))
            .children(self.render_delete(editor, cx))
    }
}

fn color_of(calendar: &Calendar, cx: &App) -> Hsla {
    calendar.color.as_deref().and_then(parse_color).unwrap_or(cx.theme().primary)
}

/// A text field with its name above it.
fn field(id: &'static str, key: &str, input: &Entity<InputState>, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w_0()
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, key)))
        .child(Input::new(input).id(id).aria_label(t(cx, key)).access_field(t(cx, key)))
}

/// The fields for a date and, unless the event takes all day, its time.
fn when(
    date_id: &'static str,
    time_id: &'static str,
    key: &str,
    (date, time): (&Entity<InputState>, &Entity<InputState>),
    all_day: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .gap_3()
        .child(field(date_id, key, date, cx))
        .when(!all_day, |el| el.child(div().w(sized(110.)).child(field(time_id, "calendar-time", time, cx))))
}
