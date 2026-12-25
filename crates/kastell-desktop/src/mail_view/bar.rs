//! The action bar: one row across the message list and the reader. On the
//! list's side the folder's name and "Sync now"; on the reader's side the
//! actions for the open conversation (see `thread.rs`), or an empty row of
//! the same height, so the bar runs through.

use std::time::{Duration, SystemTime};

use super::*;
use crate::text_size::sized;
use gpui_kit::Rems;
use kastell_core::sync::SyncStatus;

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

    /// Syncs the accounts of the list now: the push connections start over too.
    pub fn sync_now(&mut self, cx: &mut Context<Self>) {
        let sync = cx.global::<AppState>().sync.clone();
        for account in self.accounts() {
            sync.sync_now(account.id);
        }
        self.retry(cx);
        cx.notify();
    }

    /// The "Sync now" button, turning while a round runs.
    pub(super) fn render_sync_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let sync = &cx.global::<AppState>().sync;
        let accounts: Vec<(&str, SyncStatus)> =
            self.accounts().map(|account| (account.display_name.as_str(), sync.status(account.id))).collect();
        let running = accounts.iter().any(|(_, status)| status.running);
        let failed = !running && accounts.iter().any(|(_, status)| status.error.is_some());
        let label = t(cx, "sync-now");
        let tooltip = sync_tooltip(&accounts, SystemTime::now(), cx);
        let theme = cx.theme();
        Button::new("sync-now")
            .ghost()
            .small()
            .icon(
                Icon::new(if failed { IconName::TriangleAlert } else { IconName::RefreshCw })
                    .when(failed, |icon| icon.text_color(theme.danger)),
            )
            .loading(running)
            .accessibility_label(label.clone())
            .tooltip(tooltip)
            .on_click(cx.listener(|this, _, _, cx| this.sync_now(cx)))
            .access_key(label)
            .minor()
            .into_any_element()
    }
}

/// What the button says when the mouse rests on it: what it does, and
/// when the last sync ended or why it failed. With several accounts it names
/// those that failed, and the one that was synced longest ago counts.
fn sync_tooltip(accounts: &[(&str, SyncStatus)], now: SystemTime, cx: &App) -> SharedString {
    let action = t(cx, "sync-now");
    let failed: Vec<SharedString> = accounts
        .iter()
        .filter_map(|(name, status)| {
            let details = toast::error_text(status.error.as_ref()?, cx);
            Some(match accounts.len() {
                1 => t_args(cx, "sync-failed", &[("details", &details)]),
                _ => t_args(cx, "error-account", &[("account", name), ("details", &details)]),
            })
        })
        .collect();
    // One that was never synced says nothing about when.
    let last: Option<Vec<SystemTime>> = accounts.iter().map(|(_, status)| status.last_synced).collect();
    let detail = if accounts.iter().any(|(_, status)| status.running) {
        t(cx, "sync-running").to_string()
    } else if !failed.is_empty() {
        failed.join("\n")
    } else if let Some(at) = last.and_then(|last| last.into_iter().min()) {
        let minutes = now.duration_since(at).unwrap_or(Duration::ZERO).as_secs() / 60;
        t_args(cx, "sync-last", &[("count", &minutes.to_string())]).to_string()
    } else {
        return action;
    };
    format!("{action}\n{detail}").into()
}
