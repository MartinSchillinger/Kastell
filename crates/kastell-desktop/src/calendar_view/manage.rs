//! Managing calendars: visibility, colors, order, sharing.

use super::*;
use crate::text_size::sized;

impl CalendarView {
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
        let task = state.run_try(async move {
            for (owner, changes) in by_owner {
                core.update_calendars(&user, &owner, &changes).await?;
            }
            Ok(())
        });
        self.calendar_task(account, task, cx);
    }

    pub(super) fn change_calendar(
        &mut self,
        account: AccountId,
        id: &str,
        change: CalendarChange,
        cx: &mut Context<Self>,
    ) {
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
        let task = state.run_try(async move { core.set_default_calendar(&user, &id).await });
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
            let share =
                cx.new(|cx| i18n::placeholder(InputState::new(window, cx), "calendar-share-placeholder", window, cx));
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
        let task = state.run_try(async move { core.delete_calendar(&user, &id).await });
        self.calendar_task(managing.account, task, cx);
    }

    /// Looks up the names of the people a calendar is shared with, for the
    /// open settings.
    pub(super) fn load_share_names(&mut self, account: AccountId, ids: Vec<String>, cx: &mut Context<Self>) {
        let Some(user) = self.source(account).map(|s| s.account.clone()) else { return };
        if ids.is_empty() {
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run_try(async move { core.principal_names(&user, &ids).await });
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
        let task = state.run_try(async move { core.share_calendar(&user, &id, &email, Some(rights)).await });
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
        let task = state.run_try(async move { core.set_calendar_share(&user, &id, &principal, rights).await });
        self.share_task(account, task, cx);
    }

    /// Runs a change to sharing; errors get words of their own, since the
    /// server's directory may be closed or the address unknown.
    pub(super) fn share_task(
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
        let input =
            cx.new(|cx| i18n::placeholder(InputState::new(window, cx), "calendar-create-placeholder", window, cx));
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
        let task =
            state.run_try(async move { core.create_calendar(&user, &name, Some(&color), false).await.map(drop) });
        self.calendar_task(account, task, cx);
    }

    /// The settings of one calendar: colour, name, default, on/off, order
    /// and delete.
    pub(super) fn render_manage(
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
                    .size(sized(20.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(fill)
                    .when(chosen, |el| el.border_2().border_color(theme.foreground))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_color(account, &id, color, cx)))
                    .access_key(t(cx, key))
                    .minor(),
            );
        }
        let small =
            |id: &'static str, key: &str, cx: &App| Button::new(id).outline().smallest_button(cx).label(t(cx, key));
        let delete = (own && calendar.may_delete()).then(|| {
            if managing.confirm_delete {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_smallest(cx).child(t(cx, "calendar-delete-calendar-text")))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                Button::new("calendar-delete-calendar-confirm")
                                    .danger()
                                    .smallest_button(cx)
                                    .label(t(cx, "calendar-delete-calendar"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.delete_managed(cx)))
                                    .access_key(t(cx, "calendar-delete-calendar"))
                                    .available(!self.busy),
                            )
                            .child(
                                Button::new("calendar-delete-calendar-cancel")
                                    .ghost()
                                    .smallest_button(cx)
                                    .label(t(cx, "add-account-cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.ask_delete_calendar(cx)))
                                    .access_key(t(cx, "add-account-cancel")),
                            ),
                    )
                    .into_any_element()
            } else {
                Button::new("calendar-delete-calendar")
                    .ghost()
                    .smallest_button(cx)
                    .icon(Icon::new(IconName::Trash))
                    .label(t(cx, "calendar-delete-calendar"))
                    .on_click(cx.listener(|this, _, _, cx| this.ask_delete_calendar(cx)))
                    .access_key(t(cx, "calendar-delete-calendar"))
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
            .child(div().text_smallest(cx).font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-color")))
            .child(swatches)
            .when(own, |el| {
                el.child(div().text_smallest(cx).font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-name"))).child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&managing.name)
                                    .id("calendar-rename")
                                    .small()
                                    .aria_label(t(cx, "calendar-name"))
                                    .access_field(t(cx, "calendar-name")),
                            ),
                        )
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
                            .access_key(t(cx, "calendar-move-up"))
                    })
                    .child({
                        let id = id.clone();
                        Button::new("calendar-move-down")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ArrowDown))
                            .tooltip(t(cx, "calendar-move-down"))
                            .on_click(cx.listener(move |this, _, _, cx| this.move_calendar(account, &id, 1, cx)))
                            .access_key(t(cx, "calendar-move-down"))
                    }),
            )
            .when(own, |el| el.child(self.render_sharing(managing, cx)))
            .children(delete)
            .into_any_element()
    }

    /// Whom a calendar of the user's own is shared with, and a field to
    /// share it with someone else on the server.
    pub(super) fn render_sharing(&self, managing: &Managing, cx: &mut Context<Self>) -> AnyElement {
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
                    .child(div().flex_1().min_w_0().text_smallest(cx).truncate().child(name.clone()))
                    .child({
                        let principal = principal.clone();
                        Button::new(SharedString::from(format!("calendar-share-rights-{index}")))
                            .ghost()
                            .smallest_button(cx)
                            .label(t(cx, rights_key))
                            .tooltip(t_args(cx, "calendar-share-change", &[("name", &name)]))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.change_share(&principal, Some(other), cx)))
                            .access_key(t(cx, rights_key))
                            .available(!self.busy)
                    })
                    .child(
                        Button::new(SharedString::from(format!("calendar-share-remove-{index}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip(t_args(cx, "calendar-share-remove", &[("name", &name)]))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.change_share(&principal, None, cx)))
                            .access_key(t_args(cx, "calendar-share-remove", &[("name", &name)]))
                            .available(!self.busy),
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
            .child(div().text_smallest(cx).font_weight(FontWeight::MEDIUM).child(t(cx, "calendar-share")))
            .child(list)
            .child(
                Input::new(&managing.share)
                    .id("calendar-share-email")
                    .small()
                    .aria_label(t(cx, "calendar-share"))
                    .access_field(t(cx, "calendar-share")),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        Button::new("calendar-share-add-read")
                            .outline()
                            .smallest_button(cx)
                            .label(t(cx, "calendar-share-add-read"))
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.share_managed(ShareRights::Read, window, cx)),
                            )
                            .access_key(t(cx, "calendar-share-add-read"))
                            .available(!self.busy),
                    )
                    .child(
                        Button::new("calendar-share-add-write")
                            .outline()
                            .smallest_button(cx)
                            .label(t(cx, "calendar-share-add-write"))
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.share_managed(ShareRights::Write, window, cx)),
                            )
                            .access_key(t(cx, "calendar-share-add-write"))
                            .available(!self.busy),
                    ),
            )
            .into_any_element()
    }
}
