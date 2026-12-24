//! The action bar: one row across the message list and the reader. On the
//! list's side the folder's name and "Sync now"; on the reader's side the
//! actions for the open conversation (see `thread.rs`), or an empty row of
//! the same height, so the bar runs through.

use std::time::{Duration, SystemTime};

use super::*;
use crate::text_size::sized;
use gpui_kit::Rems;

/// The height of the bar on both sides.
pub const BAR_HEIGHT: Rems = sized(52.);

impl MailView {
    /// Whether the reader shows a conversation with its own toolbar.
    pub(super) fn reader_has_toolbar(&self) -> bool {
        self.checked.is_empty() && self.opening.is_none() && self.thread.is_some()
    }

    /// The reader's part of the bar while no conversation is open.
    pub(super) fn render_reader_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let title = (!self.checked.is_empty()).then(|| {
            let count = self.checked.len().to_string();
            div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(t_args(
                cx,
                "selection-count",
                &[("count", &count)],
            ))
        });
        div()
            .id("reader-bar")
            .role(Role::Toolbar)
            .test_support()
            .aria_label(t(cx, "mail-bar"))
            .flex()
            .items_center()
            .h(BAR_HEIGHT)
            .flex_none()
            .px_4()
            .border_b_1()
            .border_color(theme.border)
            .children(title)
            .into_any_element()
    }

    /// Syncs the account now: the push connection starts over too.
    pub fn sync_now(&mut self, cx: &mut Context<Self>) {
        cx.global::<AppState>().sync.sync_now(self.account.id);
        cx.notify();
    }

    /// The "Sync now" button, turning while a round runs.
    pub(super) fn render_sync_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let status = cx.global::<AppState>().sync.status(self.account.id);
        let label = t(cx, "sync-now");
        let tooltip = sync_tooltip(&status, SystemTime::now(), cx);
        let failed = status.error.is_some() && !status.running;
        let theme = cx.theme();
        Button::new("sync-now")
            .ghost()
            .small()
            .icon(
                Icon::new(if failed { IconName::TriangleAlert } else { IconName::RefreshCw })
                    .when(failed, |icon| icon.text_color(theme.danger)),
            )
            .loading(status.running)
            .accessibility_label(label)
            .tooltip(tooltip)
            .on_click(cx.listener(|this, _, _, cx| this.sync_now(cx)))
            .into_any_element()
    }
}

/// What the button says when the mouse rests on it: what it does, and
/// when the last sync ended or why it failed.
fn sync_tooltip(status: &kastell_core::sync::SyncStatus, now: SystemTime, cx: &App) -> SharedString {
    let action = t(cx, "sync-now");
    let detail = if status.running {
        t(cx, "sync-running")
    } else if let Some(error) = &status.error {
        t_args(cx, "sync-failed", &[("details", &toast::error_text(error, cx))])
    } else if let Some(at) = status.last_synced {
        let minutes = now.duration_since(at).unwrap_or(Duration::ZERO).as_secs() / 60;
        t_args(cx, "sync-last", &[("count", &minutes.to_string())])
    } else {
        return action;
    };
    format!("{action}\n{detail}").into()
}
