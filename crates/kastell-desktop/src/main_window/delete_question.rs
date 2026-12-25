//! The question before conversations are deleted for good. From anywhere but
//! the trash they go to the trash, which needs no question.

use super::*;
use crate::mail_view::DeleteForGood;
use crate::text_size::sized;

pub(super) struct DeleteQuestion {
    what: DeleteForGood,
    /// The button that deletes nothing.
    cancel: FocusHandle,
}

impl MainWindow {
    pub(super) fn ask_deleting(&mut self, what: DeleteForGood, window: &mut Window, cx: &mut Context<Self>) {
        let cancel = cx.focus_handle();
        // After the menu or the palette, which hand the focus back when they
        // close.
        window.defer(cx, {
            let cancel = cancel.clone();
            move |window, cx| window.focus(&cancel, cx)
        });
        self.delete_question = Some(DeleteQuestion { what, cancel });
        cx.notify();
    }

    pub(super) fn answer_deleting(&mut self, delete: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.delete_question.take() else { return };
        // Shortcuts keep working after the dialog is gone.
        window.focus(&self.focus_handle, cx);
        cx.notify();
        if !delete {
            return;
        }
        for (account, action) in question.what.actions {
            if let Some((view, _)) = &self.mail_view {
                view.update(cx, |view, cx| view.hide_leaving(account.id, &action, cx));
            }
            self.run_thread_action(account, action, cx);
        }
    }

    pub(super) fn render_delete_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let question = self.delete_question.as_ref()?;
        let what = &question.what;
        let theme = cx.theme().clone();
        let count = what.count.to_string();
        let title = match &what.subject {
            Some(subject) => t_args(cx, "delete-for-good-subject", &[("subject", subject)]),
            None => t_args(cx, "delete-for-good-count", &[("count", &count)]),
        };
        let text = t(cx, if what.others { "delete-for-good-others" } else { "delete-for-good-text" });
        Some(
            crate::modal::backdrop(cx)
                .child(
                    div()
                        .id("delete-question")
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
                        // Escape, which would otherwise end the choice.
                        .on_action(cx.listener(|this, _: &commands::ClearSelection, window, cx| {
                            this.answer_deleting(false, window, cx);
                        }))
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).line_clamp(3).child(title))
                        .child(div().text_sm().text_color(theme.muted_foreground).child(text))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("delete-question-cancel")
                                        .ghost()
                                        .track_focus(&question.cancel)
                                        .label(t(cx, "dialog-cancel"))
                                        .on_click(
                                            cx.listener(|this, _, window, cx| this.answer_deleting(false, window, cx)),
                                        )
                                        .access_key(t(cx, "dialog-cancel")),
                                )
                                .child(
                                    Button::new("delete-question-confirm")
                                        .danger()
                                        .label(t(cx, "delete-for-good"))
                                        .on_click(
                                            cx.listener(|this, _, window, cx| this.answer_deleting(true, window, cx)),
                                        )
                                        .access_key(t(cx, "delete-for-good")),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
