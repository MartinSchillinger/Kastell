//! HTML emails as the reader's text view lays them out.

use std::sync::{Arc, Mutex};

use gpui_kit::base::{Root, TextSelection, TextView, TextViewState};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement, Pixels, Render, Styled,
    TestAppContext, VisualTestContext, Window, div, point, px,
};
use kastell_core::html::{InlineImages, RemoteImages, sanitize, sanitize_styled};
use kastell_desktop::message_body::{LinkEvents, MessageBody};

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
        kastell_desktop::incoming::with_safe_links(TextView::html("body", html), |_, _| {})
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

/// A link as text and one as an image, each a line of its own, and the
/// links that were clicked with the right button.
struct Links(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl Render for Links {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let html = "<p><a href=\"https://shop.example/text\">Rechnung ansehen</a></p>\
                    <p><a href=\"https://shop.example/image\"><img src=\"data:image/png;base64,iVBORw0KGgo=\" \
                    width=\"100\" height=\"40\"></a></p>";
        let clicked = self.0.clone();
        kastell_desktop::incoming::with_safe_links(TextView::html("body", html), move |link, _| {
            clicked.lock().unwrap().push(link.to_string());
        })
    }
}

#[gpui_kit::test]
fn a_right_click_names_the_link_and_does_not_open_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let clicked = std::sync::Arc::default();
    let (_, window) = cx.add_window_view(|_, _| Links(std::sync::Arc::clone(&clicked)));
    window.run_until_parked();
    for y in [10., 55.] {
        window.simulate_mouse_down(point(px(10.), px(y)), MouseButton::Right, Modifiers::default());
        window.simulate_mouse_up(point(px(10.), px(y)), MouseButton::Right, Modifiers::default());
    }
    assert_eq!(*clicked.lock().unwrap(), ["https://shop.example/text", "https://shop.example/image"]);
    assert_eq!(window.opened_url(), None);
}

/// The body of a message in a window, and the links it told about.
struct Message {
    body: MessageBody,
    html: String,
    width: f32,
    pressed: Arc<Mutex<Vec<String>>>,
    hovered: Arc<Mutex<Option<String>>>,
}

impl Render for Message {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // What Kastell's own themes set, so that its pixels are those of the screen.
        window.set_rem_size(px(14.));
        let (pressed, hovered) = (Arc::clone(&self.pressed), Arc::clone(&self.hovered));
        let events = LinkEvents {
            on_right_click: Arc::new(move |link, _| pressed.lock().unwrap().push(link.to_string())),
            on_hover: Arc::new(move |link, _| *hovered.lock().unwrap() = link.map(ToString::to_string)),
        };
        self.body.update(&self.html, cx);
        div().w(px(self.width)).child(self.body.render(&events, cx))
    }
}

fn message<'a>(html: &str, width: f32, cx: &'a mut TestAppContext) -> (Entity<Message>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let html = sanitize_styled(html, RemoteImages::Block, &InlineImages::default()).html;
    let mut shown = None;
    let (_, window) = cx.add_window_view(|window, cx| {
        let message = cx.new(|_| Message {
            body: MessageBody::default(),
            html,
            width,
            pressed: Arc::default(),
            hovered: Arc::default(),
        });
        shown = Some(message.clone());
        Root::new(message, window, cx)
    });
    window.run_until_parked();
    (shown.expect("set above"), window)
}

/// Where the piece of text with these words stands.
fn text_at(message: &Entity<Message>, words: &str, window: &mut VisualTestContext) -> Bounds<Pixels> {
    window.read(|cx| {
        let texts = message.read(cx).body.texts();
        let text = texts.iter().find(|text| text.read(cx).rendered_text().as_str().contains(words));
        text.unwrap_or_else(|| panic!("{words} is not shown")).read(cx).bounds()
    })
}

const DESIGNED: &str = "<table width='600' align='center' role='presentation' style='background-color:#ffffff'>\
    <tr><td style='font-size:30px'>Große Zahl</td><td align='right'>Rechts</td></tr>\
    <tr><td colspan='2' align='center'><a href='https://shop.example/open' \
    style='display:inline-block;padding:10px 30px;background-color:#0b57d0;color:#ffffff;text-decoration:none'>Ansehen</a>\
    </td></tr></table>";

