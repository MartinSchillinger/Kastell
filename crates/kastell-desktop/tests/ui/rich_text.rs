//! The WYSIWYG editor on its own: typing, formatting, lists, undo and the
//! arrow keys, in a headless window.

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, ClipboardItem, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext, Window,
    div, px, size,
};
use kastell_desktop::i18n::I18n;
use kastell_desktop::rich_text::RichTextEditor;

struct Host(Entity<RichTextEditor>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn open(cx: &mut TestAppContext) -> (gpui_kit::WindowHandle<Root>, Entity<RichTextEditor>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(I18n::new("de"));
        kastell_desktop::commands::bind_keys(cx);
    });
    let mut editor = None;
    let window = cx.open_window(size(px(600.), px(400.)), |window: &mut Window, cx: &mut Context<Root>| {
        let view = cx.new(|cx| RichTextEditor::new("rt", "Text", window, cx));
        editor = Some(view.clone());
        let host = cx.new(|_| Host(view));
        Root::new(host, window, cx)
    });
    (window, editor.expect("built"))
}

#[gpui_kit::test]
fn formats_what_is_typed(cx: &mut TestAppContext) {
    let (window, editor) = open(cx);
    let html = |cx: &mut TestAppContext| cx.update(|cx| editor.read(cx).html());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("rt", cx);
        window.input("Hallo Welt", cx);
        for _ in 0..4 {
            window.press("shift-left", cx);
        }
        window.press(if cfg!(target_os = "macos") { "cmd-b" } else { "ctrl-b" }, cx);
    })
    .unwrap();
    assert_eq!(html(cx), "<div>Hallo <b>Welt</b></div>");
    assert!(cx.update(|cx| editor.read(cx).is_dirty()));

    // A new line, made a list item by the toolbar; undo takes it back.
    cx.update_window(window.into(), |_, window, cx| {
        window.press("end", cx);
        window.press("enter", cx);
        window.input("Punkt", cx);
        window.click("rt-bullets", cx);
    })
    .unwrap();
    assert_eq!(html(cx), "<div>Hallo <b>Welt</b></div><ul style=\"margin:0\"><li>Punkt</li></ul>");
    cx.update_window(window.into(), |_, window, cx| {
        window.press(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" }, cx);
    })
    .unwrap();
    assert_eq!(html(cx), "<div>Hallo <b>Welt</b></div><div>Punkt</div>");
    assert_eq!(cx.update(|cx| editor.read(cx).text()), "Hallo Welt\nPunkt");

    // Up goes to the line above; Backspace at a line start joins lines.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("up", cx);
        window.press("home", cx);
        window.input(">", cx);
        window.press("down", cx);
        window.press("home", cx);
        window.press("backspace", cx);
    })
    .unwrap();
    assert_eq!(cx.update(|cx| editor.read(cx).text()), ">Hallo WeltPunkt");
}

#[gpui_kit::test]
fn shows_html_and_counts_as_unchanged(cx: &mut TestAppContext) {
    let (window, editor) = open(cx);
    cx.update(|cx| {
        editor.update(cx, |editor, cx| editor.set_html("<p>Agenda</p><blockquote>zitiert</blockquote>", cx));
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("rt").label(), Some("Text"));
    })
    .unwrap();
    cx.update(|cx| {
        let editor = editor.read(cx);
        assert!(!editor.is_dirty());
        assert!(!editor.is_plain());
        assert_eq!(editor.text(), "Agenda\n\n> zitiert");
    });
}

