//! The notice at the bottom that a change in the settings is saved, and
//! "Undo" for it.

use super::*;
use crate::settings_change::{SettingChange, Undo, Undone};

/// How long a change can be taken back with one click.
pub const UNDO_SETTING: Duration = Duration::from_secs(10);

/// How long the notice stays that says what "Undo" came to.
const SHORT: Duration = Duration::from_secs(5);

/// How long "Undo" is there again after it did not work: the server may
/// take a while to come back.
const RETRY_SETTING: Duration = Duration::from_secs(60);

pub(super) struct SettingNotice {
    control: Option<SharedString>,
    text: SharedString,
    undo: Option<Undo>,
    shown: u64,
    /// `None` while "Undo" is at work.
    _timer: Option<Task<()>>,
}

impl SettingNotice {
    /// When it came up, if it has something to undo.
    pub(super) fn can_undo(&self) -> Option<u64> {
        self.undo.is_some().then_some(self.shown)
    }
}

impl MainWindow {
    /// Says that a change is saved. It takes the place of the one before,
    /// which can no longer be taken back.
    pub(crate) fn show_setting_saved(&mut self, change: SettingChange, cx: &mut Context<Self>) {
        let SettingChange { control, text, undo } = change;
        let earlier = self.setting_notice.take().filter(|notice| control.is_some() && notice.control == control);
        let undo = match (undo, earlier.and_then(|notice| notice.undo)) {
            (Some(undo), Some(earlier)) => undo.with(earlier),
            (undo, _) => undo,
        };
        let text = text.unwrap_or_else(|| t(cx, "setting-saved"));
        self.show_setting_notice(control, text, undo, Some(UNDO_SETTING), cx);
    }

    pub(crate) fn forget_setting_saved(&mut self, cx: &mut Context<Self>) {
        self.setting_notice = None;
        cx.notify();
    }

    fn show_setting_notice(
        &mut self,
        control: Option<SharedString>,
        text: SharedString,
        undo: Option<Undo>,
        duration: Option<Duration>,
        cx: &mut Context<Self>,
    ) {
        let _timer = duration.map(|duration| {
            let timer = cx.background_executor().timer(duration);
            cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| this.forget_setting_saved(cx)).ok(); // the window is gone, and the notice with it
            })
        });
        let shown = self.next_notice();
        self.setting_notice = Some(SettingNotice { control, text, undo, shown, _timer });
        cx.notify();
    }

    /// Takes back the change the notice is about.
    pub fn undo_setting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A theme that is still being edited belongs to what is undone.
        if let Some(change) = self.themes_view().cloned().and_then(|themes| themes.update(cx, ThemesView::finish)) {
            self.show_setting_saved(change, cx);
        }
        let Some(SettingNotice { control, text, undo: Some(undo), .. }) =
            self.setting_notice.take_if(|notice| notice.undo.is_some())
        else {
            return;
        };
        cx.notify();
        let again = undo.clone();
        let working = undo.is_slow().then(|| {
            self.show_setting_notice(None, t(cx, "setting-undoing"), None, None, cx);
            self.setting_notice.as_ref().map(|notice| notice.shown)
        });
        let of_theme = matches!(undo, Undo::Theme(_));
        let undone = undo.run(window, cx);
        if let Some(themes) = self.themes_view().cloned().filter(|_| of_theme) {
            themes.update(cx, |themes, cx| themes.show_again(window, cx));
        }
        cx.spawn(async move |this, cx| {
            let undone = undone.await;
            this.update(cx, |this, cx| {
                // Something else was changed meanwhile: that notice stays.
                let shown = this.setting_notice.as_ref().map(|notice| notice.shown);
                if shown.is_some() && Some(shown) != working {
                    return;
                }
                this.forget_setting_saved(cx);
                let (control, text, undo, duration) = match undone {
                    Undone::Done => (None, t(cx, "setting-undone"), None, SHORT),
                    Undone::ChangedElsewhere => (None, t(cx, "setting-undo-changed"), None, UNDO_SETTING),
                    Undone::TryAgain => (control, text, Some(again), RETRY_SETTING),
                    Undone::Failed => return,
                };
                this.show_setting_notice(control, text, undo, Some(duration), cx);
            })
            .ok(); // the window is gone, and with it the place to say it
        })
        .detach();
    }

    pub(super) fn render_setting_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.setting_notice.as_ref()?;
        let undo = notice.undo.is_some().then(|| {
            Button::new("undo-setting")
                .label(t(cx, "undo-delete"))
                .on_click(cx.listener(|this, _, window, cx| this.undo_setting(window, cx)))
                .access_key(t(cx, "undo-delete"))
        });
        Some(bottom_notice("setting-notice", notice.text.clone(), undo, cx))
    }
}
