//! What is on top in the window, and the shortcuts that act on it: closing
//! it, sending or saving it, and quitting.
//!
//! What the user typed does not get lost that way: Kastell asks first.

use super::deleting::DeletedNotice;
use super::setting_saved::SettingNotice;
use super::*;
use crate::compose_view::{DropChoice, Status};
use crate::files_view::Dialog;

/// The topmost thing the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Front {
    /// The question whether to quit or keep running in the tray.
    ClosePrompt,
    LeaveQuestion,
    Palette,
    Shortcuts,
    MoveDialog,
    GlobalSearch,
    SnoozeDialog,
    DeleteQuestion,
    FilePicker,
    ShareFolder,
    FolderDialog,
    AddAccount,
    /// The question what to do with images dropped on a new message.
    DropQuestion,
    ContactQuestion,
    ContactForm,
    EventForm,
    FilesDialog,
    Source,
    Compose,
    Settings,
    Conversation,
    /// A view with nothing to close.
    Section,
}

/// What the user wrote and is about to leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsaved {
    Draft,
    Contact,
    Event,
    /// Something in the settings of accounts.
    Settings,
}

/// The question what to do with it.
pub(super) struct LeaveQuestion {
    pub(super) unsaved: Unsaved,
    then: Then,
    /// The button that keeps what was written, or goes back to it.
    safe: FocusHandle,
    /// Where the user goes on writing.
    before: Option<FocusHandle>,
}

/// What comes after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    Nothing,
    CloseWindow,
    Quit,
}

/// The answers to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveChoice {
    GoOn,
    Discard,
    /// Only for a draft.
    Keep,
}

impl MainWindow {
    fn front(&self, cx: &App) -> Front {
        if self.palette.is_some() && self.close_prompt.is_none() && self.leave_question.is_none() {
            return Front::Palette;
        }
        self.front_below_palette(cx)
    }

    /// What a command is about. The palette is still open when it runs one.
    fn front_below_palette(&self, cx: &App) -> Front {
        let dialogs = [
            (self.close_prompt.is_some(), Front::ClosePrompt),
            (self.leave_question.is_some(), Front::LeaveQuestion),
            (self.shortcuts_dialog.is_some(), Front::Shortcuts),
            (self.move_dialog.is_some(), Front::MoveDialog),
            (self.global_search.is_some(), Front::GlobalSearch),
            (self.delete_question.is_some(), Front::DeleteQuestion),
            (self.snooze_dialog.is_some(), Front::SnoozeDialog),
            (self.file_picker.is_some(), Front::FilePicker),
            (self.share_folder.is_some(), Front::ShareFolder),
            (self.folder_dialog.is_some(), Front::FolderDialog),
            (self.add_account.is_some(), Front::AddAccount),
            // What the content shows, in the order `render_content` has it.
            (self.settings_page.is_some(), Front::Settings),
            (self.compose.as_ref().is_some_and(|(view, _)| view.read(cx).is_asking()), Front::DropQuestion),
            (self.compose.is_some(), Front::Compose),
        ];
        if let Some((_, front)) = dialogs.into_iter().find(|(open, _)| *open) {
            return front;
        }
        match self.section {
            Section::Contacts => match self.contacts.as_ref().map(|(view, _)| view.read(cx)) {
                Some(view) if view.is_asking() => Front::ContactQuestion,
                Some(view) if view.editor().is_some() => Front::ContactForm,
                _ => Front::Section,
            },
            Section::Calendar => match self.calendar.as_ref().map(|view| view.read(cx)) {
                Some(view) if view.editor().is_some() => Front::EventForm,
                _ => Front::Section,
            },
            Section::Files => match self.files.as_ref().map(|view| view.read(cx)) {
                Some(view) if view.dialog().is_some() => Front::FilesDialog,
                _ => Front::Section,
            },
            Section::Mail => match self.mail_view.as_ref().map(|(view, _)| view.read(cx)) {
                Some(view) if view.source_dialog().is_some() => Front::Source,
                Some(view) if view.has_open_thread() => Front::Conversation,
                _ => Front::Section,
            },
        }
    }

    /// The mail view, unless something covers it. Shortcuts that
    /// choose or change messages only work on messages the user can see.
    pub(super) fn mail_in_front(&self, cx: &App) -> Option<Entity<MailView>> {
        let visible = matches!(self.front_below_palette(cx), Front::Conversation | Front::Section);
        self.mail_view.as_ref().filter(|_| visible && self.section == Section::Mail).map(|(view, _)| view.clone())
    }