#[gpui_kit::test]
fn plain_only_fields_take_no_formatting(cx: &mut TestAppContext) {
    let (window, editor) = open(cx);
    cx.update(|cx| {
        editor.update(cx, |editor, cx| editor.set_html("<div><b>Hallo</b></div><blockquote>zitiert</blockquote>", cx));
        editor.update(cx, |editor, cx| editor.set_plain_only(Some("Nur Text"), cx));
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let hint = window.find("rt-plain-hint");
        assert!(hint.visible());
        assert_eq!(hint.label(), Some("Nur Text"));
        window.click("rt", cx);
        window.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" }, cx);
        window.press(if cfg!(target_os = "macos") { "cmd-b" } else { "ctrl-b" }, cx);
        window.click("rt-bullets", cx);
    })
    .unwrap();
    cx.update(|cx| {
        let editor = editor.read(cx);
        assert!(editor.is_plain_only() && editor.is_plain(), "the formatting is gone and stays off");
        assert_eq!(editor.text(), "Hallo\n\n> zitiert");
    });
    // Text set later stays as it is, ">" included.
    cx.update(|cx| editor.update(cx, |editor, cx| editor.set_text("> kein Zitat", cx)));
    cx.update(|cx| assert!(editor.read(cx).is_plain()));
    cx.update(|cx| editor.update(cx, |editor, cx| editor.set_plain_only(None, cx)));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("rt-plain-hint").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn typed_and_pasted_addresses_become_links(cx: &mut TestAppContext) {
    let (window, editor) = open(cx);
    let html = |cx: &mut TestAppContext| cx.update(|cx| editor.read(cx).html());
    let key = |name: &str| format!("{}-{name}", if cfg!(target_os = "macos") { "cmd" } else { "ctrl" });
    let link = |url: &str| format!("<a href=\"{url}\">{url}</a>");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("rt", cx);
        // Without a space after it: the message can be sent right away.
        window.input("Siehe https://example.org", cx);
    })
    .unwrap();
    assert_eq!(html(cx), format!("<div>Siehe {}</div>", link("https://example.org")));
    assert_eq!(cx.update(|cx| editor.read(cx).text()), "Siehe https://example.org");

    // Backspace and Enter in the address change where it leads.
    cx.update_window(window.into(), |_, window, cx| {
        window.press("backspace", cx);
        window.input("a", cx);
        window.press("left", cx);
        window.press("left", cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert_eq!(html(cx), format!("<div>Siehe {}</div><div>ra</div>", link("https://example.o")));
    cx.update_window(window.into(), |_, window, cx| window.press("backspace", cx)).unwrap();
    assert_eq!(html(cx), format!("<div>Siehe {}</div>", link("https://example.ora")));

    // Pasting over everything; undo brings the old text and its link back.
    cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("www.a.org\nund https://b.org.".into())));
    cx.update_window(window.into(), |_, window, cx| {
        window.press(&key("a"), cx);
        window.press(&key("v"), cx);
    })
    .unwrap();
    let pasted =
        format!("<div><a href=\"https://www.a.org\">www.a.org</a></div><div>und {}.</div>", link("https://b.org"));
    assert_eq!(html(cx), pasted);
    cx.update_window(window.into(), |_, window, cx| window.press(&key("z"), cx)).unwrap();
    assert_eq!(html(cx), format!("<div>Siehe {}</div>", link("https://example.ora")));

    // "Remove link" is final, also when typing goes on.
    cx.update_window(window.into(), |_, window, cx| {
        window.press("end", cx);
        window.click("rt-link", cx);
        window.render_frame(cx);
        window.click("rt-link-remove", cx);
        window.input("/x und", cx);
    })
    .unwrap();
    assert_eq!(html(cx), "<div>Siehe https://example.ora/x und</div>");
}

#[gpui_kit::test]
fn plain_only_fields_link_nothing(cx: &mut TestAppContext) {
    let (window, editor) = open(cx);
    cx.update(|cx| editor.update(cx, |editor, cx| editor.set_plain_only(Some("Nur Text"), cx)));
    cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(" https://b.org".into())));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("rt", cx);
        window.input("https://a.org", cx);
        window.press(if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" }, cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(editor.read(cx).is_plain());
        assert_eq!(editor.read(cx).text(), "https://a.org https://b.org");
    });
}
