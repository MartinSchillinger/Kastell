//! HTML emails as the reader's text view lays them out.

use gpui_kit::base::TextViewState;
use gpui_kit::{AppContext, TestAppContext};
use kastell_core::html::{RemoteImages, sanitize};

/// The text the view shows for `html`, once its parse has landed.
fn rendered(html: &str, cx: &mut TestAppContext) -> String {
    let state = cx.update(|cx| cx.new(|cx| TextViewState::html(html, cx)));
    for _ in 0..50 {
        cx.run_until_parked();
        if !cx.read(|cx| state.read(cx).is_parsing()) {
            break;
        }
    }
    cx.read(|cx| state.read(cx).rendered_text().as_str().to_owned())
}

#[gpui_kit::test]
async fn newsletter_tables_read_as_paragraphs(cx: &mut TestAppContext) {
    let html = include_str!("../../kastell-core/tests/fixtures/parcel-notice.html");

    // As the mail comes, every cell is one run of text.
    let raw = rendered(html, cx);
    assert!(raw.contains("angekommen.Wir haben"), "{raw}");

    let text = rendered(&sanitize(html, RemoteImages::Allow).html, cx);
    assert!(text.contains("\nHallo Max Mustermann,\nIhre Shop.example Sendung ist angekommen.\n"), "{text}");
    assert!(text.contains("\nWir haben sie am vereinbarten Ablageort hinterlegt.\n"), "{text}");
    assert!(text.contains("English Türkçe العربية Polski"), "{text}");
    assert!(text.contains("30.07.2026 Zugestellt"), "the data table stays: {text}");
}