    /// The contacts, unless something covers them.
    pub(super) fn contacts_in_front(&self, cx: &App) -> Option<Entity<ContactsView>> {
        let visible = self.section == Section::Contacts && self.front_below_palette(cx) == Front::Section;
        self.contacts.as_ref().filter(|_| visible).map(|(view, _)| view.clone())
    }

    /// Whether the calendar is what the window shows, with nothing on it.
    pub(super) fn is_calendar_in_front(&self, cx: &App) -> bool {
        self.section == Section::Calendar && self.front(cx) == Front::Section
    }

    /// Runs a command that changes messages, if they are what the window
    /// shows. Otherwise the key keeps its meaning elsewhere.
    pub(super) fn on_visible_mail(
        &mut self,
        cx: &mut Context<Self>,
        command: impl FnOnce(&mut MailView, &mut Context<MailView>),
    ) {
        match self.mail_in_front(cx) {
            Some(view) => view.update(cx, command),
            None => cx.propagate(),
        }
    }

    /// Whether a text field or a menu has the focus, which mean something
    /// else by keys such as Delete. The field of the palette does not count:
    /// it has the focus while the palette runs a command.
    pub(super) fn is_typing(&self, window: &Window) -> bool {
        let contexts = window.context_stack();
        self.palette.is_none()
            && ["Input", "RichText", "PopupMenu"]
                .iter()
                .any(|typing| contexts.iter().any(|context| context.contains(typing)))
    }

    /// The number of a notice that comes up now, higher than all before.
    pub(super) fn next_notice(&mut self) -> u64 {
        self.notices += 1;
        self.notices
    }

