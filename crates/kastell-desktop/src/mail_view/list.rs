//! The message list: its header, search, filter row, rows and the
//! rows' quick actions.

use super::*;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::{Rems, px};

use super::selection::RowKeys;
use super::shown::Snooze;
use crate::format::DateGroup;
use crate::list_selection::{ROW_GAP, ROW_PADDING, RowClick, RowMark};
use crate::text_size::sized;

/// The rows that share a heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowGroup {
    Pinned,
    Received(DateGroup),
}

/// The headings of a list: for each row the group that begins there. The
/// rows come newest first, so no group begins twice.
fn row_groups(rows: &[ListRow], now: Timestamp, tz: &TimeZone) -> Vec<Option<RowGroup>> {
    let mut current = None;
    rows.iter()
        .map(|ListRow { entry, pinned, snooze, .. }| {
            let received = |at: &str| Some(RowGroup::Received(DateGroup::of(at, now, tz)?));
            let group = match snooze {
                _ if *pinned => RowGroup::Pinned,
                None => received(&entry.email.received_at)?,
                Some(Snooze::Returned { at, .. }) => received(&at.to_string())?,
                // Its time says all there is to say.
                Some(Snooze::Until(_)) => return None,
            };
            (current.replace(group) != Some(group)).then_some(group)
        })
        .collect()
}

fn render_heading(group: RowGroup, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (key, title) = match group {
        RowGroup::Pinned => ("pinned".to_owned(), t(cx, "list-pinned")),
        RowGroup::Received(date) => (date.key(), date.title(cx.global::<I18n>()).into()),
    };
    div()
        .id(SharedString::from(format!("list-group-{key}")))
        .role(Role::Heading)
        .aria_level(2)
        .test_support()
        .aria_label(title.clone())
        .px(ROW_PADDING)
        .pt_3()
        .pb_1p5()
        .border_b_1()
        .border_color(theme.border)
        .text_smallest(cx)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted_foreground)
        .child(title)
        .into_any_element()
}

/// The size of the dot in the color of an account, with its rim.
const ACCOUNT_DOT: Rems = sized(12.);

/// The dot in the color the account has in the sidebar.
fn render_account_dot(account: &Account, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let name = SharedString::from(account.display_name.clone());
    div()
        .id("account")
        .role(Role::Image)
        .test_support()
        .aria_label(name.clone())
        .size(ACCOUNT_DOT)
        .rounded_full()
        .border_2()
        .border_color(theme.background)
        .bg(theme::avatar_color(theme, &account.email.to_string()))
        .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
}

