//! Settings pages for rules the server applies to incoming mail: the
//! vacation response and simple filters. Both are read from the server when
//! the page opens and written back on save; nothing is cached locally.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, ElementId, Entity, EventEmitter, FontWeight, IntoElement, ParentElement,
    Render, Role, SharedString, Styled, TestSupportExt, Window, div, prelude::*,
};
use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use kastell_core::Error;
use kastell_core::account::Account;
use kastell_core::model::{Filters, Mailbox, Rule, RuleField, RuleMailbox, Vacation};
use kastell_core::richtext::Document;

use crate::access_keys::AccessKeys as _;
use crate::account_settings::settings_card;
use crate::folder_name::folder_name;
use crate::format::{format_date, parse_date};
use crate::i18n::{self, I18n, t, t_args};
use crate::rich_text::RichTextEditor;
use crate::settings_change::{SettingChange, Undo, announce, with_account_settings};
use crate::state::{AppState, CoreTask};
use crate::text_size::sized;
use crate::toast;

/// Where a page stands with the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Loading,
    /// The server's version is not known, so there is no form: saving it
    /// would overwrite something the user has never seen.
    Failed,
    /// The server does not offer this feature.
    Unsupported,
    Ready,
    Saving,
}

/// Saving failed, and only the page itself says why. The user may have left
/// it by now.
pub struct NotSaved(pub SharedString);

fn error_text(error: &Error, cx: &App) -> SharedString {
    tracing::warn!(%error, ?error, "loading mail rules failed");
    t_args(cx, "error-generic", &[("details", &toast::error_text(error, cx))])
}

/// Tells that nothing was saved because the server has another version by
/// now. What the user typed stays until they load that one with `button`.
pub fn changed_elsewhere(id: impl Into<ElementId>, button: Button, cx: &App) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(message(id, t(cx, "rules-changed-elsewhere"), true, cx))
        .child(
            div().flex().child(
                button.outline().small().label(t(cx, "rules-load-current")).access_key(t(cx, "rules-load-current")),
            ),
        )
        .into_any_element()
}

/// What a page shows when its settings could not be loaded.
pub fn load_failed(id: &'static str, error: Option<&SharedString>, retry: Button, cx: &App) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .children(error.map(|error| message(id, error.clone(), true, cx)))
        .child(div().flex().child(retry.outline().label(t(cx, "update-retry")).access_key(t(cx, "update-retry"))))
        .into_any_element()
}

fn message(id: impl Into<ElementId>, text: SharedString, danger: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(id)
        .role(if danger { Role::Alert } else { Role::Status })
        .test_support()
        .aria_label(text.clone())
        .text_sm()
        .text_color(if danger { theme.danger } else { theme.muted_foreground })
        .child(text)
        .into_any_element()
}

fn label(text: SharedString) -> impl IntoElement {
    div().text_sm().font_weight(FontWeight::MEDIUM).child(text)
}

/// The local date of a UTC date-time from the server.
fn local_date(value: Option<&str>, zone: &TimeZone, end: bool) -> Option<Date> {
    let timestamp: Timestamp = value?.parse().ok()?;
    // The end is stored as the start of the next day.
    let timestamp = if end { timestamp.checked_sub(1.second()).ok()? } else { timestamp };
    Some(timestamp.to_zoned_datetime(zone.clone()).date())
}

/// The start of a local day as a UTC date-time for the server.
fn day_start(date: Date, zone: &TimeZone) -> Option<String> {
    Some(date.to_datetime(Time::midnight()).to_zoned_datetime(zone.clone()).ok()?.timestamp().to_string())
}

/// What the form for the vacation reply holds.
#[derive(Clone, PartialEq)]
struct VacationForm {
    enabled: bool,
    /// From, to and the subject.
    fields: [SharedString; 3],
    body: Document,
}

pub struct VacationView {
    account: Account,
    status: Status,
    enabled: bool,
    from: Entity<InputState>,
    to: Entity<InputState>,
    subject: Entity<InputState>,
    body: Entity<RichTextEditor>,
    error: Option<SharedString>,
    /// The server's version the form is based on.
    seen: Option<Vacation>,
    /// The form as it was loaded or saved last.
    saved: Option<VacationForm>,
    /// The server has another version than `seen` by now.
    conflict: bool,
    /// A filter script that saving the reply switched off.
    switched_off: Option<String>,
}