    /// Takes back what was deleted, snoozed or changed in the settings last,
    /// while the notice about it is shown.
    pub(super) fn undo_last_by_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let deleted = self.deleted.as_ref().and_then(DeletedNotice::can_undo);
        let snoozed = self.snoozed_notice.as_ref().map(|notice| notice.shown);
        let setting = self.setting_notice.as_ref().and_then(SettingNotice::can_undo);
        let last = deleted.max(snoozed).max(setting);
        if last.is_none() || self.is_typing(window) {
            cx.propagate();
        } else if last == setting {
            self.undo_setting(window, cx);
        } else if last == snoozed {
            self.undo_snooze(cx);
        } else {
            self.undo_delete(cx);
        }
    }

    /// Closes the topmost thing, in the end the window itself.
    pub fn close_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.front(cx) {
            Front::ClosePrompt => self.close_prompt = None,
            Front::LeaveQuestion => self.answer_leaving(LeaveChoice::GoOn, window, cx),
            Front::Palette => self.close_palette(window, cx),
            Front::Shortcuts => self.close_shortcuts(window, cx),
            Front::MoveDialog => self.close_move_dialog(window, cx),
            Front::GlobalSearch => self.close_global_search(window, cx),
            Front::SnoozeDialog => self.close_snooze_dialog(window, cx),
            Front::DeleteQuestion => self.answer_deleting(false, window, cx),
            Front::FilePicker => self.file_picker = None,
            Front::ShareFolder => self.share_folder = None,
            Front::FolderDialog => self.close_folder_dialog(cx),
            Front::AddAccount => {
                if let Some((view, _)) = &self.add_account {
                    view.update(cx, |view, cx| view.close(cx));
                }
            }
            Front::DropQuestion => {
                if let Some((view, _)) = &self.compose {
                    view.update(cx, |view, cx| view.answer_drop(DropChoice::Cancel, window, cx));
                }
            }
            Front::ContactQuestion => {
                if let Some((view, _)) = &self.contacts {
                    view.update(cx, |view, cx| view.answer_delete(false, window, cx));
                }
            }
            Front::FilesDialog => {
                if let Some(view) = &self.files {
                    view.update(cx, |view, cx| match view.dialog() {
                        Some(Dialog::Clash { .. }) => view.resolve_clash(None, cx),
                        _ => view.cancel_dialog(cx),
                    });
                }
            }
            Front::Source => {
                if let Some((view, _)) = &self.mail_view {
                    view.update(cx, |view, cx| view.close_source(cx));
                }
            }
            // What is typed in the settings stays there.
            Front::Settings => {
                if !self.close_settings_detail(cx) {
                    self.set_settings_page(None, cx);
                }
            }
            Front::Conversation => {
                if let Some((view, _)) = &self.mail_view {
                    view.update(cx, |view, cx| view.close_thread(cx));
                }
            }
            Front::Compose => {
                let Some(view) = self.compose.as_ref().map(|(view, _)| view.clone()) else { return };
                if view.read(cx).is_changed() {
                    self.ask_leaving(Unsaved::Draft, Then::Nothing, window, cx);
                } else if *view.read(cx).status() != Status::Sending {
                    view.update(cx, |view, cx| view.close(cx));
                }
            }
            Front::ContactForm => self.close_form(Unsaved::Contact, window, cx),
            Front::EventForm => self.close_form(Unsaved::Event, window, cx),
            Front::Section => self.close_window(window, cx),
        }
        cx.notify();
    }

    /// Closes the form of a contact or an event, unless it is being saved.
    fn close_form(&mut self, form: Unsaved, window: &mut Window, cx: &mut Context<Self>) {
        let busy = match form {
            Unsaved::Contact => self.contacts.as_ref().is_some_and(|(view, _)| view.read(cx).is_busy()),
            _ => self.calendar.as_ref().is_some_and(|view| view.read(cx).is_busy()),
        };
        if busy {
            return;
        }
        if self.unsaved_forms(cx).contains(&form) {
            self.ask_leaving(form, Then::Nothing, window, cx);
        } else {
            self.discard_form(form, cx);
        }
    }

    /// The forms with changes that are not saved. They stay open when the
    /// user goes to another part of the app.
    fn unsaved_forms(&self, cx: &App) -> Vec<Unsaved> {
        let contact = self.contacts.as_ref().and_then(|(view, _)| view.read(cx).editor().map(|e| e.is_changed(cx)));
        let event = self.calendar.as_ref().and_then(|view| view.read(cx).editor().map(|e| e.is_changed(cx)));
        let settings = Some(!self.unsaved_settings(cx).is_empty());
        let forms = [(contact, Unsaved::Contact), (event, Unsaved::Event), (settings, Unsaved::Settings)];
        forms.into_iter().filter(|(changed, _)| *changed == Some(true)).map(|(_, form)| form).collect()
    }

    fn discard_form(&mut self, form: Unsaved, cx: &mut Context<Self>) {
        match (form, &self.contacts, &self.calendar) {
            (Unsaved::Contact, Some((view, _)), _) => view.update(cx, |view, cx| view.cancel_edit(cx)),
            (Unsaved::Event, _, Some(view)) => view.update(cx, |view, cx| view.cancel_edit(cx)),
            (Unsaved::Settings, ..) => self.discard_unsaved_settings(cx),
            _ => {}
        }
    }

    /// The open question what to do with something unsaved.
    pub fn leave_question(&self) -> Option<Unsaved> {
        self.leave_question.as_ref().map(|question| question.unsaved)
    }

    fn ask_leaving(&mut self, unsaved: Unsaved, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        let safe = cx.focus_handle();
        let before = window.focused(cx);
        window.focus(&safe, cx);
        self.leave_question = Some(LeaveQuestion { unsaved, then, safe, before });
        cx.notify();
    }

    pub fn answer_leaving(&mut self, choice: LeaveChoice, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.leave_question.take() else { return };
        cx.notify();
        if choice == LeaveChoice::GoOn {
            window.focus(question.before.as_ref().unwrap_or(&self.focus_handle), cx);
            return;
        }
        match question.unsaved {
            Unsaved::Draft => {
                let Some(view) = self.compose.as_ref().map(|(view, _)| view.clone()) else { return };
                // Without a place to keep it, the text exists only here.
                if choice == LeaveChoice::Keep
                    && let Err(error) = view.read(cx).keep(cx)
                {
                    crate::toast::failed("draft-error-save", &error, cx);
                    window.focus(question.before.as_ref().unwrap_or(&self.focus_handle), cx);
                    return;
                }
                view.update(cx, |view, cx| match choice {
                    LeaveChoice::Discard => view.discard(cx),
                    _ => view.close(cx),
                });
            }
            form => self.discard_form(form, cx),
        }
        // Shortcuts keep working after the field is gone.
        window.focus(&self.focus_handle, cx);
        match question.then {
            Then::Nothing => {}
            Then::CloseWindow => self.close_window(window, cx),
            Then::Quit => self.quit(window, cx),
        }
    }

    /// Closes the window as its close button does.
    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::closing::should_close(self, window, cx) {
            window.remove_window();
        }
    }

    /// Quits Kastell. A message being written is kept as a draft; forms that
    /// would lose their changes are shown first.
    pub fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Whoever holds the keys down does not mean to quit without sending
        // what is on its way, as a second time in the menu does.
        if !crate::closing::is_finishing(cx) && !self.asks_about_forms(Then::Quit, window, cx) {
            crate::closing::quit(cx);
        }
    }

    /// Whether the window has to stay because of a form with changes that
    /// are not saved, which it shows then. The form may be in a part of the
    /// app the user left.
    pub(crate) fn asks_before_closing(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.asks_about_forms(Then::CloseWindow, window, cx)
    }

    fn asks_about_forms(&mut self, then: Then, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.leave_question.is_some() {
            return true;
        }
        self.save_account_names(window, cx);
        let Some(form) = self.unsaved_forms(cx).first().copied() else { return false };
        self.close_global_search(window, cx);
        self.leave_compose(cx);
        self.set_settings_page(None, cx);
        match form {
            Unsaved::Contact => self.section = Section::Contacts,
            Unsaved::Settings => self.show_unsaved_settings(window, cx),
            _ => self.section = Section::Calendar,
        }
        self.ask_leaving(form, then, window, cx);
        window.activate_window();
        true
    }

    /// Sends the message being written, or saves the open form.
    pub(super) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.front_below_palette(cx) {
            Front::SnoozeDialog => self.snooze_until_typed(window, cx),
            Front::Compose => {
                if let Some((view, _)) = &self.compose {
                    view.update(cx, |view, cx| view.send(cx));
                }
            }
            Front::ContactForm => {
                if let Some((view, _)) = &self.contacts {
                    view.update(cx, |view, cx| view.save(cx));
                }
            }
            Front::EventForm => {
                if let Some(view) = &self.calendar {
                    view.update(cx, |view, cx| view.save(cx));
                }
            }
            _ => cx.propagate(),
        }
    }

    /// Saves the message being written as a draft.
    pub(super) fn save_draft(&mut self, cx: &mut Context<Self>) {
        match &self.compose {
            Some((view, _)) if self.front_below_palette(cx) == Front::Compose => {
                view.update(cx, |view, cx| view.save(cx));
            }
            _ => cx.propagate(),
        }
    }

    /// Prints what the window shows: the open conversation, the calendar or
    /// contacts.
    pub fn print(&mut self, cx: &mut Context<Self>) {
        let front = self.front_below_palette(cx);
        let visible = matches!(front, Front::Conversation | Front::Section | Front::ContactForm | Front::EventForm);
        match self.section {
            Section::Mail if visible => {
                if let Some((view, _)) = &self.mail_view {
                    return view.clone().update(cx, |view, cx| view.print(cx));
                }
            }
            Section::Contacts if visible => {
                if let Some((view, _)) = &self.contacts {
                    return view.clone().update(cx, |view, cx| view.print(cx));
                }
            }
            Section::Calendar if visible => {
                if let Some(view) = &self.calendar {
                    return view.clone().update(cx, |view, cx| view.print(cx));
                }
            }
            _ => {}
        }
        crate::toast::info(t(cx, "print-none"), cx);
    }

    pub(super) fn render_leave_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let question = self.leave_question.as_ref()?;
        let theme = cx.theme().clone();
        let draft = question.unsaved == Unsaved::Draft;
        let (title, text) = match question.unsaved {
            Unsaved::Draft => (t(cx, "leave-draft-title"), t(cx, "leave-draft-text")),
            Unsaved::Contact => (t(cx, "leave-form-title"), t(cx, "leave-contact-text")),
            Unsaved::Event => (t(cx, "leave-form-title"), t(cx, "leave-event-text")),
            Unsaved::Settings => (t(cx, "leave-form-title"), t(cx, "leave-settings-text")),
        };
        let answer = |id: &'static str, key: &str, choice: LeaveChoice, cx: &mut Context<Self>| {
            Button::new(id)
                .label(t(cx, key))
                .on_click(cx.listener(move |this, _, window, cx| this.answer_leaving(choice, window, cx)))
        };
        let go_on = answer("leave-go-on", "leave-go-on", LeaveChoice::GoOn, cx);
        let discard =
            answer("leave-discard", "compose-discard", LeaveChoice::Discard, cx).access_key(t(cx, "compose-discard"));
        let buttons = div().flex().justify_end().gap_2();
        let buttons = if draft {
            let keep = answer("leave-keep", "leave-keep", LeaveChoice::Keep, cx);
            buttons
                .child(go_on.ghost().access_key(t(cx, "leave-go-on")))
                .child(discard)
                .child(keep.primary().track_focus(&question.safe).access_key(t(cx, "leave-keep")))
        } else {
            buttons.child(discard).child(go_on.primary().track_focus(&question.safe).access_key(t(cx, "leave-go-on")))
        };
        Some(
            crate::modal::backdrop(cx)
                .child(
                    div()
                        .id("leave-dialog")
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
                        // Escape goes back to writing.
                        .on_action(cx.listener(|this, _: &commands::ClearSelection, window, cx| {
                            this.answer_leaving(LeaveChoice::GoOn, window, cx);
                        }))
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(div().text_sm().text_color(theme.muted_foreground).child(text))
                        .child(buttons),
                )
                .into_any_element(),
        )
    }
}
