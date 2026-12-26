//! The message list: its header, search, filter row, rows and the
//! rows' quick actions.

use super::*;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::px;

use super::shown::Snooze;
use crate::format::DateGroup;
use crate::list_selection::ROW_PADDING;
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

impl MailView {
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

    /// What a list without rows says.
    fn empty_list_text(&self, cx: &App) -> SharedString {
        let key = match (self.searching.is_some(), self.options.filter) {
            (true, _) => "search-empty",
            (false, _) if self.snoozed => "snoozed-empty",
            (false, QuickFilter::All | QuickFilter::Pinned) => "list-empty",
            (false, QuickFilter::Unread) => "list-empty-unread",
            (false, QuickFilter::Flagged) => "list-empty-flagged",
        };
        t(cx, key)
    }

    pub(super) fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().id("message-list").role(Role::List).flex().flex_col();
        let rows = self.list_rows();
        if rows.is_empty() && self.is_loading() {
            list = list.child(loading::list(self.density, t(cx, "list-loading"), cx));
        } else if rows.is_empty() && self.failed_accounts().is_empty() {
            let text = self.empty_list_text(cx);
            list = list.child(div().p_4().text_sm().text_color(cx.theme().muted_foreground).child(text));
        }
        let look = self.list_look(cx);
        let headings = row_groups(&rows, look.now, &look.tz);
        for (row, heading) in rows.iter().zip(headings) {
            list = list.children(heading.map(|group| render_heading(group, cx)));
            list = list.child(self.render_row(row, &look, cx));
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
