//! A row of the message list: a conversation or a single message.

use gpui_kit::component::Theme;
use gpui_kit::{Hsla, Rems, px};

use super::selection::RowKeys;
use super::shown::Snooze;
use super::*;
use crate::list_selection::{ROW_GAP, ROW_PADDING, RowClick, RowMark};
use crate::text_size::sized;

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

/// What all rows of the list have in common.
pub(super) struct ListLook {
    pub now: Timestamp,
    pub tz: TimeZone,
    theme: Theme,
    /// Rows are messages, not conversations.
    single: bool,
    /// The chosen rows are all of one account.
    one_account: bool,
}

/// A row as it looks now.
struct RowLook<'a> {
    row: &'a ListRow<'a>,
    keys: RowKeys,
    id: String,
    mark: RowMark,
    unread: bool,
    hovered: bool,
    /// The sender and subject of a message that was read.
    read_text: Hsla,
    /// What steps back: the preview and the date.
    muted: Hsla,
}

/// The dot of an unread message. It sits in the padding in front of the
/// avatar, so that the unread rows line up as a column.
fn render_unread_dot(email: &Email, compact: bool, cx: &App) -> impl IntoElement + use<> {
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
                .bg(cx.theme().primary),
        )
}

/// How many messages a conversation has, if there are several.
fn render_count(entry: &ListingEntry, cx: &App) -> Option<impl IntoElement + use<>> {
    let theme = cx.theme();
    let count = entry.thread_size.to_string();
    (entry.thread_size > 1).then(|| {
        div()
            .text_smallest(cx)
            .px_1p5()
            .rounded_full()
            .bg(theme.secondary)
            .text_color(theme.muted_foreground)
            .child(count.clone())
            .id(SharedString::from(format!("count-{}", entry.email.id)))
            .aria_label(t_args(cx, "list-thread-count", &[("count", &count)]))
    })
}

fn render_pin(email: &Email, cx: &App) -> impl IntoElement + use<> {
    div()
        .id(SharedString::from(format!("pinned-{}", email.id)))
        .role(Role::Image)
        .test_support()
        .flex_none()
        .aria_label(t(cx, "list-pinned"))
        .child(Icon::new(IconName::Pin).xsmall().text_color(cx.theme().primary))
}

/// The clock of a snoozed message, or of one that came back. It says that
/// the time next to it is not when the message was received.
fn render_clock(email: &Email, snooze: Snooze, until: &str, cx: &App) -> impl IntoElement + use<> {
    let key = if matches!(snooze, Snooze::Until(_)) { "list-snoozed" } else { "list-returned" };
    let label = t_args(cx, key, &[("time", until)]);
    div()
        .id(SharedString::from(format!("snoozed-{}", email.id)))
        .role(Role::Image)
        .test_support()
        .flex_none()
        .aria_label(label.clone())
        .child(Icon::new(IconName::Clock).xsmall().text_color(cx.theme().primary))
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
}

impl MailView {
    pub(super) fn list_look(&self, cx: &App) -> ListLook {
        ListLook {
            now: crate::clock::now(cx),
            tz: TimeZone::system(),
            theme: cx.theme().clone(),
            single: self.single_messages(),
            one_account: self.by_account(self.checked.ids()).len() == 1,
        }
    }

    fn row_look<'a>(&self, row: &'a ListRow<'a>, list: &ListLook) -> RowLook<'a> {
        let email = &row.entry.email;
        let keys = RowKeys { thread: self.thread_key(row), email: self.key(row.folder.account.id, &email.id) };
        let id = if list.single { format!("list-email-{}", keys.email) } else { format!("thread-{}", keys.thread) };
        let mark = RowMark::of(self.is_open_row(&keys, list), &keys.thread, &self.checked);
        let (read_text, muted) = match mark {
            RowMark::Open => (theme::open_row_text(&list.theme), theme::open_row_muted(&list.theme)),
            _ => (theme::read_text(&list.theme), list.theme.muted_foreground),
        };
        let hovered = self.hovered_row.as_deref() == Some(id.as_str());
        RowLook { row, keys, id, mark, unread: email.is_unread(), hovered, read_text, muted }
    }

    /// Whether the row is the one that is open. A conversation being loaded
    /// is marked at once.
    fn is_open_row(&self, keys: &RowKeys, list: &ListLook) -> bool {
        let open = match &self.opening {
            Some(opening) => *opening == keys.thread,
            None => self.thread.as_ref().is_some_and(|t| t.key == keys.thread),
        };
        match (list.single, &self.selected_email) {
            (true, Some(chosen)) => open && *chosen == keys.email,
            _ => open,
        }
    }

