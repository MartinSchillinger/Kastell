//! Lines of text, and what stands in them.

use super::*;

/// Text of more than this many letters needs room for line breaks of its
/// own, so it does not stand in pieces next to each other.
const LONG_PIECE: usize = 60;

/// The size of text and the height of its lines.
type Measure = (Option<f32>, Option<f32>);

/// A line without anything in it.
const EMPTY_LINE: &str = "<p></p>";

impl Builder<'_> {
    /// Makes blocks of the text gathered so far. `context` is that of the
    /// block it stands in.
    pub(super) fn end_text(&self, items: &mut Vec<Item>, context: &Context, out: &mut Blocks) {
        let items = std::mem::take(items);
        if items.is_empty() {
            return;
        }
        let mut lines: Vec<Vec<Item>> = vec![Vec::new()];
        for item in items {
            match item {
                Item::Break => lines.push(Vec::new()),
                Item::Text(run) if run.preformatted && run.text.contains('\n') => {
                    for (i, part) in run.text.split('\n').enumerate() {
                        if i > 0 {
                            lines.push(Vec::new());
                        }
                        let text = part.trim_end_matches('\r').to_owned();
                        let look = run.look.clone();
                        lines.last_mut().expect("one line").push(Item::Text(Run { text, look, ..run }));
                    }
                }
                item => lines.last_mut().expect("one line").push(item),
            }
        }
        let broken = lines.len() > 1;
        for line in &mut lines {
            collapse_spaces(line);
        }
        // A break ends its line and starts none.
        if lines.last().is_some_and(Vec::is_empty) {
            lines.pop();
        }
        if !broken && lines.iter().all(Vec::is_empty) {
            return;
        }
        for line in lines {
            self.line(line, context, out);
        }
    }

    fn line(&self, mut line: Vec<Item>, context: &Context, out: &mut Blocks) {
        if line.is_empty() {
            let (color, link) =
                (self.palette.text(context.color, context.surface), self.palette.link(None, context.surface));
            let style = TextStyle {
                size: context.size,
                line_height: context.line_pixels(),
                color,
                link,
                slot: Slot::Unused,
                align: context.align,
                gap: 0.,
            };
            // It joins the text around it, if that looks the same.
            out.push(0., Block::Text(Text { html: EMPTY_LINE.into(), style, link: None }), 0.);
            return;
        }
        if let [Item::Image(..)] = line.as_slice()
            && let Some(Item::Image(image, [above, below], _)) = line.pop()
        {
            out.push(above, Block::Image(image), below);
            return;
        }
        if line.iter().any(|item| matches!(item, Item::Boxed(..))) {
            self.boxes_in_line(line, context, out);
            return;
        }
        // Text of several sizes stands in pieces next to each other, if it
        // is short. The text view has only one size.
        let pieces = split_by_size(&line);
        if pieces.len() > 1 && line.iter().map(letters).sum::<usize>() <= LONG_PIECE {
            // One link stays one link.
            let link = single_link(&line).filter(|link| link.plain);
            if link.is_some() {
                for item in &mut line {
                    match item {
                        Item::Text(run) => {
                            run.color = run.link_color;
                            run.look.link = None;
                        }
                        Item::Image(image, _, link) => (image.link, *link) = (None, None),
                        _ => {}
                    }
                }
            }
            let label = label_of(&line);
            let mut blocks = Vec::new();
            for count in pieces {
                let mut piece: Vec<Item> = line.drain(..count).collect();
                trim(&mut piece);
                if let [Item::Image(..)] = piece.as_slice()
                    && let Some(Item::Image(image, ..)) = piece.pop()
                {
                    blocks.push(Block::Image(image));
                } else if !piece.is_empty() {
                    blocks.push(Block::Text(self.text(piece, Align::Start, context)));
                }
            }
            let align = if link.is_some() { Align::Start } else { context.align };
            let mut block = Block::Line(Line { align, apart: false, gap: 4., blocks });
            if let Some(link) = link {
                block = Block::Frame(Frame {
                    fits: true,
                    place: context.align,
                    link: Some(LinkTo { url: link.url.clone(), label }),
                    blocks: vec![Placed { before: 0., block }],
                    ..Frame::default()
                });
            }
            out.push(0., block, 0.);
            return;
        }
        let text = self.text(line, context.align, context);
        out.push(0., Block::Text(text), 0.);
    }

    fn boxes_in_line(&self, line: Vec<Item>, context: &Context, out: &mut Blocks) {
        let (mut start, mut rest, mut end) = (Vec::new(), Vec::new(), Vec::new());
        let mut piece = Vec::new();
        let mut gap = 0f32;
        for item in line {
            match item {
                Item::Boxed(block, float) => {
                    if !piece.is_empty() {
                        rest.extend(self.piece(&mut piece, context, &mut gap));
                    }
                    match float {
                        Some(false) => start.push(block),
                        Some(true) => end.insert(0, block),
                        None => rest.push(block),
                    }
                }
                item => piece.push(item),
            }
        }
        rest.extend(self.piece(&mut piece, context, &mut gap));
        let apart = !end.is_empty() && !(start.is_empty() && rest.is_empty());
        let floats = !start.is_empty() || !end.is_empty();
        let align = match (floats, start.is_empty() && rest.is_empty()) {
            (true, true) => Align::End,
            (true, false) => Align::Start,
            _ => context.align,
        };
        let mut blocks = start;
        blocks.append(&mut rest);
        blocks.append(&mut end);
        let given = |block: &Block| match block {
            Block::Frame(frame) => frame.width.is_some(),
            Block::Table(table) => table.frame.width.is_some(),
            _ => false,
        };
        // Columns with a width share the line to the last pixel.
        let gap = if blocks.iter().any(given) { 0. } else { gap };
        if blocks.len() == 1
            && let Some(mut block) = blocks.pop()
        {
            match &mut block {
                Block::Frame(frame) if frame.place == Align::Start => frame.place = align,
                Block::Table(table) if table.frame.place == Align::Start => table.frame.place = align,
                _ => {}
            }
            out.push(0., block, 0.);
            return;
        }
        out.push(0., Block::Line(Line { align, apart, gap, blocks }), 0.);
    }

    /// The text between two boxes.
    fn piece(&self, piece: &mut Vec<Item>, context: &Context, gap: &mut f32) -> Option<Block> {
        let mut piece = std::mem::take(piece);
        // The space between two boxes in the source keeps them apart.
        if piece
            .iter()
            .any(|item| matches!(item, Item::Text(run) if run.text.starts_with(' ') || run.text.ends_with(' ')))
        {
            *gap = 4.;
        }
        trim(&mut piece);
        if let [Item::Image(..)] = piece.as_slice()
            && let Some(Item::Image(image, ..)) = piece.pop()
        {
            return Some(Block::Image(image));
        }
        (!piece.is_empty()).then(|| Block::Text(self.text(piece, Align::Start, context)))
    }

    /// One paragraph of text and small images.
    fn text(&self, line: Vec<Item>, align: Align, context: &Context) -> Text {
        // What most of the text looks like, and what stands out.
        let mut colors: Vec<(Color, usize)> = Vec::new();
        let mut links: Vec<(Color, usize)> = Vec::new();
        let mut sizes: Vec<(Measure, usize)> = Vec::new();
        for item in &line {
            let Item::Text(run) = item else { continue };
            let count = run.text.trim().chars().count();
            if run.look.link.is_some() {
                tally(&mut links, run.link_color, count);
            } else {
                tally(&mut colors, run.color, count);
            }
            tally(&mut sizes, (run.size, run.line_height), count);
        }
        for list in [&mut colors, &mut links] {
            list.retain(|(_, count)| *count > 0);
            list.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        }
        let color = colors.first().map_or_else(|| self.palette.text(context.color, context.surface), |c| c.0);
        let link_color = links.first().map_or_else(|| self.palette.link(None, context.surface), |c| c.0);
        let has_code = line.iter().any(|item| matches!(item, Item::Text(run) if run.look.code));
        let slot = match colors.get(1) {
            Some((second, _)) => Slot::Color(*second),
            None if has_code => Slot::Code,
            None => Slot::Unused,
        };
        let (size, line_height) =
            sizes.iter().max_by_key(|(_, count)| *count).map_or((context.size, context.line_pixels()), |s| s.0);
        // A line that is one link, and shall not look like it.
        let mut whole = None;
        if let Some(link) = single_link(&line)
            && link.plain
        {
            whole = Some(LinkTo { url: link.url.clone(), label: label_of(&line) });
        }
        let style = TextStyle {
            size,
            line_height,
            color: if whole.is_some() { link_color } else { color },
            link: link_color,
            slot,
            align,
            gap: 0.,
        };
        let mut html = String::from("<p>");
        let mut open: Option<Rc<Link>> = None;
        for item in &line {
            let link = match item {
                Item::Text(run) => run.look.link.clone(),
                Item::Image(_, _, link) => link.clone(),
                _ => continue,
            };
            if whole.is_none() && link != open {
                if open.is_some() {
                    html.push_str("</a>");
                }
                if let Some(link) = &link {
                    html.push_str("<a href=\"");
                    escape(&link.url, true, &mut html);
                    html.push_str("\">");
                }
                open = link;
            }
            match item {
                Item::Text(run) => {
                    let coded = matches!(slot, Slot::Color(second) if run.look.link.is_none() && run.color == second)
                        || slot == Slot::Code && run.look.code;
                    write_run(run, coded, &mut html);
                }
                Item::Image(image, ..) => write_image(image, &mut html),
                _ => {}
            }
        }
        if open.is_some() {
            html.push_str("</a>");
        }
        html.push_str("</p>");
        Text { html, style, link: whole }
    }
}