impl EventEmitter<NotSaved> for VacationView {}

impl VacationView {
    pub fn new(account: Account, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let date = "vacation-date-placeholder";
        let input = |placeholder: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let state = InputState::new(window, cx);
                match placeholder {
                    Some(key) => i18n::placeholder(state, key, window, cx),
                    None => state,
                }
            })
        };
        let from = input(Some(date), window, cx);
        let to = input(Some(date), window, cx);
        let subject = input(None, window, cx);
        let plain_hint = (!account.html_vacation()).then_some("rich-plain-sieve");
        let body = cx.new(|cx| {
            let mut editor = RichTextEditor::new("vacation-body", "vacation-body", window, cx).on_page();
            editor.set_plain_only(plain_hint, cx);
            editor
        });
        let mut this = Self {
            account,
            status: Status::Loading,
            enabled: false,
            from,
            to,
            subject,
            body,
            error: None,
            seen: None,
            saved: None,
            conflict: false,
            switched_off: None,
        };
        this.load(window, cx);
        this
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn set_account(&mut self, account: Account) {
        self.account = account;
    }

    fn form(&self, cx: &App) -> VacationForm {
        let text = |input: &Entity<InputState>| input.read(cx).value();
        VacationForm {
            enabled: self.enabled,
            fields: [text(&self.from), text(&self.to), text(&self.subject)],
            body: self.body.read(cx).document().clone(),
        }
    }

    /// Whether the form holds something that is not saved.
    pub fn is_unsaved(&self, cx: &App) -> bool {
        self.saved.as_ref().is_some_and(|saved| *saved != self.form(cx))
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// The text of the reply.
    pub fn body(&self) -> &Entity<RichTextEditor> {
        &self.body
    }

    /// Reads the server's version into the form.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.status = Status::Loading;
        cx.notify();
        let account = self.account.clone();
        cx.core_task_in(
            window,
            move |core| async move { core.vacation(&account).await },
            move |this, result, window, cx| {
                match result {
                    Ok(vacation) => {
                        this.show(&vacation, window, cx);
                        this.saved = Some(this.form(cx));
                        this.seen = Some(vacation);
                        this.conflict = false;
                        this.error = None;
                    }
                    Err(Error::MissingCapability(_)) => this.status = Status::Unsupported,
                    // The form stays as it was.
                    Err(error) if this.seen.is_some() => {
                        this.status = Status::Ready;
                        toast::failed("error-generic", &error, cx);
                    }
                    Err(error) => {
                        this.status = Status::Failed;
                        this.error = Some(error_text(&error, cx));
                    }
                }
                cx.notify();
            },
        );
    }

    fn show(&mut self, vacation: &Vacation, window: &mut Window, cx: &mut Context<Self>) {
        let language = cx.global::<I18n>().language();
        let zone = TimeZone::system();
        let date = |value: Option<&str>, end: bool| {
            local_date(value, &zone, end).map(|d| format_date(d, language)).unwrap_or_default()
        };
        let (from, to) = (date(vacation.from_date.as_deref(), false), date(vacation.to_date.as_deref(), true));
        let subject = vacation.subject.clone().unwrap_or_default();
        self.from.update(cx, |input, cx| input.set_value(from, window, cx));
        self.to.update(cx, |input, cx| input.set_value(to, window, cx));
        self.subject.update(cx, |input, cx| input.set_value(subject, window, cx));
        self.body.update(cx, |editor, cx| match &vacation.html_body {
            Some(html) => editor.set_html(html, cx),
            None => editor.set_text(vacation.text_body.as_deref().unwrap_or_default(), cx),
        });
        self.enabled = vacation.is_enabled;
        self.status = Status::Ready;
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.enabled = !self.enabled;
        cx.notify();
    }

    /// The vacation as the form describes it, or the key of what is wrong.
    pub fn vacation(&self, cx: &App) -> Result<Vacation, &'static str> {
        let zone = TimeZone::system();
        let year = ZonedDateTime::now().with_time_zone(zone.clone()).year();
        let date = |input: &Entity<InputState>| -> Result<Option<Date>, &'static str> {
            let text = input.read(cx).value().trim().to_owned();
            if text.is_empty() {
                return Ok(None);
            }
            parse_date(&text, cx.global::<I18n>().language(), year).map(Some).ok_or("vacation-error-date")
        };
        let (from, to) = (date(&self.from)?, date(&self.to)?);
        if let (Some(from), Some(to)) = (from, to)
            && to < from
        {
            return Err("vacation-error-order");
        }
        let text = |value: String| Some(value.trim().to_owned()).filter(|v| !v.is_empty());
        let editor = self.body.read(cx);
        let body = text(editor.text());
        if self.enabled && body.is_none() {
            return Err("vacation-error-body");
        }
        Ok(Vacation {
            is_enabled: self.enabled,
            from_date: from.and_then(|d| day_start(d, &zone)),
            to_date: to.and_then(|d| d.checked_add(1.day()).ok()).and_then(|d| day_start(d, &zone)),
            subject: text(self.subject.read(cx).value().to_string()),
            html_body: body.as_ref().and_then(|_| (!editor.is_plain()).then(|| editor.html())),
            text_body: body,
        })
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.status != Status::Ready {
            return;
        }
        let Some(seen) = self.seen.clone() else { return };
        let vacation = match self.vacation(cx) {
            Ok(vacation) => vacation,
            Err(key) => {
                self.error = Some(t(cx, key));
                cx.notify();
                return;
            }
        };
        self.status = Status::Saving;
        self.error = None;
        self.conflict = false;
        let account = self.account.clone();
        let form = self.form(cx);
        let before = seen.clone();
        cx.core_task(
            move |core| async move { core.change_vacation(&account, &vacation, &seen).await },
            move |this, result, cx| {
                this.status = Status::Ready;
                match result {
                    Ok((vacation, switched_off)) => {
                        this.seen = Some(vacation.clone());
                        this.saved = Some(form);
                        this.conflict = false;
                        if switched_off.is_some() {
                            this.switched_off.clone_from(&switched_off);
                        }
                        let undo = this.undo(before, vacation, switched_off);
                        announce(SettingChange::new(None, undo), cx);
                    }
                    Err(error) => {
                        this.conflict = matches!(error, Error::ChangedElsewhere);
                        not_saved(&error, cx);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn undo(&self, before: Vacation, after: Vacation, switched_off: Option<String>) -> Undo {
        let account = self.account.clone();
        let id = account.id;
        Undo::with_core(
            move |core| {
                let (account, before) = (account.clone(), before.clone());
                let (after, switched_off) = (after.clone(), switched_off.clone());
                async move { core.undo_vacation(&account, &before, &after, switched_off.as_deref()).await }
            },
            move |vacation, window, cx| {
                with_account_settings(id, cx, |view, cx| {
                    if let Some(view) = view.vacation_view().cloned() {
                        view.update(cx, |view, cx| view.undone(vacation, window, cx));
                    }
                });
            },
        )
    }

    /// The server has this version again. What the user typed since stays.
    fn undone(&mut self, vacation: Vacation, window: &mut Window, cx: &mut Context<Self>) {
        if self.seen.is_none() || self.status != Status::Ready {
            return;
        }
        if !self.is_unsaved(cx) {
            self.show(&vacation, window, cx);
            self.saved = Some(self.form(cx));
        }
        self.seen = Some(vacation);
        self.conflict = false;
        self.switched_off = None;
        cx.notify();
    }
}

/// Tells that something was not saved. A conflict shows in the form, with
/// the way out of it.
pub fn not_saved<V: EventEmitter<NotSaved>>(error: &Error, cx: &mut Context<V>) {
    if matches!(error, Error::ChangedElsewhere) {
        cx.emit(NotSaved(t(cx, "rules-changed-elsewhere")));
    } else {
        toast::failed("error-generic", error, cx);
    }
}

/// What stands beside "Save" while there is something to save.
pub fn unsaved_label(id: impl Into<ElementId>, unsaved: bool, cx: &App) -> Option<AnyElement> {
    unsaved.then(|| message(id, t(cx, "settings-unsaved"), false, cx))
}

impl Render for VacationView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.status {
            Status::Loading => message("vacation-status", t(cx, "rules-loading"), false, cx),
            Status::Unsupported => message("vacation-status", t(cx, "vacation-unsupported"), false, cx),
            Status::Failed => {
                let retry =
                    Button::new("vacation-retry").on_click(cx.listener(|this, _, window, cx| this.load(window, cx)));
                load_failed("vacation-error", self.error.as_ref(), retry, cx)
            }
            _ => {
                let field = |id: &'static str, key: &str, input: &Entity<InputState>, cx: &App| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .flex_1()
                        .min_w_0()
                        .child(label(t(cx, key)))
                        .child(Input::new(input).id(id).aria_label(t(cx, key)).access_field(t(cx, key)))
                };
                let status = match &self.error {
                    Some(error) => Some(message("vacation-error", error.clone(), true, cx)),
                    None if self.conflict => {
                        let load = Button::new("vacation-load-current")
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx)));
                        Some(changed_elsewhere("vacation-changed", load, cx))
                    }
                    None => None,
                };
                let switched_off = self.switched_off.as_ref().map(|name| {
                    message("vacation-switched-off", t_args(cx, "vacation-switched-off", &[("name", name)]), false, cx)
                });
                let saving = self.status == Status::Saving;
                let unsaved = self.is_unsaved(cx);
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        Checkbox::new("vacation-enabled")
                            .label(t(cx, "vacation-enabled"))
                            .checked(self.enabled)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
                            .access_key(t(cx, "vacation-enabled"))
                            .minor(),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(field("vacation-from", "vacation-from", &self.from, cx))
                            .child(field("vacation-to", "vacation-to", &self.to, cx)),
                    )
                    .child(field("vacation-subject", "vacation-subject", &self.subject, cx))
                    .child(
                        div().flex().flex_col().gap_1().child(label(t(cx, "vacation-body"))).child(
                            div()
                                .h(sized(200.))
                                .p_2()
                                .rounded_md()
                                .border_1()
                                .border_color(cx.theme().input)
                                .child(self.body.clone()),
                        ),
                    )
                    .children(status)
                    .children(switched_off)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                Button::new("vacation-save")
                                    .primary()
                                    .label(t(cx, if saving { "contacts-saving" } else { "settings-save" }))
                                    .disabled(saving || !unsaved)
                                    .on_click(cx.listener(|this, _, _, cx| this.save(cx)))
                                    .access_key(t(cx, if saving { "contacts-saving" } else { "settings-save" }))
                                    .available(unsaved && !saving),
                            )
                            .children(unsaved_label("vacation-unsaved", unsaved && !saving, cx)),
                    )
                    .into_any_element()
            }
        };
        settings_card("vacation", t(cx, "vacation-title"), Some(t(cx, "vacation-description")), content, cx)
    }
}

