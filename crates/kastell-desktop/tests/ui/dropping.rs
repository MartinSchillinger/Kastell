//! Files dragged from the file manager onto a new message.

use std::path::{Path, PathBuf};

use gpui_kit::{ExternalPaths, FileDropEvent, InputEvent, Pixels, Point};
use kastell_desktop::compose_view::{ComposeView, DropChoice};

use super::compose::{is_editing, write_offline};
use super::*;

/// One pixel.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8,
    6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64, 0x60, 0xf8,
    0x5f, 0x0f, 0, 0x02, 0x87, 0x01, 0x80, 0xeb, 0x47, 0xba, 0x92, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42,
    0x60, 0x82,
];

const TEXT: &str = "compose-body-text";

fn file(folder: &Path, name: &str, content: &[u8]) -> PathBuf {
    let path = folder.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

fn center_of(window: WindowHandle<Root>, id: &'static str, cx: &mut TestAppContext) -> Point<Pixels> {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find(id).bounds().center()
    })
    .unwrap()
}

/// Drags files over the window and lets go of them at `position`.
fn drop_at(window: WindowHandle<Root>, position: Point<Pixels>, paths: &[PathBuf], cx: &mut TestAppContext) {
    let paths = ExternalPaths(paths.iter().cloned().collect());
    for event in [
        FileDropEvent::Entered { position, paths },
        FileDropEvent::Pending { position },
        FileDropEvent::Submit { position },
    ] {
        cx.update_window(window.into(), |_, window, cx| {
            window.dispatch_event(event.to_platform_input(), cx);
            window.render_frame(cx);
        })
        .unwrap();
    }
}

fn click(window: WindowHandle<Root>, id: &'static str, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .unwrap();
}

fn view(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Entity<ComposeView> {
    cx.update(|cx| main.read(cx).compose_view().unwrap().clone())
}

fn draft(view: &Entity<ComposeView>, cx: &mut TestAppContext) -> kastell_core::compose::Draft {
    view.read_with(cx, |view, cx| view.current_draft(cx))
}

fn names(view: &Entity<ComposeView>, cx: &mut TestAppContext) -> Vec<String> {
    draft(view, cx).attachments.into_iter().map(|a| a.name).collect()
}

/// An image is asked about and appears in the text where it was dropped.
/// Deleting it there takes it out of the message, and "Undo" puts it back.
#[gpui_kit::test]
fn an_image_can_be_embedded_where_it_is_dropped(cx: &mut TestAppContext) {
    let (_state, window, main) = write_offline(cx, "Fotos");
    let view = view(&main, cx);
    let folder = tempfile::tempdir().unwrap();
    let photo = file(folder.path(), "foto.png", PNG);
    cx.update_window(window.into(), |_, window, cx| {
        window.click(TEXT, cx);
        window.input("oben", cx);
        window.press("enter", cx);
        window.input("unten", cx);
    })
    .unwrap();

    let first_line = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find(TEXT).bounds().origin + gpui_kit::point(px(300.), px(6.))
        })
        .unwrap();
    drop_at(window, first_line, &[photo], cx);
    wait_until(cx, |cx| view.read_with(cx, |view, _| view.is_asking()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose-drop-dialog").label(), Some("„foto.png“ einfügen"));
        // Nothing goes out before it is clear what is in it.
        view.update(cx, |view, cx| view.send(cx));
        assert_eq!(view.read(cx).error(), None);
        assert!(view.read(cx).draft().attachments.is_empty());
        window.press("enter", cx);
    })
    .unwrap();
    wait_until(cx, |cx| !draft(&view, cx).attachments.is_empty());

    let message = draft(&view, cx);
    let cid = message.attachments[0].cid.clone().unwrap();
    assert_eq!(
        message.html.unwrap(),
        format!(
            "<div>oben<img src=\"cid:{cid}\" alt=\"foto.png\" width=\"1\" style=\"max-width:100%;height:auto\"></div>\
             <div>unten</div>"
        )
    );
    assert_eq!(message.body, "oben[foto.png]\nunten");
    let (z, a) = if cfg!(target_os = "macos") { ("cmd-z", "cmd-a") } else { ("ctrl-z", "ctrl-a") };
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("compose-drop-dialog").is_none());
        assert!(window.try_find("compose-attachments").is_none(), "it is in the text, not in the list");
        // The keyboard is back in the text, right behind the image.
        window.press("backspace", cx);
    })
    .unwrap();
    let without = draft(&view, cx);
    assert_eq!((without.html, without.attachments.len()), (None, 0));
    cx.update_window(window.into(), |_, window, cx| window.press(z, cx)).unwrap();
    assert_eq!(names(&view, cx), ["foto.png"]);

    // Text typed over everything replaces the image, too.
    cx.update_window(window.into(), |_, window, cx| {
        window.press(a, cx);
        window.input("neu", cx);
    })
    .unwrap();
    assert_eq!((draft(&view, cx).body.as_str(), names(&view, cx).len()), ("neu", 0));
}

