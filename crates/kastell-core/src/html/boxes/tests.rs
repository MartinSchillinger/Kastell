use super::super::{InlineImages, RemoteImages, sanitize_styled, text_to_html};
use super::*;

const LIGHT: Palette =
    Palette { background: Color::WHITE, text: Color::new(10, 10, 10), link: Color::new(37, 99, 235) };

fn arranged(html: &str) -> Document {
    arrange(&sanitize_styled(html, RemoteImages::Allow, &InlineImages::default()).html, &LIGHT)
}

fn outline(document: &Document) -> String {
    let mut out = String::new();
    write(&document.blocks, 0, &mut out);
    out
}

/// The only text of a message, which has nothing else.
fn single(html: &str) -> Text {
    let document = arranged(html);
    match document.blocks.as_slice() {
        [Placed { block: Block::Text(text), .. }] => text.clone(),
        _ => panic!("not one text:\n{}", outline(&document)),
    }
}

#[track_caller]
fn has(document: &Document, lines: &[&str]) {
    let outline = outline(document);
    let mut rest = outline.lines().map(str::trim_start);
    for line in lines {
        assert!(rest.any(|found| found == *line), "{line} is missing, or not in this order, in\n{outline}");
    }
}

#[test]
fn a_newsletter_keeps_its_columns_cards_and_buttons() {
    let document = arranged(include_str!("../../../tests/fixtures/weekly-report.html"));
    has(
        &document,
        &[
            "frame on#f8f9fa",
            "frame w560 Center on#ffffff",
            // The logo and the title at both ends of a line.
            "table w100% Given([Content, Content]) gap0",
            "frame fits ->https://fit.example/ (Fit Example)",
            "text 12px End #000000 <p><b>WOCHENBERICHT</b></p>",
            // The picture beside the greeting.
            "image w48 round Start https://fit.example/face.png",
            "text 28px #202124 <p>Hallo, Max M.!</p>",
            "text 12px Center #000000 <p><b>Bester Tag!</b><br><b>4200</b></p>",
            // A card with a large number and two labels.
            "frame w100% round24 on#e8eaed",
            "text 48px Center #202124 <p><b>12.345</b></p>",
            "frame fits pad[4.0, 8.0, 4.0, 8.0] round12 on#ceead6",
            "frame fits pad[4.0, 8.0, 4.0, 8.0] round12 on#d2e3fc",
            // Three cards next to each other.
            "table w100% Given([Wide(Share(0.33)), Wide(Share(0.33)), Wide(Share(0.33))]) gap10",
            "cell1 pad[24.0, 12.0, 24.0, 12.0] round16 on#e8eaed",
            "text 22px Center #202124 <p>12</p>",
            "cell1 pad[24.0, 12.0, 24.0, 12.0] round16 on#e8eaed",
            "text 22px Center #202124 <p>8,1</p>",
            "frame pad[10.0, 24.0, 10.0, 24.0] round20 on#0b57d0",
            "text #ffffff ->https://fit.example/open (Bericht öffnen) <p><b>Bericht öffnen</b></p>",
        ],
    );
    let outline = outline(&document);
    assert!(!outline.contains("niemand"), "the hidden preview stays hidden:\n{outline}");
}

#[test]
fn texts_come_in_the_order_they_are_drawn() {
    let document = arranged(
        "<p>one</p><table width='100%' role='presentation'><tr><td bgcolor='#eeeeee'>two</td><td>three</td></tr></table>\
         <div><span style='display:inline-block;padding:4px;background:#eee'>four</span> five</div>",
    );
    let texts: Vec<&str> = document.texts().iter().map(|text| text.html.as_str()).collect();
    assert_eq!(texts, ["<p>one</p>", "<p>two</p>", "<p>three</p>", "<p>four</p>", "<p>five</p>"]);
}

#[test]
fn a_message_without_a_layout_is_one_text() {
    let palette = LIGHT;
    let document = arrange(&text_to_html("Hallo Ada,\n\nbis morgen.\nMax"), &palette);
    assert_eq!(document.texts().len(), 1);
    assert_eq!(document.blocks.len(), 1);

    // As Outlook and Gmail write.
    let text = single(
        "<html><head><style>p.MsoNormal { margin: 0cm; }</style></head><body lang=DE><div class=WordSection1>\
         <p class=MsoNormal>Hallo Ada,</p><p class=MsoNormal>&nbsp;</p><p class=MsoNormal>bis <b>morgen</b>.</p></div></body></html>",
    );
    assert_eq!(text.html, "<p>Hallo Ada,<br>\u{a0}<br>bis <b>morgen</b>.</p>".replace('\u{a0}', "&nbsp;"));
    let text = single("<div>Hallo Ada,</div><div><br></div><div>bis morgen.</div>");
    assert_eq!(text.html, "<p>Hallo Ada,<br><br>bis morgen.</p>");
    let text = single("<p>One</p><p>Two</p><ul><li>Three</li></ul>");
    assert_eq!(text.html, "<p>One</p><p>Two</p><ul><li>Three</li></ul>");
    assert_eq!((text.style.size, text.style.color, text.style.gap), (None, LIGHT.text, PARAGRAPH_GAP));
}