/// One rule as the form holds it.
pub struct RuleRow {
    pub field: RuleField,
    pub value: Entity<InputState>,
    pub move_to: Option<RuleMailbox>,
    pub mark_read: bool,
    pub flag: bool,
}

impl RuleRow {
    fn rule(&self, value: String) -> Rule {
        Rule { field: self.field, value, move_to: self.move_to.clone(), mark_read: self.mark_read, flag: self.flag }
    }
}

const FIELDS: [RuleField; 3] = [RuleField::From, RuleField::To, RuleField::Subject];

fn field_key(field: RuleField) -> &'static str {
    match field {
        RuleField::From => "filters-field-from",
        RuleField::To => "filters-field-to",
        RuleField::Subject => "filters-field-subject",
    }
}

pub struct FiltersView {
    account: Account,
    status: Status,
    rows: Vec<RuleRow>,
    mailboxes: Vec<Mailbox>,
    /// The rule whose folder choice is open.
    choosing: Option<usize>,
    error: Option<SharedString>,
    /// The server's version the form is based on.
    seen: Option<Filters>,
    /// The rules in the form as they were loaded or saved last.
    saved: Option<Vec<Rule>>,
    /// The server has another version than `seen` by now.
    conflict: bool,
}

impl EventEmitter<NotSaved> for FiltersView {}

