//! HTML emails as the reader's text view lays them out.

use gpui_kit::base::TextViewState;
use gpui_kit::component::text::TextView;
use gpui_kit::{AppContext, Context, IntoElement, Modifiers, Render, TestAppContext, Window, point, px};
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

/// The text of a message with a single link that fills its first line.
struct LinkOnly(&'static str);

impl Render for LinkOnly {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let html = format!("<p><a href=\"{}\">Rechnung ansehen</a></p>", self.0);
        kastell_desktop::incoming::with_safe_links(TextView::html("body", html))
    }
}

#[gpui_kit::test]
fn links_only_open_pages_and_addresses(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let mut opened = |link: &'static str| {
        let (_, window) = cx.add_window_view(|_, _| LinkOnly(link));
        window.run_until_parked();
        window.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        window.opened_url()
    };
    // The sanitiser drops these already; the reader refuses them as well.
    assert_eq!(opened("//evil.example/share/invoice.exe"), None);
    assert_eq!(opened("\\\\evil.example\\share\\invoice.exe"), None);
    assert_eq!(opened("file:///usr/bin/xcalc"), None);
    assert_eq!(opened("https://shop.example/invoice?id=1").as_deref(), Some("https://shop.example/invoice?id=1"));
}
