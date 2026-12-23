//! The window that says why Kastell cannot start, when its database does
//! not open. There is no [`AppState`](crate::state::AppState) then, so none
//! of the other views work.

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::{
    App, AppContext, Bounds, Context, FontWeight, IntoElement, ParentElement, QuitMode, Render, Role, SharedString,
    Styled, Subscription, TestSupportExt, TitlebarOptions, Window, WindowBounds, WindowOptions, div, prelude::*, px,
    size,
};
use kastell_core::Error;

use crate::i18n::t;
use crate::{APP_ID, language_settings, theme, themes, toast, update};

pub struct StartupError {
    text: SharedString,
    /// Whether a newer Kastell solves it.
    outdated: bool,
    _appearance: Subscription,
}

impl StartupError {
    pub fn new(error: &Error, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            text: toast::error_text(error, cx),
            outdated: matches!(error, Error::DatabaseTooNew { .. }),
            _appearance: theme::follow_system(window, cx),
        }
    }
}

impl Render for StartupError {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = t(cx, "startup-error-title");
        let theme = cx.theme();
        div()
            .id("startup-error")
            .role(Role::AlertDialog)
            .test_support()
            .aria_label(format!("{title}. {}", self.text))
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().flex_1().text_sm().child(self.text.clone()))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("startup-error-quit")
                            .label(t(cx, "startup-error-quit"))
                            .on_click(|_, _, cx| cx.quit()),
                    )
                    .when(self.outdated, |buttons| {
                        buttons.child(
                            Button::new("startup-error-download")
                                .primary()
                                .label(t(cx, "startup-error-download"))
                                .on_click(|_, _, cx| cx.open_url(update::RELEASES_URL)),
                        )
                    }),
            )
    }
}

/// Opens the window; closing it ends Kastell.
pub fn open(error: Error, cx: &mut App) {
    gpui_kit::init(cx);
    cx.set_global(theme::AppearanceSetting::load(theme::AppearanceSetting::default_path()));
    cx.set_global(themes::ThemeLibrary::load(
        themes::ThemeLibrary::default_dir(),
        themes::ThemeLibrary::default_choice_path(),
    ));
    language_settings::init(language_settings::LanguageSettings::default_path(), cx);
    cx.set_quit_mode(QuitMode::LastWindowClosed);
    cx.activate(true);
    let bounds = Bounds::centered(None, size(px(520.), px(260.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        app_id: Some(APP_ID.into()),
        titlebar: Some(TitlebarOptions { title: Some(t(cx, "app-title")), ..TitlebarOptions::default() }),
        ..WindowOptions::default()
    };
    let opening =
        gpui_kit::open_window(options, cx, move |window, cx| cx.new(|cx| StartupError::new(&error, window, cx)));
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            // Without a window nothing is left that could end Kastell.
            tracing::error!(%error, "could not show why Kastell cannot start");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}