#[test]
fn tables_of_data_stay_tables() {
    let document = arranged(
        "<table border=1><tr><th>Datum</th><th>Status</th></tr><tr><td>30.07.</td><td>Zugestellt</td></tr></table>",
    );
    let html = &document.texts()[0].html;
    assert!(html.starts_with("<table"), "{html}");
    assert!(html.contains("<th>Datum</th>"), "{html}");
}

#[test]
fn images_that_are_not_loaded_show_their_text() {
    let html = "<p><img src='https://t.example/a.png' width=300 height=100 alt='Angebot'></p>\
                <p><img src='cid:unknown@x' alt='Foto'><img src='https://t.example/p.gif' width=1 height=1></p>";
    let arranged = |images| {
        let safe = sanitize_styled(html, images, &InlineImages::default());
        outline(&arrange(&safe.html, &LIGHT))
    };
    let blocked = arranged(RemoteImages::Block);
    assert!(blocked.contains("Angebot") && blocked.contains("Foto"), "{blocked}");
    assert!(!blocked.contains("<img"), "{blocked}");
    let allowed = arranged(RemoteImages::Allow);
    assert!(allowed.contains("https://t.example/a.png"), "{allowed}");
    // GPUI must never look for a name that the sender chose.
    assert!(!allowed.contains("cid:") && allowed.contains("Foto"), "{allowed}");
}

#[test]
fn images_take_the_size_the_sender_gives() {
    let document = arranged(
        "<img src='https://a.example/1.png' width=600 height=10><br>\
         <img src='https://a.example/2.png' width=600 height=300 style='width:100%;max-width:560px;height:auto'>",
    );
    let outline = outline(&document);
    assert!(outline.contains("image w600 Start https://a.example/1.png"), "{outline}");
    assert!(outline.contains("src=\"https://a.example/2.png\" alt=\"\" width=\"560\" align"), "{outline}");
}

#[test]
fn sizes_of_boxes_count_as_in_css() {
    let document = arranged(
        "<div style='width:200px;padding:10px 20px;border:1px solid #ccc;background:#eee'>a</div>\
         <div style='width:200px;padding:10px 20px;box-sizing:border-box;background:#eee'>b</div>\
         <div style='max-width:600px;margin:0 auto;padding:0 5px'>c</div>",
    );
    has(
        &document,
        &[
            "frame w242 pad[10.0, 20.0, 10.0, 20.0] on#eeeeee border1#cccccc",
            "frame w200 pad[10.0, 20.0, 10.0, 20.0] on#eeeeee",
            "frame max w610 Center pad[0.0, 5.0, 0.0, 5.0]",
        ],
    );
}

#[test]
fn an_icon_and_its_text_are_one_link() {
    let document = arranged(
        "<table width='100%' role='presentation'><tr><td>\
         <a href='https://a.example/' style='text-decoration:none;font-size:20px'><img src='https://a.example/i.png' width=20 height=20 alt='A'> Name</a>\
         </td><td>x</td></tr></table>",
    );
    has(&document, &["frame fits ->https://a.example/ (Name)", "line Start"]);
    assert_eq!(outline(&document).matches("a.example/ (").count(), 1);
}

#[test]
fn a_code_can_be_copied_from_a_designed_message() {
    let html = "<table width='100%' role='presentation' style='background:#eee'><tr><td align=center>Dein Sicherheitscode</td></tr>\
                <tr><td align=center style='font-size:32px'><b>482 913</b></td></tr></table>";
    let safe = sanitize_styled(html, RemoteImages::Block, &InlineImages::default());
    let icon = "<img src=\"data:image/svg+xml;base64,PHN2Zy8+\" width=\"20\" height=\"16\">";
    let marked = super::super::codes::mark(&safe.html, "Anmeldung", icon).expect("a code");
    let document = arrange(&marked.html, &LIGHT);
    let texts = document.texts();
    let code = texts.iter().find(|text| text.html.contains("482 913")).expect("the code is shown");
    assert!(code.html.contains("<a href=\"kastell-copy:482913\">"), "{}", code.html);
    assert!(code.html.contains("data:image/svg"), "{}", code.html);
}

#[test]
fn text_stays_readable_where_the_sender_sets_only_the_background() {
    let dark =
        Palette { background: Color::new(10, 10, 10), text: Color::new(250, 250, 250), link: Color::new(96, 165, 250) };
    let safe = sanitize_styled(
        "<div style='background:#ffffff;padding:8px'>a</div><div style='background:#fff;color:#333;padding:8px'>b</div>",
        RemoteImages::Block,
        &InlineImages::default(),
    );
    for text in arrange(&safe.html, &dark).texts() {
        assert!(super::super::colors::contrast(text.style.color, dark.background) >= 4.5, "{text:?}");
    }
}