#[gpui_kit::test]
fn columns_stand_next_to_each_other(cx: &mut TestAppContext) {
    let (shown, window) = message(DESIGNED, 800., cx);
    let (left, right) = (text_at(&shown, "Große Zahl", window), text_at(&shown, "Rechts", window));
    assert!(left.origin.x >= px(100.), "the table stands in the middle: {left:?}");
    assert!(left.right() <= right.origin.x && right.right() <= px(700.), "{left:?} {right:?}");
    assert!(left.top() < right.bottom() && right.top() < left.bottom(), "in one row: {left:?} {right:?}");
    assert!(left.size.height > right.size.height, "in its own size: {left:?} {right:?}");
}

#[gpui_kit::test]
fn a_wide_message_fits_a_narrow_window(cx: &mut TestAppContext) {
    for html in [DESIGNED, include_str!("../../kastell-core/tests/fixtures/weekly-report.html")] {
        let (shown, window) = message(html, 420., cx);
        let texts: Vec<Bounds<Pixels>> =
            window.read(|cx| shown.read(cx).body.texts().iter().map(|text| text.read(cx).bounds()).collect());
        assert!(texts.iter().all(|text| text.left() >= px(0.) && text.right() <= px(420.5)), "{texts:?}");
    }
}

#[gpui_kit::test]
fn an_image_that_gives_way_keeps_its_shape(cx: &mut TestAppContext) {
    let html = "<img width='600' height='200' src='data:image/png;base64,iVBORw0KGgo='><div>darunter</div>";
    let (shown, window) = message(html, 300., cx);
    let below = text_at(&shown, "darunter", window).top();
    assert!((below - px(100.)).abs() < px(2.), "{below:?}");
}

#[gpui_kit::test]
fn a_button_opens_its_link(cx: &mut TestAppContext) {
    let (shown, window) = message(DESIGNED, 800., cx);
    let text = text_at(&shown, "Ansehen", window);
    // On the button, but beside its text.
    let edge = point(text.left() - px(15.), text.center().y);
    window.simulate_mouse_move(edge, None, Modifiers::default());
    let hovered = window.read(|cx| shown.read(cx).hovered.lock().unwrap().clone());
    assert_eq!(hovered.as_deref(), Some("https://shop.example/open"));

    window.simulate_mouse_down(edge, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(edge, MouseButton::Right, Modifiers::default());
    let pressed = window.read(|cx| shown.read(cx).pressed.lock().unwrap().clone());
    assert_eq!(pressed, ["https://shop.example/open"]);
    assert_eq!(window.opened_url(), None);

    window.simulate_click(edge, Modifiers::default());
    assert_eq!(window.opened_url().as_deref(), Some("https://shop.example/open"));
}

#[gpui_kit::test]
fn the_text_of_a_button_opens_its_link_too(cx: &mut TestAppContext) {
    let (shown, window) = message(DESIGNED, 800., cx);
    let text = text_at(&shown, "Ansehen", window);
    window.simulate_click(text.center(), Modifiers::default());
    assert_eq!(window.opened_url().as_deref(), Some("https://shop.example/open"));
}

#[gpui_kit::test]
fn a_button_works_with_the_keyboard(cx: &mut TestAppContext) {
    let (_, window) = message(DESIGNED, 800., cx);
    window.update(|window, cx| {
        window.press("tab", cx);
        window.press("enter", cx);
    });
    assert_eq!(window.opened_url().as_deref(), Some("https://shop.example/open"));
}

#[gpui_kit::test]
fn all_text_can_be_selected(cx: &mut TestAppContext) {
    let (shown, window) = message(DESIGNED, 800., cx);
    window.update(|window, cx| shown.update(cx, |shown, cx| shown.body.select_all(window, cx)));
    window.run_until_parked();
    let selected = window.update(|window, cx| TextSelection::selected_text(window, cx).to_string());
    for words in ["Große Zahl", "Rechts", "Ansehen"] {
        assert!(selected.contains(words), "{selected}");
    }
}

#[gpui_kit::test]
fn the_body_follows_the_message_and_the_theme(cx: &mut TestAppContext) {
    use gpui_kit::component::theme::{Theme, ThemeMode};
    let (shown, window) = message(DESIGNED, 800., cx);
    let color =
        |window: &mut VisualTestContext| window.read(|cx| shown.read(cx).body.document().texts()[0].style.color);
    let light = color(window);
    window.update(|_, cx| Theme::change(ThemeMode::Dark, None, cx));
    shown.update(window, |_, cx| cx.notify());
    window.run_until_parked();
    assert_ne!(color(window), light);

    shown.update(window, |shown, cx| {
        shown.html = "<p>Nur Text</p>".into();
        cx.notify();
    });
    window.run_until_parked();
    assert_eq!(window.read(|cx| shown.read(cx).body.texts().len()), 1);
    text_at(&shown, "Nur Text", window);
}
