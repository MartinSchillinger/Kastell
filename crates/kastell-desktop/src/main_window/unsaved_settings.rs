//! What was typed in the settings of accounts and is not saved: it stays
//! while the user is elsewhere, and Kastell says so.

use super::settings::page_name;
use super::*;

/// How long the way back is offered.
pub const UNSAVED_NOTICE: Duration = Duration::from_secs(10);

pub(super) struct UnsavedNotice {
    text: SharedString,
    page: SettingsPage,
    _timer: Task<()>,
}

impl MainWindow {
    /// The pages with something that is not saved, in the order of the menu.
    pub(super) fn unsaved_settings(&self, cx: &App) -> Vec<(AccountId, AccountPage)> {
        let accounts = self.accounts.iter().map(|entry| entry.account.id);
        let views = accounts.filter_map(|id| Some((id, self.account_settings(id)?.read(cx))));
        views.flat_map(|(id, view)| view.unsaved(cx).into_iter().map(move |page| (id, page))).collect()
    }

    /// Shows a settings page, or with `None` something else than the
    /// settings. Passwords typed for an account do not wait there.
    pub(super) fn set_settings_page(&mut self, page: Option<SettingsPage>, cx: &mut Context<Self>) {
        let before = std::mem::replace(&mut self.settings_page, page);
        cx.notify();
        let account = |page: Option<SettingsPage>| match page {
            Some(SettingsPage::Account(id, _)) => Some(id),
            _ => None,
        };
        let left = account(before).filter(|id| account(page) != Some(*id));
        if page.is_some() {
            self.unsaved_notice = None;
        }
        if !page.is_some_and(SettingsPage::is_general) {
            self.close_settings_detail(cx);
        }
        let closed = before.is_some() && page.is_none();
        if left.is_none() && !closed {
            return;
        }
        let (window, this) = (self.window, cx.weak_entity());
        // The window may be in the middle of an update.
        cx.defer(move |cx| {
            let view = left.and_then(|id| this.read_with(cx, |this, _| this.account_settings(id).cloned()).ok()?);
            if let Some(view) = view {
                // Without the window, its fields are gone as well.
                window.update(cx, |_, window, cx| view.update(cx, |view, cx| view.leave(window, cx))).ok();
            }
            this.update(cx, |this, cx| {
                if closed && this.settings_page.is_none() {
                    this.say_unsaved(cx);
                }
            })
            .ok(); // the window is gone
        });
    }

    /// Saves the names of accounts as typed, as leaving their field does.
    pub(super) fn save_account_names(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (view, _) in self.account_settings.values() {
            view.update(cx, |view, cx| view.rename(window, cx));
        }
    }

    /// The user leaves the settings: something there is not saved yet.
    fn say_unsaved(&mut self, cx: &mut Context<Self>) {
        let unsaved = self.unsaved_settings(cx);
        let Some((account, page)) = unsaved.first().copied() else { return };
        let several = self.accounts.len() > 1;
        let names = unsaved.iter().map(|(id, page)| {
            let page = t(cx, page_name(*page).1);
            let account = self.accounts.iter().find(|entry| entry.account.id == *id).filter(|_| several);
            account.map_or_else(|| page.to_string(), |entry| format!("{page} ({})", entry.account.display_name))
        });
        let names = names.collect::<Vec<_>>().join(", ");
        let timer = cx.background_executor().timer(UNSAVED_NOTICE);
        let _timer = cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                this.unsaved_notice = None;
                cx.notify();
            })
            .ok(); // the window is gone, and the notice with it
        });
        self.unsaved_notice = Some(UnsavedNotice {
            text: t_args(cx, "settings-left-unsaved", &[("names", &names)]),
            page: SettingsPage::Account(account, page),
            _timer,
        });
        cx.notify();
    }

    pub(super) fn render_unsaved_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.unsaved_notice.as_ref()?;
        let page = notice.page;
        let label = t(cx, "settings-go-back");
        let back = Button::new("unsaved-back")
            .label(label.clone())
            .on_click(cx.listener(move |this, _, window, cx| this.show_settings(page, window, cx)))
            .access_key(label);
        Some(bottom_notice("unsaved-notice", notice.text.clone(), Some(back), cx))
    }

    /// Shows the first page with something unsaved.
    pub(super) fn show_unsaved_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((account, page)) = self.unsaved_settings(cx).first().copied() {
            self.show_settings(SettingsPage::Account(account, page), window, cx);
        }
    }

    pub(super) fn discard_unsaved_settings(&mut self, cx: &mut Context<Self>) {
        for (id, _) in self.unsaved_settings(cx) {
            self.account_settings.remove(&id);
            if matches!(self.settings_page, Some(SettingsPage::Account(shown, _)) if shown == id) {
                self.set_settings_page(None, cx);
            }
        }
        self.unsaved_notice = None;
    }

    /// Saving failed, and only its section says why. The user may not see it.
    pub(super) fn setting_not_saved(
        &self,
        account: AccountId,
        page: AccountPage,
        why: &SharedString,
        cx: &mut Context<Self>,
    ) {
        let shown = matches!(self.settings_page, Some(SettingsPage::Account(shown, _)) if shown == account);
        if shown && self.account_settings(account).is_some_and(|view| view.read(cx).is_in_view(page)) {
            return;
        }
        let entry = self.accounts.iter().find(|entry| entry.account.id == account);
        let name = entry.map(|entry| entry.account.display_name.clone()).unwrap_or_default();
        toast::error(t_args(cx, "error-account", &[("account", &name), ("details", why)]), cx);
    }
}