impl FiltersView {
    pub fn new(account: Account, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mailboxes = cx.global::<AppState>().core.cached_mailboxes(account.id);
        let mailboxes = toast::stored(mailboxes, cx).unwrap_or_default();
        let mut this = Self {
            account,
            status: Status::Loading,
            rows: Vec::new(),
            mailboxes,
            choosing: None,
            error: None,
            seen: None,
            saved: None,
            conflict: false,
        };
        this.load(window, cx);
        this
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn set_account(&mut self, account: Account) {
        self.account = account;
    }

    /// The rules as they are in the form, finished or not. A row nobody has
    /// filled in is none.
    fn form(&self, cx: &App) -> Vec<Rule> {
        let nothing = |rule: &Rule| *rule == Rule { field: rule.field, ..Rule::default() };
        self.rows.iter().map(|row| row.rule(row.value.read(cx).value().to_string())).filter(|r| !nothing(r)).collect()
    }

    /// Whether the form holds something that is not saved.
    pub fn is_unsaved(&self, cx: &App) -> bool {
        self.saved.as_ref().is_some_and(|saved| *saved != self.form(cx))
    }

    pub fn rows(&self) -> &[RuleRow] {
        &self.rows
    }

    /// Reads the server's version into the form.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.status = Status::Loading;
        cx.notify();
        let account = self.account.clone();
        cx.core_task_in(
            window,
            move |core| async move { core.filters(&account).await },
            move |this, result, window, cx| {
                match result {
                    Ok(filters) => {
                        this.show(&filters, window, cx);
                        this.seen = Some(filters);
                        this.conflict = false;
                        this.error = None;
                        this.status = Status::Ready;
                    }
                    Err(Error::MissingCapability(_)) => this.status = Status::Unsupported,
                    // The form stays as it was.
                    Err(error) if this.seen.is_some() => {
                        this.status = Status::Ready;
                        toast::failed("error-generic", &error, cx);
                    }
                    Err(error) => {
                        this.status = Status::Failed;
                        this.error = Some(error_text(&error, cx));
                    }
                }
                cx.notify();
            },
        );
    }

