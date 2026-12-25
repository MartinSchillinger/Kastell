//! Printing: hands pages made by [`kastell_core::print`] to the web browser,
//! which opens its print dialog.

use std::future::Future;
use std::time::Duration;

use gpui_kit::App;
use kastell_core::print::{Frame, Handover, Outcome, Page};

use crate::i18n::{I18n, t};
use crate::state::AppState;
use crate::toast;

/// How long a browser may take to start and fetch the page.
const PATIENCE: Duration = Duration::from_secs(60);

/// How long embedded and remote images may take to load before the page is
/// printed without the missing ones.
pub const IMAGES_WITHIN: Duration = Duration::from_secs(20);

/// Prints a page.
pub fn print(page: Page, cx: &mut App) {
    print_later(std::future::ready(page), cx);
}

/// Prints a page that is still being made.
pub fn print_later(page: impl Future<Output = Page> + Send + 'static, cx: &mut App) {
    let state = cx.global::<AppState>().clone();
    let handover = state.run(async move { Handover::new(page.await).await });
    cx.spawn(async move |cx| {
        let outcome = match handover.await {
            Ok(handover) => {
                let url = handover.url().to_string();
                cx.update(|cx| cx.open_url(&url));
                state.run(handover.wait(PATIENCE)).await
            }
            Err(error) => Err(error),
        };
        cx.update(|cx| match outcome {
            Ok(Outcome::HandedOver) => {}
            Ok(Outcome::NotFetched) => toast::error(t(cx, "print-not-fetched"), cx),
            Err(error) => toast::failed("print-failed", &error, cx),
        });
    })
    .detach();
}

/// The frame of a page with the same words as title and heading.
pub fn frame(heading: impl Into<String>, landscape: bool, cx: &App) -> Frame {
    let heading = heading.into();
    Frame { title: heading.clone(), heading, language: cx.global::<I18n>().language().to_owned(), landscape }
}