    /// What dragging a row takes along: a chosen one the whole selection.
    fn dragged_by(&self, look: &RowLook, list: &ListLook, cx: &App) -> DraggedThreads {
        let account = look.row.folder.account.id;
        if self.checked.contains(&look.keys.thread) {
            DraggedThreads {
                account: list.one_account.then_some(account),
                threads: self.checked.ids().to_vec(),
                label: t_args(cx, "selection-count", &[("count", &self.checked.len().to_string())]),
            }
        } else {
            DraggedThreads {
                account: Some(account),
                threads: vec![look.keys.thread.clone()],
                label: look.row.entry.email.subject.clone().unwrap_or_default().into(),
            }
        }
    }

    pub(super) fn render_row(&self, row: &ListRow, list: &ListLook, cx: &mut Context<Self>) -> AnyElement {
        let theme = &list.theme;
        let look = self.row_look(row, list);
        let compact = self.density == Density::Compact;
        let selected = look.mark != RowMark::Plain;
        let subject = row.entry.email.subject.clone().filter(|s| !s.trim().is_empty());
        let subject: SharedString = subject.map(Into::into).unwrap_or_else(|| t(cx, "list-no-subject"));
        // With messages of several accounts a dot says which account the row is from: on
        // the avatar, or below the date when there is none.
        let several = self.folders.len() > 1;
        let label = match several {
            true => format!("{subject}, {}", row.folder.account.display_name).into(),
            false => subject.clone(),
        };
        let account_dot = several.then(|| render_account_dot(&row.folder.account, cx).into_any_element());
        let (avatar_dot, line_dot) = if compact { (None, account_dot) } else { (account_dot, None) };
        let leading = if compact { sized(16.) } else { theme::AVATAR_SIZE };
        let row_key = if list.single { &look.keys.email } else { &look.keys.thread };
        let keeper = self.keep_place.as_ref().filter(|(row, _)| row == row_key);
        let keeper = keeper.map(|(_, bottom)| self.place_keeper(*bottom, cx));
        let check_area = self.render_check_area(&look.keys, &look.id, ROW_PADDING + leading + ROW_GAP, cx);
        let (hover_key, menu_thread) = (look.id.clone(), look.keys.thread.clone());
        let RowKeys { thread, email } = look.keys.clone();
        let view = cx.entity().downgrade();
        div()
            .id(SharedString::from(look.id.clone()))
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
            .children(keeper)
            .border_b_1()
            .border_color(theme.border)
            .cursor_pointer()
            .when(look.unread && !selected, |el| el.bg(theme::unread_tint(theme)))
            .when(row.pinned && !selected, |el| el.bg(theme.primary.opacity(0.06)))
            .when(look.mark == RowMark::Open, |el| el.text_color(theme::open_row_text(theme)))
            .map(|el| look.mark.show(el, self.is_open_row(&look.keys, list), theme))
            .child(check_area)
            .child(self.render_row_start(&look, leading, avatar_dot, cx))
            .child(self.render_row_text(&look, subject, line_dot, list, cx))
            .aria_selected(selected)
            .on_drag(self.dragged_by(&look, list, cx), |dragged, _, _, cx| {
                let label = dragged.label.clone();
                cx.new(|_| DragPreview(label))
            })
            .on_click(cx.listener(move |this, event: &gpui_kit::ClickEvent, _, cx| {
                let click = RowClick::row(event.modifiers(), cx);
                this.click_row(thread.clone(), email.clone(), click, cx)
            }))
            .context_menu(move |menu, window, cx| list_menu(menu, &view, &menu_thread, window, cx))
            .access_number(look.id)
            .into_any_element()
    }

    /// The avatar, or the checkbox while the mouse is over the row or while
    /// anything is chosen.
    fn render_row_start(
        &self,
        look: &RowLook,
        width: Rems,
        account_dot: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let email = &look.row.entry.email;
        let compact = self.density == Density::Compact;
        let check = (look.hovered || !self.checked.is_empty()).then(|| self.render_row_check(&look.keys, &look.id, cx));
        let corner = theme::AVATAR_SIZE - ACCOUNT_DOT * 0.85;
        let start = match (compact, check) {
            (true, check) => div().h_full().flex().items_center().children(check).into_any_element(),
            (false, Some(check)) => {
                div().size(theme::AVATAR_SIZE).flex().items_center().justify_center().child(check).into_any_element()
            }
            (false, None) => {
                let (name, address) = sender_of(email);
                avatar(&name, &address, theme::AVATAR_SIZE, cx)
                    .when(!look.unread, |el| el.opacity(theme::READ_AVATAR_OPACITY))
                    .into_any_element()
            }
        };
        div()
            .relative()
            .flex_none()
            .w(width)
            .child(start)
            .children(account_dot.map(|dot| div().absolute().top(corner).left(corner).child(dot)))
            .children(look.unread.then(|| render_unread_dot(email, compact, cx)))
    }