    fn show(&mut self, filters: &Filters, window: &mut Window, cx: &mut Context<Self>) {
        self.rows = filters.rules.iter().map(|rule| self.row(rule, window, cx)).collect();
        self.choosing = None;
        self.saved = Some(self.form(cx));
    }

    fn row(&self, rule: &Rule, window: &mut Window, cx: &mut Context<Self>) -> RuleRow {
        let value = rule.value.clone();
        RuleRow {
            field: rule.field,
            value: cx.new(|cx| {
                let input = InputState::new(window, cx).default_value(value);
                i18n::placeholder(input, "filters-value-placeholder", window, cx)
            }),
            move_to: rule.move_to.clone(),
            mark_read: rule.mark_read,
            flag: rule.flag,
        }
    }

    pub fn add_rule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.row(&Rule::default(), window, cx);
        self.rows.push(row);
        cx.notify();
    }

    pub fn remove_rule(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.rows.len() {
            self.rows.remove(index);
            self.choosing = None;
            cx.notify();
        }
    }

    pub fn cycle_field(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(index) {
            let next = FIELDS.iter().position(|f| *f == row.field).map_or(0, |i| (i + 1) % FIELDS.len());
            row.field = FIELDS[next];
            cx.notify();
        }
    }

    pub fn toggle_read(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(index) {
            row.mark_read = !row.mark_read;
            cx.notify();
        }
    }

    pub fn toggle_flag(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(index) {
            row.flag = !row.flag;
            cx.notify();
        }
    }

    pub fn choose_folder(&mut self, index: usize, cx: &mut Context<Self>) {
        self.choosing = if self.choosing == Some(index) { None } else { Some(index) };
        cx.notify();
    }

    /// Sets the folder of a rule; `None` keeps the mail where it is.
    pub fn set_folder(&mut self, index: usize, mailbox_id: Option<&str>, cx: &mut Context<Self>) {
        let target = mailbox_id
            .and_then(|id| self.mailboxes.iter().find(|m| m.id == id))
            .map(|m| RuleMailbox { id: m.id.clone(), name: m.name.clone() });
        if let Some(row) = self.rows.get_mut(index) {
            row.move_to = target;
        }
        self.choosing = None;
        cx.notify();
    }

    /// The rules of the form. Rows without text are left out; a row with
    /// text but nothing to do is an error.
    pub fn rules(&self, cx: &App) -> Result<Vec<Rule>, &'static str> {
        let mut rules = Vec::new();
        for row in &self.rows {
            let rule = row.rule(row.value.read(cx).value().trim().to_owned());
            if rule.value.is_empty() {
                continue;
            }
            if !rule.is_complete() {
                return Err("filters-error-action");
            }
            rules.push(rule);
        }
        Ok(rules)
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.status != Status::Ready {
            return;
        }
        let Some(seen) = self.seen.clone() else { return };
        let rules = match self.rules(cx) {
            Ok(rules) => rules,
            Err(key) => {
                self.error = Some(t(cx, key));
                cx.notify();
                return;
            }
        };
        self.status = Status::Saving;
        self.error = None;
        self.conflict = false;
        let account = self.account.clone();
        let form = self.form(cx);
        let before = seen.clone();
        cx.core_task(
            move |core| async move { core.save_filters(&account, &rules, &seen).await },
            move |this, result, cx| {
                this.status = Status::Ready;
                match result {
                    Ok(filters) => {
                        this.seen = Some(filters.clone());
                        this.saved = Some(form);
                        this.conflict = false;
                        announce(SettingChange::new(None, this.undo(before, filters)), cx);
                    }
                    Err(error) => {
                        this.conflict = matches!(error, Error::ChangedElsewhere);
                        not_saved(&error, cx);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn undo(&self, before: Filters, after: Filters) -> Undo {
        let account = self.account.clone();
        let id = account.id;
        Undo::with_core(
            move |core| {
                let (account, before, after) = (account.clone(), before.clone(), after.clone());
                async move { core.undo_filters(&account, &before, &after).await }
            },
            move |filters, window, cx| {
                with_account_settings(id, cx, |view, cx| {
                    if let Some(view) = view.filters_view().cloned() {
                        view.update(cx, |view, cx| view.undone(filters, window, cx));
                    }
                });
            },
        )
    }

    /// See [`VacationView::undone`].
    fn undone(&mut self, filters: Filters, window: &mut Window, cx: &mut Context<Self>) {
        if self.seen.is_none() || self.status != Status::Ready {
            return;
        }
        if !self.is_unsaved(cx) {
            self.show(&filters, window, cx);
        }
        self.seen = Some(filters);
        self.conflict = false;
        cx.notify();
    }

    fn render_row(&self, index: usize, row: &RuleRow, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let folder = row.move_to.as_ref().map_or_else(
            || t(cx, "filters-no-move"),
            |m| {
                // The rule has the name the server knows.
                let folder = self.mailboxes.iter().find(|mailbox| mailbox.id == m.id);
                let name = folder.map_or_else(|| m.name.clone().into(), |f| folder_name(f, &self.mailboxes, cx));
                t_args(cx, "filters-move-to", &[("folder", &name)])
            },
        );
        let folders = (self.choosing == Some(index)).then(|| {
            let mut list = div()
                .id(SharedString::from(format!("filter-folders-{index}")))
                .role(Role::List)
                .test_support()
                .aria_label(t(cx, "filters-choose-folder"))
                .flex()
                .flex_wrap()
                .gap_1()
                .child(
                    Button::new(SharedString::from(format!("filter-folder-{index}-none")))
                        .ghost()
                        .small()
                        .label(t(cx, "filters-no-move"))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_folder(index, None, cx)))
                        .access_key(t(cx, "filters-no-move"))
                        .minor(),
                );
            for mailbox in &self.mailboxes {
                let id = mailbox.id.clone();
                list = list.child(
                    Button::new(SharedString::from(format!("filter-folder-{index}-{}", mailbox.id)))
                        .ghost()
                        .small()
                        .icon(Icon::new(crate::main_window::mailbox_icon(mailbox.role)))
                        .label(folder_name(mailbox, &self.mailboxes, cx))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_folder(index, Some(&id), cx)))
                        .access_key(folder_name(mailbox, &self.mailboxes, cx))
                        .minor(),
                );
            }
            list
        });
        div()
            .id(SharedString::from(format!("filter-{index}")))
            .role(Role::Group)
            .test_support()
            .aria_label(t_args(cx, "filters-rule", &[("number", &(index + 1).to_string())]))
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_sm().child(t(cx, "filters-if")))
                    .child(
                        Button::new(SharedString::from(format!("filter-field-{index}")))
                            .outline()
                            .small()
                            .label(t(cx, field_key(row.field)))
                            .on_click(cx.listener(move |this, _, _, cx| this.cycle_field(index, cx)))
                            .access_key(t(cx, field_key(row.field)))
                            .minor(),
                    )
                    .child(div().text_sm().child(t(cx, "filters-contains")))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&row.value)
                                .id(SharedString::from(format!("filter-value-{index}")))
                                .aria_label(t(cx, "filters-value"))
                                .access_field(t(cx, "filters-value")),
                        ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("filter-remove-{index}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Close).text_color(theme.muted_foreground))
                            .tooltip(t(cx, "filters-remove"))
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_rule(index, cx)))
                            .access_key(t(cx, "filters-remove"))
                            .minor(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_4()
                    .child(
                        Button::new(SharedString::from(format!("filter-move-{index}")))
                            .outline()
                            .small()
                            .icon(Icon::new(IconName::FolderInput))
                            .label(folder.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.choose_folder(index, cx)))
                            .access_key(folder)
                            .minor(),
                    )
                    .child(
                        Checkbox::new(SharedString::from(format!("filter-read-{index}")))
                            .label(t(cx, "filters-mark-read"))
                            .checked(row.mark_read)
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_read(index, cx)))
                            .access_key(t(cx, "filters-mark-read"))
                            .minor(),
                    )
                    .child(
                        Checkbox::new(SharedString::from(format!("filter-flag-{index}")))
                            .label(t(cx, "filters-flag"))
                            .checked(row.flag)
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_flag(index, cx)))
                            .access_key(t(cx, "filters-flag"))
                            .minor(),
                    ),
            )
            .children(folders)
            .into_any_element()
    }
}