/// Without a connection the image waits on this device with its draft.
#[gpui_kit::test]
fn an_embedded_image_comes_back_with_its_draft(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Fotos");
    let folder = tempfile::tempdir().unwrap();
    let photo = file(folder.path(), "foto.png", PNG);
    let first = view(&main, cx);
    first.update(cx, |view, cx| view.embed(vec![photo], None, cx));
    // Left while the file is still being read.
    cx.update(|cx| main.update(cx, |main, cx| main.leave_compose(cx)));
    drop(first);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).kept_drafts().len() == 1));
    wait_until(cx, |_| state.core.attachments_in_memory() == 0);
    click(window, "open-kept-draft", cx);
    wait_until(cx, |cx| is_editing(&main, cx));
    let view = view(&main, cx);
    let message = draft(&view, cx);
    let attachment = &message.attachments[0];
    assert_eq!(attachment.file.content(), Some(PNG));
    let source = format!("src=\"cid:{}\"", attachment.cid.as_deref().unwrap());
    assert!(message.html.unwrap().contains(&source));
}

/// What is no image is attached without a question, wherever it is dropped,
/// and folders are refused aloud.
#[gpui_kit::test]
fn other_files_are_attached_at_once(cx: &mut TestAppContext) {
    let (_state, window, main) = write_offline(cx, "Angebot");
    let view = view(&main, cx);
    let folder = tempfile::tempdir().unwrap();
    let sub = folder.path().join("Belege");
    std::fs::create_dir(&sub).unwrap();
    // It says it is an image, but is none.
    let wrong = file(folder.path(), "kaputt.png", b"nichts");
    let offer = file(folder.path(), "angebot.pdf", &[7; 1000]);
    let toasts = toast_count(cx, window);
    let subject = center_of(window, "compose-subject", cx);
    drop_at(window, subject, &[offer, sub, wrong], cx);
    wait_until(cx, |cx| names(&view, cx).len() == 2);
    assert!(!view.read_with(cx, |view, _| view.is_asking()));
    let mut attached = names(&view, cx);
    attached.sort();
    assert_eq!(attached, ["angebot.pdf", "kaputt.png"]);
    assert!(draft(&view, cx).attachments.iter().all(|a| a.cid.is_none()));
    assert!(draft(&view, cx).html.is_none());
    assert!(toast_count(cx, window) > toasts, "the folder is not passed over in silence");
}

/// Images among other files: those are attached, and the question is about
/// the images. They can be attached as well, or left out.
#[gpui_kit::test]
fn images_can_be_attached_or_left_out(cx: &mut TestAppContext) {
    let (_state, window, main) = write_offline(cx, "Fotos");
    let view = view(&main, cx);
    let folder = tempfile::tempdir().unwrap();
    let files = [
        file(folder.path(), "a.png", PNG),
        file(folder.path(), "liste.txt", b"a, b"),
        file(folder.path(), "b.png", PNG),
    ];
    let text = center_of(window, TEXT, cx);
    drop_at(window, text, &files, cx);
    wait_until(cx, |cx| view.read_with(cx, |view, _| view.is_asking()) && names(&view, cx) == ["liste.txt"]);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose-drop-dialog").label(), Some("2 Bilder einfügen"));
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("compose-drop-dialog").is_none());
        assert!(window.try_find("compose").is_some(), "Escape only ends the question");
    })
    .unwrap();
    assert_eq!(names(&view, cx), ["liste.txt"]);

    drop_at(window, text, &[files[0].clone(), files[2].clone()], cx);
    wait_until(cx, |cx| view.read_with(cx, |view, _| view.is_asking()));
    click(window, "compose-drop-attach", cx);
    wait_until(cx, |cx| names(&view, cx).len() == 3);
    let message = draft(&view, cx);
    assert!(message.html.is_none() && message.attachments.iter().all(|a| a.cid.is_none()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("compose-attachments").bounds().size.height > px(0.));
    })
    .unwrap();
}

/// Leaving the message is no answer: the images wait in the draft as files.
#[gpui_kit::test]
fn leaving_the_question_open_loses_nothing(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Fotos");
    let first = view(&main, cx);
    let folder = tempfile::tempdir().unwrap();
    let photo = file(folder.path(), "foto.png", PNG);
    let text = center_of(window, TEXT, cx);
    drop_at(window, text, &[photo], cx);
    wait_until(cx, |cx| first.read_with(cx, |view, _| view.is_asking()));
    cx.update(|cx| main.update(cx, |main, cx| main.leave_compose(cx)));
    drop(first);
    let kept = |_: &mut TestAppContext| {
        let drafts = state.core.kept_drafts().unwrap();
        drafts.first().is_some_and(|kept| kept.draft.attachments.len() == 1)
    };
    wait_until(cx, kept);
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).kept_drafts().len() == 1));
    click(window, "open-kept-draft", cx);
    wait_until(cx, |cx| is_editing(&main, cx));
    let view = view(&main, cx);
    assert!(!view.read_with(cx, |view, _| view.is_asking()));
    assert_eq!(names(&view, cx), ["foto.png"]);
}

