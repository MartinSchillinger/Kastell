//! The command palette, keyboard commands and requests from AI
//! assistants.

use super::*;

impl MainWindow {
    pub fn palette(&self) -> Option<&Entity<CommandState>> {
        self.palette.as_ref().map(|(state, _)| state)
    }

    /// Opens the command palette, or closes it.
    pub fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        let focus = state.focus_handle(cx);
        self.palette = Some((state, focus));
        cx.notify();
    }

    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The palette may be busy with its own update here: only its focus
        // handle is looked at.
        if let Some((_, focus)) = self.palette.take() {
            // Shortcuts keep working after the palette's field is gone.
            if focus.contains_focused(window, cx) || window.focused(cx).is_none() {
                window.focus(&self.focus_handle, cx);
            }
            cx.notify();
        }
    }

    /// The mail view, after switching to mail if another section is shown.
    pub(super) fn mail_for_command(&mut self, cx: &mut Context<Self>) -> Option<Entity<MailView>> {
        if self.section != Section::Mail || self.settings.is_some() {
            self.show_mail(cx);
        }
        self.mail_view.as_ref().map(|(view, _)| view.clone())
    }

    /// The mail view, if it is what the window shows.
    pub(super) fn shown_mail(&self) -> Option<Entity<MailView>> {
        if self.section != Section::Mail || self.settings.is_some() {
            return None;
        }
        self.mail_view.as_ref().map(|(view, _)| view.clone())
    }

    /// The contacts, when they are what the window shows and no contact
    /// form is open.
    pub(super) fn shown_contacts(&self, cx: &App) -> Option<Entity<ContactsView>> {
        if self.section != Section::Contacts || self.settings.is_some() {
            return None;
        }
        self.contacts.as_ref().map(|(view, _)| view.clone()).filter(|view| view.read(cx).editor().is_none())
    }

    pub(super) fn on_mail_command(
        &mut self,
        cx: &mut Context<Self>,
        command: impl FnOnce(&mut MailView, &mut Context<MailView>),
    ) {
        if let Some(view) = self.mail_for_command(cx) {
            view.update(cx, command);
        }
    }

    /// Handles the shortcuts and the palette's commands.
    pub(super) fn register_commands(&self, root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        use commands::*;
        root.on_action(cx.listener(|this, _: &CommandPalette, window, cx| this.toggle_palette(window, cx)))
            .on_action(cx.listener(|this, _: &NewMessage, window, cx| this.compose(ComposeMode::New, window, cx)))
            .on_action(cx.listener(|this, _: &Reply, _, cx| this.on_mail_command(cx, |v, cx| v.reply(false, cx))))
            .on_action(cx.listener(|this, _: &ReplyAll, _, cx| this.on_mail_command(cx, |v, cx| v.reply(true, cx))))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.on_mail_command(cx, |v, cx| v.forward(cx))))
            .on_action(
                cx.listener(|this, _: &Archive, _, cx| this.on_mail_command(cx, |v, cx| v.archive_open_thread(cx))),
            )
            .on_action(
                cx.listener(|this, _: &Delete, _, cx| this.on_mail_command(cx, |v, cx| v.delete_open_thread(cx))),
            )
            .on_action(cx.listener(|this, _: &MarkUnread, _, cx| {
                this.on_mail_command(cx, |v, cx| v.set_open_thread_keyword(keyword::SEEN, false, cx))
            }))
            .on_action(cx.listener(|this, _: &ToggleFlag, _, cx| this.on_mail_command(cx, |v, cx| v.toggle_flag(cx))))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                if let Some(view) = this.shown_mail() {
                    view.update(cx, |v, cx| v.select_all(cx));
                } else if let Some(view) = this.shown_contacts(cx) {
                    view.update(cx, |v, cx| v.select_all(cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ClearSelection, _, cx| {
                if let Some(view) = this.shown_mail().filter(|view| !view.read(cx).checked().is_empty()) {
                    view.update(cx, |v, cx| v.clear_selection(cx));
                } else if let Some(view) = this.shown_contacts(cx).filter(|view| !view.read(cx).checked().is_empty()) {
                    view.update(cx, |v, cx| v.clear_selection(cx));
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &NextConversation, _, cx| {
                this.on_mail_command(cx, |v, cx| v.select_adjacent(1, cx))
            }))
            .on_action(cx.listener(|this, _: &PreviousConversation, _, cx| {
                this.on_mail_command(cx, |v, cx| v.select_adjacent(-1, cx))
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                if let Some(view) = this.mail_for_command(cx) {
                    view.update(cx, |view, cx| view.focus_search(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.sync_now(None, cx)))
            .on_action(cx.listener(|this, _: &ShowMail, _, cx| this.show_mail(cx)))
            .on_action(cx.listener(|this, _: &ShowContacts, window, cx| this.show_contacts(window, cx)))
            .on_action(cx.listener(|this, _: &ShowCalendar, _, cx| this.show_calendar(cx)))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| this.show_files(window, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                if let Some(account) = this.current_account() {
                    this.open_settings(account.id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CheckForUpdates, window, cx| {
                this.show_settings(SettingsPage::About, window, cx);
                this.check_for_updates(cx);
            }))
            .on_action(cx.listener(|this, _: &NewContact, window, cx| {
                this.show_contacts(window, cx);
                if let Some((view, _)) = &this.contacts {
                    view.update(cx, |view, cx| view.new_contact(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &CalendarPrevious, _, cx| this.page_calendar(-1, cx)))
            .on_action(cx.listener(|this, _: &CalendarNext, _, cx| this.page_calendar(1, cx)))
            .on_action(cx.listener(|this, _: &CalendarToday, _, cx| {
                this.on_calendar_command(cx, |view, cx| view.go(0, cx));
            }))
            .on_action(cx.listener(|this, _: &CalendarDayView, _, cx| this.show_calendar_mode(CalendarMode::Day, cx)))
            .on_action(cx.listener(|this, _: &CalendarWeekView, _, cx| this.show_calendar_mode(CalendarMode::Week, cx)))
            .on_action(
                cx.listener(|this, _: &CalendarMonthView, _, cx| this.show_calendar_mode(CalendarMode::Month, cx)),
            )
            .on_action(cx.listener(|this, _: &CalendarYearView, _, cx| this.show_calendar_mode(CalendarMode::Year, cx)))
            .on_action(cx.listener(|this, _: &NewEvent, window, cx| {
                this.show_calendar(cx);
                if let Some(view) = &this.calendar {
                    view.update(cx, |view, cx| view.new_event(window, cx));
                }
            }))
    }

    pub(super) fn render_palette(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (state, _) = self.palette.as_ref()?;
        let theme = cx.theme();
        let weak = cx.entity().downgrade();
        let close = move |window: &mut Window, cx: &mut App| {
            weak.update(cx, |this, cx| this.close_palette(window, cx)).ok();
        };
        let close_too = close.clone();
        let command = commands::palette_groups(cx)
            .into_iter()
            .fold(Command::new(state), |command, group| command.group(group))
            .placeholder(t(cx, "cmd-placeholder"))
            .aria_label(t(cx, "cmd-palette"))
            .on_confirm(move |_, window, cx| close(window, cx))
            .on_cancel(move |window, cx| close_too(window, cx));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .pt(px(96.))
                .bg(theme.overlay)
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
                .child(
                    div()
                        .id("command-palette")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(t(cx, "cmd-palette"))
                        .w(px(560.))
                        .rounded_lg()
                        .shadow_lg()
                        .bg(theme.popover)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(command),
                )
                .into_any_element(),
        )
    }

    /// Requests from AI assistants that wait for the user, oldest first.
    pub fn mcp_requests(&self) -> &[Request] {
        &self.mcp_requests
    }

    pub fn refresh_mcp_requests(&mut self, cx: &mut Context<Self>) {
        let requests = match cx.global::<AppState>().core.pending_mcp_requests() {
            Ok(requests) => requests,
            Err(error) => {
                tracing::warn!(%error, "reading MCP requests failed");
                return;
            }
        };
        if requests != self.mcp_requests {
            self.mcp_requests = requests;
            cx.notify();
        }
    }

    /// Answers the oldest request of an assistant.
    pub fn decide_mcp_request(&mut self, approve: bool, cx: &mut Context<Self>) {
        let Some(request) = self.mcp_requests.first() else { return };
        if let Err(error) = cx.global::<AppState>().core.decide_mcp_request(&request.id, approve) {
            tracing::warn!(%error, "answering an MCP request failed");
        }
        self.refresh_mcp_requests(cx);
        if approve {
            // The assistant sends or deletes next; show it soon.
            let timer = cx.background_executor().timer(Duration::from_secs(3));
            cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| this.refresh_mail_view(cx)).ok();
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn render_mcp_request(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let request = self.mcp_requests.first()?;
        let account = self
            .accounts
            .iter()
            .find(|e| e.account.id == request.account)
            .map(|e| e.account.email.to_string())
            .unwrap_or_default();
        let message = match &request.action {
            Action::Send { to, subject, .. } => t_args(
                cx,
                "mcp-request-send",
                &[("subject", subject), ("recipients", &to.join(", ")), ("account", &account)],
            ),
            Action::Delete { subject, .. } => {
                t_args(cx, "mcp-request-delete", &[("subject", subject), ("account", &account)])
            }
            Action::CreateEvent { calendar, title, when } => t_args(
                cx,
                "mcp-request-create-event",
                &[("subject", title), ("date", when), ("name", calendar), ("account", &account)],
            ),
            Action::DeleteEvent { title, when, .. } => {
                t_args(cx, "mcp-request-delete-event", &[("subject", title), ("date", when), ("account", &account)])
            }
            Action::UpdateEvent { title, when, .. } => {
                t_args(cx, "mcp-request-update-event", &[("subject", title), ("date", when), ("account", &account)])
            }
            Action::AnswerInvitation { title, answer, .. } => {
                let answer = t(cx, &format!("mcp-answer-{answer}"));
                t_args(
                    cx,
                    "mcp-request-answer-invitation",
                    &[("subject", title), ("answer", &answer), ("account", &account)],
                )
            }
            Action::DeleteMailbox { name, .. } => {
                t_args(cx, "mcp-request-delete-mailbox", &[("name", name), ("account", &account)])
            }
            Action::DiscardDraft { subject, .. } => {
                t_args(cx, "mcp-request-discard-draft", &[("subject", subject), ("account", &account)])
            }
            Action::DeleteContact { name, .. } => {
                t_args(cx, "mcp-request-delete-contact", &[("name", name), ("account", &account)])
            }
            Action::SetVacation { enabled: true, subject } => {
                t_args(cx, "mcp-request-vacation-on", &[("subject", subject), ("account", &account)])
            }
            Action::SetVacation { enabled: false, .. } => {
                t_args(cx, "mcp-request-vacation-off", &[("account", &account)])
            }
            Action::SetFilters { count } => {
                t_args(cx, "mcp-request-filters", &[("count", &count.to_string()), ("account", &account)])
            }
            Action::DeleteFiles { names } => {
                t_args(cx, "mcp-request-delete-files", &[("names", &names.join(", ")), ("account", &account)])
            }
        };
        let more = (self.mcp_requests.len() > 1).then(|| {
            let count = (self.mcp_requests.len() - 1).to_string();
            div().text_sm().child(t_args(cx, "mcp-request-more", &[("count", &count)]))
        });
        let theme = cx.theme();
        Some(
            div()
                .id("mcp-request")
                .role(Role::Alert)
                .test_support()
                .aria_label(message.clone())
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .bg(theme.warning)
                .text_color(theme.warning_foreground)
                .child(div().flex_1().min_w_0().child(message))
                .children(more)
                .child(
                    Button::new("mcp-deny")
                        .label(t(cx, "mcp-deny"))
                        .on_click(cx.listener(|this, _, _, cx| this.decide_mcp_request(false, cx))),
                )
                .child(
                    Button::new("mcp-approve")
                        .primary()
                        .label(t(cx, "mcp-approve"))
                        .on_click(cx.listener(|this, _, _, cx| this.decide_mcp_request(true, cx))),
                )
                .into_any_element(),
        )
    }
}
