//! The overview of all shortcuts (F1).

use super::*;
use crate::commands::Group;
use crate::shortcut_settings::{ShortcutSettings, shown, text};
use gpui_kit::px;

pub(super) struct ShortcutsDialog {
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl MainWindow {
    pub fn has_shortcuts_dialog(&self) -> bool {
        self.shortcuts_dialog.is_some()
    }

    /// Shows the overview, or closes it.
    pub(super) fn toggle_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts_dialog.is_some() {
            self.close_shortcuts(window, cx);
            return;
        }
        let focus = cx.focus_handle();
        // After the palette, which hands the focus back when it closes.
        window.defer(cx, {
            let focus = focus.clone();
            move |window, cx| window.focus(&focus, cx)
        });
        self.shortcuts_dialog = Some(ShortcutsDialog { focus, scroll: ScrollHandle::new() });
        cx.notify();
    }

    pub(super) fn close_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts_dialog.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    pub(super) fn render_shortcuts_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.shortcuts_dialog.as_ref()?;
        let theme = cx.theme().clone();
        let settings = crate::settings_file::get::<ShortcutSettings>(cx);
        let title = t(cx, "shortcuts-title");
        let group = |group: Group, cx: &App| {
            let rows = group.commands().filter_map(|command| {
                let keys = settings.keys(command);
                let name = command.name(cx);
                let list = keys.iter().map(|keys| text(keys)).collect::<Vec<_>>().join(", ");
                (!keys.is_empty()).then(|| {
                    div()
                        .id(SharedString::from(format!("overview-{}", command.id)))
                        .role(Role::ListItem)
                        .test_support()
                        .aria_label(t_args(cx, "shortcuts-command", &[("command", &name), ("keys", &list)]))
                        .flex()
                        .items_center()
                        .gap_1()
                        .py_1()
                        .text_sm()
                        .child(div().flex_1().min_w_0().child(name))
                        .children(keys.iter().filter_map(|keys| shown(keys)))
                })
            });
            let label = group.label(cx);
            div()
                .id(SharedString::from(format!("overview-{group:?}")))
                .role(Role::List)
                .test_support()
                .aria_label(label.clone())
                .flex()
                .flex_col()
                .child(div().pb_1().font_weight(FontWeight::SEMIBOLD).child(label))
                .children(rows)
        };
        let hint = t_args(cx, "shortcuts-access-keys", &[("keys", crate::access_keys::KEY_NAME)]);
        // Two columns of about the same height.
        let column = |groups: &[Group], cx: &App| {
            // Commands without a shortcut are not listed.
            let listed = |g: &&Group| g.commands().any(|command| !settings.keys(command).is_empty());
            let groups = groups.iter().filter(listed).map(|g| group(*g, cx));
            div().flex_1().min_w_0().flex().flex_col().gap_5().children(groups)
        };
        let scroll = dialog.scroll.clone();
        let list = div()
            .id("shortcuts-list")
            .role(Role::Group)
            .test_support()
            .aria_label(title.clone())
            .track_focus(&dialog.focus)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&dialog.scroll)
            .on_key_down(move |event: &gpui_kit::KeyDownEvent, window, _| {
                let page = scroll.bounds().size.height * 0.9;
                let step = match event.keystroke.key.as_str() {
                    "down" => window.line_height() * -2.,
                    "up" => window.line_height() * 2.,
                    "pagedown" => -page,
                    "pageup" => page,
                    _ => return,
                };
                let mut offset = scroll.offset();
                offset.y = (offset.y + step).clamp(-scroll.max_offset().y, px(0.));
                scroll.set_offset(offset);
                window.refresh();
            })
            .flex()
            .gap_8()
            .px_6()
            .child(column(&[Group::Mail, Group::Write], cx))
            .child(column(&[Group::Go, Group::Create, Group::Calendar, Group::Window], cx));
        Some(
            crate::modal::backdrop(cx)
                .p_6()
                .child(
                    div()
                        .id("shortcuts-dialog")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(title.clone())
                        .w(sized(860.))
                        .max_w_full()
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .py_5()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .shadow_lg()
                        // Escape
                        .on_action(cx.listener(|this, _: &commands::ClearSelection, window, cx| {
                            this.close_shortcuts(window, cx);
                        }))
                        .child(
                            div()
                                .px_6()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                                .child(
                                    div()
                                        .id("shortcuts-access-keys")
                                        .role(Role::Paragraph)
                                        .test_support()
                                        .aria_label(hint.clone())
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(hint),
                                ),
                        )
                        .child(list)
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .px_6()
                                .child(
                                    Button::new("shortcuts-change")
                                        .ghost()
                                        .label(t(cx, "shortcuts-change"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_shortcuts(window, cx);
                                            this.show_settings(SettingsPage::Shortcuts, window, cx);
                                        }))
                                        .access_key(t(cx, "shortcuts-change")),
                                )
                                .child(
                                    Button::new("shortcuts-close")
                                        .primary()
                                        .label(t(cx, "dialog-close"))
                                        .on_click(cx.listener(|this, _, window, cx| this.close_shortcuts(window, cx)))
                                        .access_key(t(cx, "dialog-close")),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