/// Up and down pass an image, however high it is.
#[gpui_kit::test]
fn the_caret_moves_past_images(cx: &mut TestAppContext) {
    let (_state, window, main) = write_offline(cx, "Fotos");
    let view = view(&main, cx);
    let folder = tempfile::tempdir().unwrap();
    // Without its data it cannot be decoded, but it has a size.
    let mut large = PNG[..33].to_vec();
    large[18..20].copy_from_slice(&300u16.to_be_bytes());
    let photo = file(folder.path(), "foto.png", &large);
    cx.update_window(window.into(), |_, window, cx| {
        window.click(TEXT, cx);
        window.input("eins", cx);
        window.press("enter", cx);
    })
    .unwrap();
    view.update(cx, |view, cx| view.embed(vec![photo], None, cx));
    wait_until(cx, |cx| names(&view, cx).len() == 1);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(TEXT, cx);
        window.press(if cfg!(target_os = "macos") { "cmd-down" } else { "ctrl-end" }, cx);
        window.press("enter", cx);
        window.input("drei", cx);
        for key in ["up", "up", "home"] {
            window.render_frame(cx);
            window.press(key, cx);
        }
        window.input("A", cx);
        for key in ["down", "down", "end"] {
            window.render_frame(cx);
            window.press(key, cx);
        }
        window.input("Z", cx);
    })
    .unwrap();
    assert_eq!(draft(&view, cx).body, "Aeins\n[foto.png]\ndreiZ");
}

/// A draft on the server keeps its embedded image, also when it is opened
/// again.
#[gpui_kit::test]
fn embedded_images_survive_the_server(cx: &mut TestAppContext) {
    let Some((state, account)) = stalwart_account() else { return };
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let subject = format!("Foto {tag}");
    let (window, main) = open_main_window_with(cx, state.clone());
    click(window, "compose-button", cx);
    wait_until(cx, |cx| is_editing(&main, cx));
    let view = view(&main, cx);
    let folder = tempfile::tempdir().unwrap();
    let files = [file(folder.path(), "foto.png", PNG), file(folder.path(), "liste.txt", b"a, b")];
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-to", cx);
        window.input(&account.email.to_string(), cx);
        window.click("compose-subject", cx);
        window.input(&subject, cx);
    })
    .unwrap();
    let text = center_of(window, TEXT, cx);
    drop_at(window, text, &files, cx);
    wait_until(cx, |cx| view.read_with(cx, |view, _| view.is_asking()));
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.answer_drop(DropChoice::Embed, window, cx));
    })
    .unwrap();
    wait_until(cx, |cx| names(&view, cx).len() == 2);
    view.update(cx, |view, cx| view.save(cx));
    wait_until(cx, |cx| view.read_with(cx, |view, _| view.draft().saved_as.is_some()));
    let id = view.read_with(cx, |view, _| view.draft().saved_as.clone().unwrap());

    // What the server has, as when the draft is opened again.
    let load = |id: String| {
        let (core, account) = (state.core.clone(), account.clone());
        futures_block_on(state.run(async move {
            let client = core.connect(&account).await.unwrap();
            client.emails_with_bodies(&[id]).await.unwrap().remove(0)
        }))
    };
    let saved = load(id);
    let embedded = |email: &kastell_core::model::Email| {
        let html = email.html().unwrap();
        let part = email.attachments.iter().find(|part| part.name.as_deref() == Some("foto.png")).unwrap();
        assert!(html.contains(&format!("cid:{}", part.cid.as_deref().unwrap())), "{html}");
        assert!(email.attachments.iter().any(|part| part.name.as_deref() == Some("liste.txt") && part.cid.is_none()));
        assert_eq!(email.attachments.len(), 2);
    };
    embedded(&saved);
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| {
            main.leave_compose(cx);
            main.compose(compose_view::ComposeMode::SavedDraft(Box::new(saved), Vec::new()), window, cx);
        });
    })
    .unwrap();
    wait_until(cx, |cx| is_editing(&main, cx));
    let view = self::view(&main, cx);
    let body = view.read_with(cx, |view, _| view.body().clone());
    wait_until(cx, |cx| body.read_with(cx, |body, _| body.images_loaded() == 1));
    assert_eq!(names(&view, cx).len(), 2);
    assert!(draft(&view, cx).attachments.iter().any(|a| a.cid.is_some()));

    view.update(cx, |view, cx| view.discard(cx));
}