#[test]
fn deep_and_broken_html_ends() {
    let run = || {
        let deep = "<table role='presentation' style='background:#eee;padding:1px'><tr><td>".repeat(3000) + "innermost";
        let document = arranged(&deep);
        let mut found = 0;
        for text in document.texts() {
            found += usize::from(text.html.contains("innermost"));
        }
        assert_eq!(found, 1);
        let wide = format!(
            "<table><tr>{}</tr></table>",
            "<td colspan='99999' rowspan='99999' width='1e39'>x</td>".repeat(500)
        );
        arranged(&wide);
        arranged("<td><tr></table><div style='width:calc(;padding:-5px;font-size:NaNpx;border:'>x");
    };
    // As small as the stack of a thread may be.
    std::thread::Builder::new().stack_size(2 * 1024 * 1024).spawn(run).unwrap().join().unwrap();
}

/// A short form of blocks that shows what matters.
fn write(blocks: &[Placed], depth: usize, out: &mut String) {
    for placed in blocks {
        let before = if placed.before > 0. { format!("+{} ", placed.before) } else { String::new() };
        out.push_str(&"  ".repeat(depth));
        out.push_str(&before);
        write_block(&placed.block, depth, out);
    }
}

fn length(length: Option<Length>) -> String {
    match length {
        Some(Length::Pixels(pixels)) => format!(" w{pixels}"),
        Some(Length::Share(share)) => format!(" w{}%", (share * 100.).round()),
        None => String::new(),
    }
}

fn frame_line(frame: &Frame) -> String {
    let mut line = length(frame.width);
    if let Some(width) = frame.max_width {
        line.push_str(&format!(" max{}", length(Some(width))));
    }
    if frame.fits {
        line.push_str(" fits");
    }
    if frame.min_height > 0. {
        line.push_str(&format!(" h{}", frame.min_height));
    }
    if frame.place != Align::Start {
        line.push_str(&format!(" {:?}", frame.place));
    }
    if frame.padding != [0.; 4] {
        line.push_str(&format!(" pad{:?}", frame.padding));
    }
    if frame.radius != [0.; 4] {
        line.push_str(&format!(" round{}", frame.radius[0]));
    }
    if let Some(color) = frame.background {
        line.push_str(&format!(" on{color}"));
    }
    if let Some(border) = frame.borders.iter().flatten().next() {
        line.push_str(&format!(" border{}{}", border.width, border.color));
    }
    if let Some(link) = &frame.link {
        line.push_str(&format!(" ->{} ({})", link.url, link.label));
    }
    line
}

fn write_block(block: &Block, depth: usize, out: &mut String) {
    let inside = "  ".repeat(depth + 1);
    match block {
        Block::Text(text) => {
            let style = &text.style;
            let mut line = String::from("text");
            if let Some(size) = style.size {
                line.push_str(&format!(" {size}px"));
            }
            if style.align != Align::Start {
                line.push_str(&format!(" {:?}", style.align));
            }
            if style.color != LIGHT.text {
                line.push_str(&format!(" {}", style.color));
            }
            if let Slot::Color(color) = style.slot {
                line.push_str(&format!(" slot{color}"));
            }
            if let Some(link) = &text.link {
                line.push_str(&format!(" ->{} ({})", link.url, link.label));
            }
            out.push_str(&format!("{line} {}\n", text.html));
        }
        Block::Image(image) => {
            let round = if image.radius[0] > 0. { " round" } else { "" };
            out.push_str(&format!("image{}{round} {:?} {}\n", length(image.width), image.place, image.source));
        }
        Block::Frame(frame) => {
            out.push_str(&format!("frame{}\n", frame_line(frame)));
            write(&frame.blocks, depth + 1, out);
        }
        Block::Table(table) => {
            out.push_str(&format!("table{} {:?} gap{}\n", frame_line(&table.frame), table.columns, table.gap));
            for row in &table.rows {
                out.push_str(&format!("{inside}row\n"));
                for cell in &row.cells {
                    let rigid = if cell.rigid { " rigid" } else { "" };
                    out.push_str(&format!("{inside}  cell{}{rigid}{}\n", cell.span, frame_line(&cell.frame)));
                    write(&cell.frame.blocks, depth + 3, out);
                }
            }
        }
        Block::Line(line) => {
            let apart = if line.apart { " apart" } else { "" };
            out.push_str(&format!("line {:?}{apart}\n", line.align));
            for block in &line.blocks {
                out.push_str(&inside);
                write_block(block, depth + 1, out);
            }
        }
        Block::Space(height) => out.push_str(&format!("space {height}\n")),
        Block::Rule => out.push_str("rule\n"),
    }
}
