//! The dialog that asks for the folder to move conversations to, for the
//! keyboard: typing narrows the list down, Enter moves.

use super::*;
use gpui_kit::component::command::CommandItem;

pub(super) struct MoveDialog {
    /// The list the conversations are in.
    view: Entity<MailView>,
    thread_ids: Vec<String>,
    /// The folders in the order shown, with their ids.
    folders: Vec<(String, SharedString, Option<MailboxRole>)>,
    state: Entity<CommandState>,
}

/// The name of a folder after those it is in, such as "Projects / 2026".
pub(super) fn full_name(mailbox: &Mailbox, all: &[Mailbox], cx: &App) -> SharedString {
    let mut names = vec![folder_name(mailbox, all, cx).to_string()];
    let mut inner = mailbox;
    // A server could name a folder as its own parent.
    while let Some(outer) = inner.parent_id.as_ref().and_then(|id| all.iter().find(|m| m.id == *id))
        && names.len() < all.len()
    {
        names.push(folder_name(outer, all, cx).to_string());
        inner = outer;
    }
    names.reverse();
    names.join(" / ").into()
}

impl MainWindow {
    /// Asks for the folder to move the chosen conversations to, or the open
    /// one.
    pub(super) fn open_move_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.mail_in_front(cx) else {
            cx.propagate();
            return;
        };
        let mail = view.read(cx);
        let thread_ids = mail.command_targets();
        if thread_ids.is_empty() {
            return;
        }
        let folders = mail
            .move_targets(&thread_ids)
            .into_iter()
            .map(|mailbox| (mailbox.id.clone(), full_name(mailbox, mail.mailboxes(), cx), mailbox.role))
            .collect();
        let state = cx.new(|cx| CommandState::new(window, cx));
        // After the palette, which hands the focus back when it closes.
        window.defer(cx, {
            let state = state.clone();
            move |window, cx| state.update(cx, |state, cx| state.focus(window, cx))
        });
        self.move_dialog = Some(MoveDialog { view, thread_ids, folders, state });
        cx.notify();
    }

    pub fn has_move_dialog(&self) -> bool {
        self.move_dialog.is_some()
    }

    pub(super) fn close_move_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.move_dialog.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn move_to(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(MoveDialog { view, thread_ids, folders, .. }) = self.move_dialog.take() else { return };
        window.focus(&self.focus_handle, cx);
        cx.notify();
        // Something else may have opened another list meanwhile.
        let shown = self.mail_view.as_ref().is_some_and(|(shown, _)| *shown == view);
        if let Some((folder, ..)) = folders.into_iter().nth(row).filter(|_| shown) {
            view.update(cx, |view, cx| view.move_threads(thread_ids, folder, cx));
        }
    }

    pub(super) fn render_move_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.move_dialog.as_ref()?;
        let theme = cx.theme();
        let title = t(cx, "action-move");
        let (confirm, cancel) = (cx.entity().downgrade(), cx.entity().downgrade());
        let items = dialog
            .folders
            .iter()
            .map(|(_, name, role)| CommandItem::new().label(name.clone()).icon(Icon::new(mailbox_icon(*role))));
        let list = Command::new(&dialog.state)
            .items(items)
            .placeholder(t(cx, "move-placeholder"))
            .aria_label(title.clone())
            .on_confirm(move |index, window, cx| {
                confirm.update(cx, |this, cx| this.move_to(index.row, window, cx)).ok();
            })
            .on_cancel(move |window, cx| {
                cancel.update(cx, |this, cx| this.close_move_dialog(window, cx)).ok();
            });
        Some(
            crate::modal::backdrop(cx)
                .items_start()
                .pt(sized(96.))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_move_dialog(window, cx)))
                .child(
                    div()
                        .id("move-dialog")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(title)
                        .w(sized(480.))
                        .rounded_lg()
                        .shadow_lg()
                        .bg(theme.popover)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // Escape closes the dialog, but the conversations stay
                        // chosen.
                        .on_action(|_: &commands::ClearSelection, _, _| {})
                        .child(list),
                )
                .into_any_element(),
        )
    }
}