impl MailView {
    /// The buttons that take the place of the time while the mouse is over a row.
    fn render_quick_actions(&self, email: &Email, key: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let actions = list_settings(cx).quick_actions;
        let pinned = self.is_pinned(key);
        let in_junk = self.in_junk();
        let has_archive = self.can_archive(&[key.to_owned()]);
        let flagged = email.is_flagged();
        let mut row = div()
            .id(SharedString::from(format!("quick-actions-{key}")))
            .role(Role::Toolbar)
            .test_support()
            .aria_label(t(cx, "quick-actions-label"))
            .flex()
            .items_center()
            .gap_0p5()
            .h_4();
        let mut any = false;
        for action in actions.iter() {
            let (icon, label) = match action {
                QuickAction::Reply => (IconName::Reply, "reader-reply"),
                QuickAction::ReplyAll => (IconName::ReplyAll, "reader-reply-all"),
                QuickAction::Read if email.is_unread() => (IconName::MailOpen, "selection-read"),
                QuickAction::Read => (IconName::Mail, "action-unread"),
                QuickAction::Flag if flagged => (IconName::StarFill, "action-unflag"),
                QuickAction::Flag => (IconName::Star, "action-flag"),
                // A search shows no pinned conversations on top.
                QuickAction::Pin if self.searching.is_some() || self.snoozed => continue,
                QuickAction::Pin if pinned => (IconName::PinOff, "action-unpin"),
                QuickAction::Pin => (IconName::Pin, "action-pin"),
                QuickAction::Archive if !has_archive => continue,
                QuickAction::Archive => (IconName::Archive, "action-archive"),
                QuickAction::Junk if in_junk => (IconName::ShieldCheck, "action-not-junk"),
                QuickAction::Junk => (IconName::ShieldAlert, "action-junk"),
                QuickAction::Delete => (IconName::Trash, "action-delete"),
            };
            any = true;
            let label = t(cx, label);
            let thread = key.to_owned();
            row = row.child(
                Button::new(SharedString::from(format!("quick-{}-{key}", action.as_str())))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(icon))
                    .accessibility_label(label.clone())
                    .tooltip(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // The row itself must not open the conversation.
                        cx.stop_propagation();
                        this.run_quick_action(action, thread.clone(), cx);
                    })),
            );
        }
        any.then(|| {
            row.with_animation(
                SharedString::from(format!("quick-in-{key}")),
                Animation::new(QUICK_FADE).with_easing(ease_in_out),
                |row, delta| row.opacity(delta),
            )
            .into_any_element()
        })
    }

    pub(super) fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let clear = self.searching.is_some().then(|| {
            Button::new("search-clear")
                .ghost()
                .small()
                .label(t(cx, "search-clear"))
                .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx)))
                .access_key(t(cx, "search-clear"))
        });
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div().flex_1().child(
                    Input::new(&self.search)
                        .id("search")
                        .aria_label(t(cx, "search-label"))
                        .prefix(Icon::new(IconName::Search).small().text_color(theme.muted_foreground))
                        .access_field(t(cx, "search-label")),
                ),
            )
            .children(clear)
    }

    /// The quick filters (all, unread, flagged) and the button for the view
    /// options. A search lists every match, so they hide meanwhile.
    pub(super) fn render_list_controls(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.searching.is_some() {
            return None;
        }
        let theme = cx.theme().clone();
        if self.snoozed {
            // Nobody should wait for a message that comes back only once
            // Kastell runs again.
            let hint = t(cx, "snoozed-hint");
            return (!self.list_rows().is_empty()).then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(self.render_select_all(cx))
                    .child(
                        div()
                            .id("snoozed-hint")
                            .role(Role::Paragraph)
                            .test_support()
                            .aria_label(hint.clone())
                            .flex_1()
                            .min_w_0()
                            .text_smallest(cx)
                            .text_color(theme.muted_foreground)
                            .child(hint),
                    )
                    .into_any_element()
            });
        }
        let options = self.options;
        let mut tabs = div()
            .id("list-filter")
            .role(Role::TabList)
            .test_support()
            .aria_label(t(cx, "list-filter"))
            .flex()
            .items_center()
            .gap_1();
        for filter in QuickFilter::ALL {
            let active = options.filter == filter;
            let label = t(cx, &format!("list-filter-{}", filter.as_str()));
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("list-filter-{}", filter.as_str())))
                    .pressable(cx)
                    .role(Role::Tab)
                    .test_support()
                    .aria_label(label.clone())
                    .aria_selected(active)
                    .px_2p5()
                    .py_1()
                    .rounded(theme.radius)
                    .text_sm()
                    .cursor_pointer()
                    .when(active, |el| {
                        el.bg(theme.secondary).text_color(theme.foreground).font_weight(FontWeight::MEDIUM)
                    })
                    .when(!active, |el| el.text_color(theme.muted_foreground).hover(|el| el.bg(theme.list_hover)))
                    .child(label)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_options(ListOptions { filter, ..this.options }, cx)),
                    )
                    .access_key(t(cx, &format!("list-filter-{}", filter.as_str())))
                    .minor(),
            );
        }
        let label = t(cx, "list-view");
        let menu = self.view_menu_open.then(|| self.render_view_menu(cx));
        Some(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .child(div().flex().items_center().gap_3().child(self.render_select_all(cx)).child(tabs))
                .child(
                    div()
                        .relative()
                        .child(
                            Button::new("list-view-options")
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::SlidersHorizontal))
                                .accessibility_label(label.clone())
                                .tooltip(label.clone())
                                .toggled(self.view_menu_open)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_view_menu(cx)))
                                .access_key(label)
                                .minor(),
                        )
                        .children(
                            menu.map(|menu| {
                                gpui_kit::deferred(div().absolute().top_full().right_0().mt_1().child(menu))
                            }),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The menu of the view options: density and grouping.
    pub(super) fn render_view_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let heading = |key: &str, cx: &mut Context<Self>| {
            div()
                .px_2()
                .pt_1()
                .pb_0p5()
                .text_smallest(cx)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(t(cx, key))
        };
        let item = |id: String, label: SharedString, checked: bool, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(id))
                .pressable(cx)
                .role(Role::MenuItemRadio)
                .test_support()
                .aria_label(label.clone())
                .aria_toggled(if checked { gpui_kit::Toggled::True } else { gpui_kit::Toggled::False })
                .flex()
                .items_center()
                .gap_2()
                .h(sized(30.))
                .px_2()
                .rounded(theme.radius)
                .text_sm()
                .cursor_pointer()
                .hover(|el| el.bg(theme.accent))
                .child(
                    div()
                        .size(sized(16.))
                        .flex_none()
                        .children(checked.then(|| Icon::new(IconName::Check).small().text_color(theme.primary))),
                )
                .child(label)
        };
        let mut menu = div()
            .id("list-view-menu")
            .role(Role::Menu)
            .test_support()
            .aria_label(t(cx, "list-view"))
            .w(sized(220.))
            .flex()
            .flex_col()
            .gap_0p5()
            .p_1()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_lg()
            // Clicks and the wheel stay in the menu; the rows below it must
            // not get them.
            .occlude()
            .child(crate::access_keys::cover())
            // A click anywhere else closes the menu.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.view_menu_open = false;
                cx.notify();
            }))
            .child(heading("list-density", cx));
        for density in Density::ALL {
            let label = t(cx, &format!("list-density-{}", density.as_str()));
            menu = menu.child(
                item(format!("list-density-{}", density.as_str()), label, self.density == density, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_density(density, cx)))
                    .access_key(t(cx, &format!("list-density-{}", density.as_str()))),
            );
        }
        menu = menu.child(div().h(px(1.)).my_1().bg(theme.border)).child(heading("list-conversations", cx));
        for grouped in [true, false] {
            let key = if grouped { "list-grouped" } else { "list-single" };
            menu =
                menu.child(
                    item(key.to_owned(), t(cx, key), self.options.grouped == grouped, cx)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_options(ListOptions { grouped, ..this.options }, cx)
                        }))
                        .access_key(t(cx, key)),
                );
        }
        menu.into_any_element()
    }

    /// The name of the mailbox and its unread count, or the search heading.
    pub(super) fn render_list_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        // The folders shown, as far as they are known.
        let shown = self.folders.iter().filter_map(|folder| {
            Some((folder, folder.mailboxes.iter().find(|mailbox| mailbox.id == folder.mailbox_id)?))
        });
        let title: SharedString = if self.searching.is_some() {
            t(cx, "search-results")
        } else if self.snoozed {
            t(cx, "sidebar-snoozed")
        } else if self.unified {
            t(cx, "sidebar-all-inboxes")
        } else {
            shown.clone().next().map(|(folder, mailbox)| folder.name_of(mailbox, cx)).unwrap_or_default()
        };
        let unread: u64 = shown.map(|(_, mailbox)| mailbox.unread_emails).sum();
        let unread = (self.searching.is_none() && !self.snoozed && unread > 0).then(|| {
            let count = unread.to_string();
            div()
                .id("list-unread")
                .aria_label(t_args(cx, "sidebar-unread", &[("count", &count)]))
                .px_2()
                .rounded_full()
                .bg(theme.secondary)
                .text_smallest(cx)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(count)
        });
        let border = theme.border;
        let sync = self.render_sync_button(cx);
        div()
            .id("list-bar")
            .role(Role::Toolbar)
            .test_support()
            .aria_label(t(cx, "mail-bar"))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .h(super::bar::BAR_HEIGHT)
            .flex_none()
            .px_4()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .id("list-title")
                            .test_support()
                            .when(!title.is_empty(), |el| {
                                el.role(Role::Heading).aria_level(1).aria_label(title.clone())
                            })
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .truncate()
                            .child(title.clone()),
                    )
                    .children(unread),
            )
            .child(sync)
    }

    pub(super) fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (now, tz) = (crate::clock::now(cx), TimeZone::system());
        let mut list = div().id("message-list").role(Role::List).flex().flex_col();
        let rows = self.list_rows();

        if rows.is_empty() && self.is_loading() {
            list = list.child(loading::list(self.density, t(cx, "list-loading"), cx));
        } else if rows.is_empty() && self.failed_accounts().is_empty() {
            let key = match (self.searching.is_some(), self.options.filter) {
                (true, _) => "search-empty",
                (false, _) if self.snoozed => "snoozed-empty",
                (false, QuickFilter::All) => "list-empty",
                (false, QuickFilter::Unread) => "list-empty-unread",
                (false, QuickFilter::Flagged) => "list-empty-flagged",
                (false, QuickFilter::Pinned) => "list-empty",
            };
            list = list.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(t(cx, key)));
        }
        let single = self.single_messages();
        let density = self.density;
        let compact = density == Density::Compact;
        let view = cx.entity().downgrade();
        // Pinned rows are tinted.
        let pinned_tint = theme.primary.opacity(0.06);
        let unread_tint = theme::unread_tint(&theme);
        let read_text = theme::read_text(&theme);
        let (open_text, open_muted) = (theme::open_row_text(&theme), theme::open_row_muted(&theme));
        let headings = row_groups(&rows, now, &tz);
        let one_account = self.by_account(self.checked.ids()).len() == 1;
        for (row, heading) in rows.iter().zip(headings) {
            list = list.children(heading.map(|group| render_heading(group, cx)));
            let &ListRow { folder, entry, pinned, snooze } = row;
            let email = &entry.email;
            let keys = RowKeys { thread: self.thread_key(row), email: self.key(folder.account.id, &email.id) };
            let RowKeys { thread: thread_key, email: email_key } = keys.clone();
            let menu_thread = thread_key.clone();
            // A conversation being loaded is marked at once.
            let open = match &self.opening {
                Some(opening) => *opening == thread_key,
                None => self.thread.as_ref().is_some_and(|t| t.key == thread_key),
            };
            let open = match (single, &self.selected_email) {
                (true, Some(chosen)) => open && *chosen == email_key,
                _ => open,
            };
            let mark = RowMark::of(open, &thread_key, &self.checked);
            let selected = mark != RowMark::Plain;
            let (read_text, muted) = match mark {
                RowMark::Open => (open_text, open_muted),
                _ => (read_text, theme.muted_foreground),
            };
            // Dragging a chosen row takes the whole selection along.
            let dragged = if self.checked.contains(&thread_key) {
                DraggedThreads {
                    account: one_account.then_some(folder.account.id),
                    threads: self.checked.ids().to_vec(),
                    label: t_args(cx, "selection-count", &[("count", &self.checked.len().to_string())]),
                }
            } else {
                DraggedThreads {
                    account: Some(folder.account.id),
                    threads: vec![thread_key.clone()],
                    label: email.subject.clone().unwrap_or_default().into(),
                }
            };
            let row_key = if single { &email_key } else { &thread_key };
            let row_id = if single { format!("list-email-{email_key}") } else { format!("thread-{thread_key}") };
            let unread = email.is_unread();
            let i18n = cx.global::<I18n>();
            let until = snooze.map(|snooze| format::return_time(snooze.until(), i18n, now, &tz));
            let date = SharedString::from(match (snooze, &until) {
                (Some(Snooze::Until(_)), Some(until)) => until.clone(),
                (Some(Snooze::Returned { at, .. }), _) => format::short_date(&at.to_string(), i18n, now, &tz),
                _ => format::short_date(&email.received_at, i18n, now, &tz),
            });
            let (sender, sender_key) =
                email.sender().map(|a| (a.display().to_owned(), a.email.clone())).unwrap_or_default();
            let subject = email.subject.clone().filter(|s| !s.trim().is_empty());
            let subject: SharedString = subject.map(Into::into).unwrap_or_else(|| t(cx, "list-no-subject"));
            let count = (entry.thread_size > 1).then(|| {
                div()
                    .text_smallest(cx)
                    .px_1p5()
                    .rounded_full()
                    .bg(theme.secondary)
                    .text_color(theme.muted_foreground)
                    .child(entry.thread_size.to_string())
                    .id(SharedString::from(format!("count-{}", email.id)))
                    .aria_label(t_args(cx, "list-thread-count", &[("count", &entry.thread_size.to_string())]))
            });
            // The dot sits in the padding in front of the avatar, so that the
            // unread rows line up as a column.
            let unread_dot = unread.then(|| {
                div()
                    .absolute()
                    .top_0()
                    .left(-(ROW_PADDING + theme::UNREAD_DOT) / 2.)
                    .map(|el| if compact { el.bottom_0() } else { el.h(theme::AVATAR_SIZE) })
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id(SharedString::from(format!("unread-{}", email.id)))
                            .role(Role::Image)
                            .test_support()
                            .aria_label(t(cx, "list-unread"))
                            .size(theme::UNREAD_DOT)
                            .rounded_full()
                            .bg(theme.primary),
                    )
            });
            let attachment = email.has_attachment.then(|| Icon::new(IconName::Paperclip).xsmall().text_color(muted));
            let flag = email.is_flagged().then(|| Icon::new(IconName::StarFill).small().text_color(theme.warning));
            let date_color = if unread { theme.primary } else { muted };
            let hovered = self.hovered_row.as_deref() == Some(row_id.as_str());
            let quick = if hovered { self.render_quick_actions(email, &thread_key, cx) } else { None };
            // The pin shows before the time; under the mouse the quick
            // actions take its place, with the one that unpins.
            let pin = (pinned && quick.is_none()).then(|| {
                div()
                    .id(SharedString::from(format!("pinned-{}", email.id)))
                    .role(Role::Image)
                    .test_support()
                    .flex_none()
                    .aria_label(t(cx, "list-pinned"))
                    .child(Icon::new(IconName::Pin).xsmall().text_color(theme.primary))
            });
            // So does the clock, which says that the time next to it is not
            // when the message was received.
            let clock = until.as_ref().filter(|_| quick.is_none()).map(|until| {
                let key = if matches!(snooze, Some(Snooze::Until(_))) { "list-snoozed" } else { "list-returned" };
                let label = t_args(cx, key, &[("time", until)]);
                div()
                    .id(SharedString::from(format!("snoozed-{}", email.id)))
                    .role(Role::Image)
                    .test_support()
                    .flex_none()
                    .aria_label(label.clone())
                    .child(Icon::new(IconName::Clock).xsmall().text_color(theme.primary))
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            });
            let just_left = self.left_row.as_deref() == Some(row_id.as_str());
            let (hover_key, number_id) = (row_id.clone(), row_id.clone());
            // The checkbox shows while the mouse is over the row or while
            // anything is chosen, in place of the avatar.
            let check = (hovered || !self.checked.is_empty()).then(|| self.render_row_check(&keys, &row_id, cx));
            // With messages of several accounts a dot says which account the row is from: on
            // the avatar, or below the date when there is none.
            let several = self.folders.len() > 1;
            let label = match several {
                true => format!("{subject}, {}", folder.account.display_name).into(),
                false => subject.clone(),
            };
            let account_dot = several.then(|| render_account_dot(&folder.account, cx));
            let (avatar_dot, line_dot) = if compact { (None, account_dot) } else { (account_dot, None) };
            let corner = theme::AVATAR_SIZE - ACCOUNT_DOT * 0.85;
            let avatar_dot = avatar_dot.map(|dot| div().absolute().top(corner).left(corner).child(dot));
            let leading = if compact { sized(16.) } else { theme::AVATAR_SIZE };
            let check_area = self.render_check_area(&keys, &row_id, ROW_PADDING + leading + ROW_GAP, cx);
            list = list.child(
                div()
                    .id(SharedString::from(row_id))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.hover_row(&hover_key, *hovered, cx)))
                    .pressable(cx)
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(label)
                    .flex()
                    .gap(ROW_GAP)
                    .px(ROW_PADDING)
                    .when(compact, |el| el.py_2())
                    .when(!compact, |el| el.py_3())
                    .relative()
                    // Older messages may come in above this one.
                    .children(
                        self.keep_place
                            .as_ref()
                            .filter(|(row, _)| row == row_key)
                            .map(|(_, bottom)| self.place_keeper(*bottom, cx)),
                    )
                    .border_b_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .when(unread && !selected, |el| el.bg(unread_tint))
                    .when(pinned && !selected, |el| el.bg(pinned_tint))
                    .when(mark == RowMark::Open, |el| el.text_color(open_text))
                    .map(|el| mark.show(el, open, &theme))
                    .child(check_area)
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w(leading)
                            .child(match (compact, check) {
                                (true, check) => {
                                    div().h_full().flex().items_center().children(check).into_any_element()
                                }
                                (false, Some(check)) => div()
                                    .size(theme::AVATAR_SIZE)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(check)
                                    .into_any_element(),
                                (false, None) => avatar(&sender, &sender_key, theme::AVATAR_SIZE, cx)
                                    .when(!unread, |el| el.opacity(theme::READ_AVATAR_OPACITY))
                                    .into_any_element(),
                            })
                            .children(avatar_dot)
                            .children(unread_dot),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .min_w_0()
                                            // Regular against bold: Segoe UI on Windows has no
                                            // medium weight and shows semibold for it.
                                            .font_weight(if unread { FontWeight::BOLD } else { FontWeight::NORMAL })
                                            .when(!unread, |el| el.text_color(read_text))
                                            .child({
                                                let contact = contact_for(&folder.contacts, &sender_key).cloned();
                                                let (name, address) = (sender.clone(), sender_key.clone());
                                                div()
                                                    .id(SharedString::from(format!("list-sender-{}", email.id)))
                                                    .truncate()
                                                    .child(sender)
                                                    .tooltip(move |window, cx| {
                                                        sender_tooltip(
                                                            contact.as_ref(),
                                                            &name,
                                                            &address,
                                                            None,
                                                            window,
                                                            cx,
                                                        )
                                                    })
                                            })
                                            .children(count),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .gap_1()
                                            .children(pin)
                                            .children(clock)
                                            .child(match quick {
                                                Some(actions) => actions,
                                                None => {
                                                    let shown = div()
                                                        .id(SharedString::from(format!("list-date-{}", email.id)))
                                                        .role(Role::Paragraph)
                                                        .test_support()
                                                        .aria_label(date.clone())
                                                        .flex_none()
                                                        .text_smallest(cx)
                                                        .text_color(date_color)
                                                        .when(unread, |el| el.font_weight(FontWeight::SEMIBOLD))
                                                        .child(date);
                                                    if just_left {
                                                        shown
                                                            .with_animation(
                                                                SharedString::from(format!("date-in-{}", email.id)),
                                                                Animation::new(QUICK_FADE).with_easing(ease_in_out),
                                                                |shown, delta| shown.opacity(delta),
                                                            )
                                                            .into_any_element()
                                                    } else {
                                                        shown.into_any_element()
                                                    }
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .truncate()
                                            .when(unread, |el| el.font_weight(FontWeight::SEMIBOLD))
                                            .when(!unread, |el| el.text_color(read_text))
                                            .child(subject),
                                    )
                                    .when(compact, |el| {
                                        el.children(attachment.clone()).children(flag.clone()).children(line_dot)
                                    }),
                            )
                            .when(!compact, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_start()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_sm()
                                                .text_color(muted)
                                                .when(density == Density::Medium, |el| el.truncate())
                                                .when(density == Density::Informative, |el| el.line_clamp(2))
                                                .child(one_line(&email.preview)),
                                        )
                                        .children(attachment)
                                        .children(flag),
                                )
                            }),
                    )
                    .aria_selected(selected)
                    .on_drag(dragged, |dragged, _, _, cx| {
                        let label = dragged.label.clone();
                        cx.new(|_| DragPreview(label))
                    })
                    .on_click(cx.listener(move |this, event: &gpui_kit::ClickEvent, _, cx| {
                        let click = RowClick::row(event.modifiers(), cx);
                        this.click_row(thread_key.clone(), email_key.clone(), click, cx)
                    }))
                    .context_menu({
                        let (view, thread) = (view.clone(), menu_thread);
                        move |menu, window, cx| list_menu(menu, &view, &thread, window, cx)
                    })
                    .access_number(number_id),
            );
        }
        // The scrollbar shows where in the list the view is. It stays on
        // screen in a gutter of its own, so it never covers the dates and
        // icons at the right end of the rows.
        let gutter = Scrollbar::width();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(
                div()
                    .id("message-scroll")
                    .role(Role::ScrollView)
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.list_scroll)
                    .pr(gutter)
                    .child(list)
                    .children(self.render_older(cx))
                    .children(self.render_elsewhere(cx)),
            )
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::vertical(&self.list_scroll)
                        .id("message-scrollbar")
                        .mode(ScrollbarMode::Always)
                        .viewport_from_layout(),
                ),
            )
    }

    /// Scrolls the list so that the row this is part of ends where it did
    /// before, `bottom` below the top of the list.
    fn place_keeper(&self, bottom: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, scroll) = (cx.entity().downgrade(), self.list_scroll.clone());
        gpui_kit::canvas(
            move |bounds, _, cx| {
                let mut offset = scroll.offset();
                let moved = bounds.bottom() - scroll.bounds().top() - offset.y - bottom;
                offset.y -= moved;
                scroll.set_offset(offset);
                cx.defer(move |cx| {
                    view.update(cx, |view, cx| {
                        view.keep_place = None;
                        cx.notify();
                    })
                    .ok();
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        // The line below the row belongs to it, too.
        .bottom(px(-1.))
    }

    /// The end of the list while there may be older conversations: loads
    /// them as soon as it scrolls into view, or when pressed.
    pub(super) fn render_older(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let older = self.older();
        if older == Older::None
            || self.searching.is_some()
            || self.folders.iter().all(|folder| folder.listing.is_empty())
        {
            return None;
        }
        let theme = cx.theme().clone();
        let label = t(cx, if older == Older::Loading { "list-older-loading" } else { "list-older" });
        let key_name = label.clone();
        let view = cx.entity().downgrade();
        // Seen inside the scrolled area: load the next page.
        let watcher = gpui_kit::canvas(
            move |bounds, window, cx| {
                if window.content_mask().bounds.intersects(&bounds) {
                    cx.defer(move |cx| {
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |view, cx| view.load_older(cx));
                        }
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        Some(
            div()
                .id("list-older")
                .pressable(cx)
                .role(Role::Button)
                .test_support()
                .aria_label(label.clone())
                .relative()
                .px_4()
                .py_3()
                .text_sm()
                .text_center()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|el| el.bg(theme.list_hover))
                .child(label)
                .child(watcher)
                .on_click(cx.listener(|this, _, _, cx| this.load_older(cx)))
                .access_key(key_name)
                .minor()
                .into_any_element(),
        )
    }

    /// Below the results of a search: the other accounts with matches in
    /// their local index, each a button that searches there.
    pub(super) fn render_elsewhere(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = self.searching.clone()?;
        if self.elsewhere.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let mut section = div()
            .id("search-elsewhere")
            .role(Role::Group)
            .test_support()
            .aria_label(t(cx, "search-elsewhere"))
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .child(div().text_smallest(cx).text_color(theme.muted_foreground).child(t(cx, "search-elsewhere")));
        for (account, name, count) in &self.elsewhere {
            let label = t_args(cx, "search-elsewhere-account", &[("account", name), ("count", &count.to_string())]);
            let (account, text) = (*account, text.clone());
            section =
                section.child(
                    div()
                        .id(SharedString::from(format!("search-in-{account}")))
                        .pressable(cx)
                        .role(Role::Button)
                        .test_support()
                        .aria_label(label.clone())
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(theme.radius)
                        .text_sm()
                        .cursor_pointer()
                        .hover(|el| el.bg(theme.list_hover))
                        .child(Icon::new(IconName::Search).small().text_color(theme.muted_foreground))
                        .child(label)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(MailViewEvent::SearchIn { account, text: text.clone() })
                        }))
                        .access_number(format!("search-in-{account}")),
                );
        }
        Some(section.into_any_element())
    }
}