impl Image {
    fn is_measured(&self) -> bool {
        matches!((self.width, self.height), (Some(Length::Pixels(_)), Some(_)))
    }
}

/// Turns images into text, which knows how to measure them, all but those that
/// have round corners or both sizes, and empty lines that stayed alone into space.
pub(super) fn finish(block: &mut Block) {
    match block {
        Block::Text(text) if text.html == EMPTY_LINE => {
            let TextStyle { size, line_height, .. } = text.style;
            *block = Block::Space(line_height.unwrap_or(size.unwrap_or(TEXT_SIZE) * 1.5));
        }
        Block::Image(image) if image.radius == [0.; 4] && !image.is_measured() => {
            let mut html = String::from("<p>");
            if let Some(link) = &image.link {
                html.push_str("<a href=\"");
                escape(&link.url, true, &mut html);
                html.push_str("\">");
            }
            write_image(image, &mut html);
            html.push_str(if image.link.is_some() { "</a></p>" } else { "</p>" });
            let style = TextStyle {
                size: None,
                // The line of a small image is no higher than the image.
                line_height: image.height.filter(|height| *height < TEXT_SIZE * 1.5),
                color: image.color,
                link: image.color,
                slot: Slot::Unused,
                align: image.place,
                gap: 0.,
            };
            *block = Block::Text(Text { html, style, link: None });
        }
        Block::Frame(frame) => frame.blocks.iter_mut().for_each(|placed| finish(&mut placed.block)),
        Block::Table(table) => {
            let cells = table.rows.iter_mut().flat_map(|row| &mut row.cells);
            cells.flat_map(|cell| &mut cell.frame.blocks).for_each(|placed| finish(&mut placed.block));
        }
        Block::Line(line) => line.blocks.iter_mut().for_each(finish),
        Block::Text(_) | Block::Image(_) | Block::Space(_) | Block::Rule => {}
    }
}

