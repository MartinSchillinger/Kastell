//! The notice at the bottom that a change in the settings is saved, and
//! "Undo" for it.

use super::*;
use crate::settings_change::{SettingChange, Undo, Undone};

/// How long a change can be taken back with one click.
pub const UNDO_SETTING: Duration = Duration::from_secs(10);

/// How long the notice stays that says what "Undo" came to.
const SHORT: Duration = Duration::from_secs(5);

pub(super) struct SettingNotice {
    control: Option<SharedString>,
    text: SharedString,
    undo: Option<Undo>,
    shown: u64,
    _timer: Task<()>,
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
        self.show_setting_notice(control, text, undo, UNDO_SETTING, cx);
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
        duration: Duration,
        cx: &mut Context<Self>,
    ) {
        let timer = cx.background_executor().timer(duration);
        let _timer = cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| this.forget_setting_saved(cx)).ok(); // the window is gone, and the notice with it
        });
        let shown = self.next_notice();
        self.setting_notice = Some(SettingNotice { control, text, undo, shown, _timer });
        cx.notify();
    }

    /// Takes back the change the notice is about.
    pub fn undo_setting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A theme that is still being edited belongs to what is undone.
        if let Some(change) = self.themes.clone().and_then(|themes| themes.update(cx, ThemesView::finish)) {
            self.show_setting_saved(change, cx);
        }
        let Some(undo) = self.setting_notice.take_if(|notice| notice.undo.is_some()).and_then(|notice| notice.undo)
        else {
            return;
        };
        cx.notify();
        let of_theme = matches!(undo, Undo::Theme(_));
        let undone = undo.run(window, cx);
        if let Some(themes) = self.themes.clone().filter(|_| of_theme) {
            themes.update(cx, |themes, cx| themes.show_again(window, cx));
        }
        cx.spawn(async move |this, cx| {
            let undone = undone.await;
            this.update(cx, |this, cx| {
                let text = match undone {
                    Undone::Done => t(cx, "setting-undone"),
                    Undone::ChangedElsewhere => t(cx, "setting-undo-changed"),
                    Undone::Failed => return,
                };
                // Something else was changed meanwhile: that notice stays.
                if this.setting_notice.is_none() {
                    let duration = if undone == Undone::Done { SHORT } else { UNDO_SETTING };
                    this.show_setting_notice(None, text, None, duration, cx);
                }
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