impl Render for FiltersView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.status {
            Status::Loading => message("filters-status", t(cx, "rules-loading"), false, cx),
            Status::Unsupported => message("filters-status", t(cx, "filters-unsupported"), false, cx),
            Status::Failed => {
                let retry =
                    Button::new("filters-retry").on_click(cx.listener(|this, _, window, cx| this.load(window, cx)));
                load_failed("filters-error", self.error.as_ref(), retry, cx)
            }
            _ => {
                let rows: Vec<AnyElement> =
                    (0..self.rows.len()).map(|i| self.render_row(i, &self.rows[i], cx)).collect();
                let empty = rows.is_empty().then(|| message("filters-empty", t(cx, "filters-empty"), false, cx));
                let other = self.seen.as_ref().and_then(|seen| seen.other_active.as_ref()).map(|name| {
                    message("filters-other", t_args(cx, "filters-other-active", &[("name", name)]), false, cx)
                });
                let status = match &self.error {
                    Some(error) => Some(message("filters-error", error.clone(), true, cx)),
                    None if self.conflict => {
                        let load = Button::new("filters-load-current")
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx)));
                        Some(changed_elsewhere("filters-changed", load, cx))
                    }
                    None => None,
                };
                let saving = self.status == Status::Saving;
                let unsaved = self.is_unsaved(cx);
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(other)
                    .children(empty)
                    .children(rows)
                    .child(
                        div().child(
                            Button::new("filter-add")
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::Plus))
                                .label(t(cx, "filters-add"))
                                .on_click(cx.listener(|this, _, window, cx| this.add_rule(window, cx)))
                                .access_key(t(cx, "filters-add"))
                                .minor(),
                        ),
                    )
                    .children(status)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                Button::new("filters-save")
                                    .primary()
                                    .label(t(cx, if saving { "contacts-saving" } else { "settings-save" }))
                                    .disabled(saving || !unsaved)
                                    .on_click(cx.listener(|this, _, _, cx| this.save(cx)))
                                    .access_key(t(cx, if saving { "contacts-saving" } else { "settings-save" }))
                                    .available(unsaved && !saving),
                            )
                            .children(unsaved_label("filters-unsaved", unsaved && !saving, cx)),
                    )
                    .into_any_element()
            }
        };
        settings_card("filters", t(cx, "filters-title"), Some(t(cx, "filters-description")), content, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vacation_days_cover_whole_local_days() {
        let zone = TimeZone::get("Europe/Berlin").unwrap();
        let start = day_start(Date::new(2026, 12, 24).unwrap(), &zone).unwrap();
        assert_eq!(start, "2026-12-23T23:00:00Z");
        assert_eq!(local_date(Some(&start), &zone, false), Some(Date::new(2026, 12, 24).unwrap()));
        // The end is the start of the day after the last day.
        let end = day_start(Date::new(2027, 1, 2).unwrap(), &zone).unwrap();
        assert_eq!(local_date(Some(&end), &zone, true), Some(Date::new(2027, 1, 1).unwrap()));
        assert_eq!(local_date(None, &zone, false), None);
        assert_eq!(local_date(Some("kaputt"), &zone, false), None);
    }
}