fn tally<T: PartialEq>(list: &mut Vec<(T, usize)>, value: T, count: usize) {
    match list.iter_mut().find(|(known, _)| *known == value) {
        Some((_, sum)) => *sum += count,
        None => list.push((value, count)),
    }
}

/// The link all of a line is in.
fn single_link(line: &[Item]) -> Option<Rc<Link>> {
    let mut link: Option<&Rc<Link>> = None;
    for item in line {
        let this = match item {
            Item::Text(run) if run.text.trim().is_empty() => continue,
            Item::Text(run) => run.look.link.as_ref()?,
            Item::Image(_, _, link) => link.as_ref()?,
            _ => return None,
        };
        if link.is_some_and(|link| !Rc::ptr_eq(link, this)) {
            return None;
        }
        link = Some(this);
    }
    link.cloned()
}

fn write_run(run: &Run, coded: bool, html: &mut String) {
    let look = &run.look;
    let mark = look.marked.map(|color| format!("mark style=\"background-color:{color}\""));
    let tags = [
        (coded, "code"),
        (look.bold, "b"),
        (look.italic, "i"),
        (look.underline, "u"),
        (look.strike, "s"),
        (look.raised == Some(true), "sup"),
        (look.raised == Some(false), "sub"),
        (mark.is_some(), mark.as_deref().unwrap_or("mark")),
    ];
    let open = || tags.iter().filter(|(on, _)| *on && !run.text.trim().is_empty());
    for (_, tag) in open() {
        html.push('<');
        html.push_str(tag);
        html.push('>');
    }
    escape(&run.text, false, html);
    for (_, tag) in open().collect::<Vec<_>>().into_iter().rev() {
        html.push_str("</");
        html.push_str(tag.split(' ').next().unwrap_or(tag));
        html.push('>');
    }
}