    /// The lines of a row: sender and date, subject, and the preview where
    /// the density has room for it.
    fn render_row_text(
        &self,
        look: &RowLook,
        subject: SharedString,
        account_dot: Option<AnyElement>,
        list: &ListLook,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let email = &look.row.entry.email;
        let (unread, read_text, muted) = (look.unread, look.read_text, look.muted);
        let density = self.density;
        let attachment = email.has_attachment.then(|| Icon::new(IconName::Paperclip).xsmall().text_color(muted));
        let flag = email.is_flagged().then(|| Icon::new(IconName::StarFill).small().text_color(list.theme.warning));
        let first_line = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(render_sender(look, cx))
            .child(self.render_row_end(look, list, cx));
        let second_line = div().flex().items_center().gap_2().child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .truncate()
                .when(unread, |el| el.font_weight(FontWeight::SEMIBOLD))
                .when(!unread, |el| el.text_color(read_text))
                .child(subject),
        );
        let lines = div().flex_1().min_w_0().flex().flex_col().gap_0p5().child(first_line);
        if density == Density::Compact {
            return lines.child(second_line.children(attachment).children(flag).children(account_dot));
        }
        let preview = div()
            .flex_1()
            .min_w_0()
            .text_sm()
            .text_color(muted)
            .when(density == Density::Medium, |el| el.truncate())
            .when(density == Density::Informative, |el| el.line_clamp(2))
            .child(one_line(&email.preview));
        lines
            .child(second_line)
            .child(div().flex().items_start().gap_2().child(preview).children(attachment).children(flag))
    }

    /// The right end of the first line: pin, clock and date. Under the
    /// mouse the quick actions take their place, with the one that unpins.
    fn render_row_end(&self, look: &RowLook, list: &ListLook, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ListRow { entry, pinned, snooze, .. } = *look.row;
        let email = &entry.email;
        let end = div().flex().flex_none().items_center().gap_1();
        let quick = if look.hovered { self.render_quick_actions(email, &look.keys.thread, cx) } else { None };
        if let Some(actions) = quick {
            return end.child(actions);
        }
        let i18n = cx.global::<I18n>();
        let until = snooze.map(|snooze| (snooze, format::return_time(snooze.until(), i18n, list.now, &list.tz)));
        let date = SharedString::from(match &until {
            Some((Snooze::Until(_), until)) => until.clone(),
            Some((Snooze::Returned { at, .. }, _)) => format::short_date(&at.to_string(), i18n, list.now, &list.tz),
            None => format::short_date(&email.received_at, i18n, list.now, &list.tz),
        });
        let date = div()
            .id(SharedString::from(format!("list-date-{}", email.id)))
            .role(Role::Paragraph)
            .test_support()
            .aria_label(date.clone())
            .flex_none()
            .text_smallest(cx)
            .text_color(if look.unread { list.theme.primary } else { look.muted })
            .when(look.unread, |el| el.font_weight(FontWeight::SEMIBOLD))
            .child(date);
        let just_left = self.left_row.as_deref() == Some(look.id.as_str());
        let date = if just_left {
            date.with_animation(
                SharedString::from(format!("date-in-{}", email.id)),
                Animation::new(QUICK_FADE).with_easing(ease_in_out),
                |shown, delta| shown.opacity(delta),
            )
            .into_any_element()
        } else {
            date.into_any_element()
        };
        end.children(pinned.then(|| render_pin(email, cx)))
            .children(until.map(|(snooze, until)| render_clock(email, snooze, &until, cx)))
            .child(date)
    }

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
}

/// The name and the address of who sent a message.
fn sender_of(email: &Email) -> (String, String) {
    email.sender().map(|a| (a.display().to_owned(), a.email.clone())).unwrap_or_default()
}

fn render_sender(look: &RowLook, cx: &App) -> impl IntoElement + use<> {
    let ListRow { folder, entry, .. } = *look.row;
    let (name, address) = sender_of(&entry.email);
    let contact = contact_for(&folder.contacts, &address).cloned();
    div()
        .flex()
        .items_center()
        .gap_1()
        .min_w_0()
        // Regular against bold: Segoe UI on Windows has no medium weight and
        // shows semibold for it.
        .font_weight(if look.unread { FontWeight::BOLD } else { FontWeight::NORMAL })
        .when(!look.unread, |el| el.text_color(look.read_text))
        .child(
            div()
                .id(SharedString::from(format!("list-sender-{}", entry.email.id)))
                .truncate()
                .child(name.clone())
                .tooltip(move |window, cx| sender_tooltip(contact.as_ref(), &name, &address, None, window, cx)),
        )
        .children(render_count(entry, cx))
}