fn write_image(image: &Image, html: &mut String) {
    html.push_str("<img src=\"");
    escape(&image.source, true, html);
    html.push_str("\" alt=\"");
    escape(&image.label, true, html);
    html.push('"');
    if let Some(width) = image.width {
        let width = match width {
            Length::Pixels(pixels) => pixels.to_string(),
            Length::Share(share) => format!("{}%", share * 100.),
        };
        html.push_str(&format!(" width=\"{width}\""));
    }
    if let Some(height) = image.height {
        html.push_str(&format!(" height=\"{height}\""));
    }
    html.push_str(" align=\"middle\">");
}

/// The words of a line, or the names of its images if there are none.
fn label_of(line: &[Item]) -> String {
    let (mut words, mut names) = (String::new(), String::new());
    for item in line {
        match item {
            Item::Text(run) => words.push_str(&run.text),
            Item::Image(image, ..) => names.push_str(&image.label),
            _ => {}
        }
    }
    if words.trim().is_empty() { names } else { words }.trim().to_owned()
}

fn letters(item: &Item) -> usize {
    match item {
        Item::Text(run) => run.text.chars().count(),
        _ => 0,
    }
}

/// How many items in a row go together: text of one size, and an image in
/// front of all of it alone.
fn split_by_size(line: &[Item]) -> Vec<usize> {
    let mut pieces: Vec<usize> = Vec::new();
    let mut last: Option<Option<f32>> = None;
    for (i, item) in line.iter().enumerate() {
        let size = match item {
            Item::Text(run) if !run.text.trim().is_empty() => Some(run.size),
            _ => None,
        };
        let after_icon = i == 1 && matches!(line[0], Item::Image(..));
        match (pieces.last_mut(), size) {
            (Some(count), None) if !after_icon => *count += 1,
            (Some(count), Some(size)) if !after_icon && last.is_none_or(|last| last == size) => {
                *count += 1;
                last = Some(size);
            }
            (_, size) => {
                pieces.push(1);
                last = size.or(last);
            }
        }
    }
    pieces
}

/// White space in the source is one space, and none at the ends of a line.
fn collapse_spaces(line: &mut Vec<Item>) {
    let mut after_space = true;
    for item in line.iter_mut() {
        match item {
            Item::Text(run) if run.preformatted => {
                // Spaces count here, so none of them may be taken away later.
                run.text = run.text.replace('\t', "        ").replace(' ', "\u{a0}");
                after_space = false;
            }
            Item::Text(run) => {
                let mut text = String::with_capacity(run.text.len());
                for c in run.text.chars() {
                    // Senders fill the preview with characters nobody sees.
                    if matches!(c, '\u{34f}' | '\u{200b}' | '\u{200c}' | '\u{feff}' | '\u{ad}' | '\u{2007}') {
                        continue;
                    }
                    if c.is_ascii_whitespace() {
                        if !after_space {
                            text.push(' ');
                        }
                        after_space = true;
                    } else {
                        text.push(c);
                        after_space = false;
                    }
                }
                run.text = text;
            }
            // Spaces around boxes tell how far they are apart.
            Item::Boxed(..) | Item::Image(..) => after_space = false,
            Item::Break => {}
        }
    }
    trim(line);
}

fn trim(line: &mut Vec<Item>) {
    line.retain(|item| !matches!(item, Item::Text(run) if run.text.is_empty()));
    while let Some(Item::Text(run)) = line.last_mut() {
        run.text.truncate(run.text.trim_end_matches(' ').len());
        if !run.text.is_empty() {
            break;
        }
        line.pop();
    }
    while let Some(Item::Text(run)) = line.first_mut() {
        run.text = run.text.trim_start_matches(' ').to_owned();
        if !run.text.is_empty() {
            break;
        }
        line.remove(0);
    }
}
