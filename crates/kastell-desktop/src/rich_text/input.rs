//! Typing and input methods: the platform sees the document as one text with
//! a line break between lines, counted in UTF-16.

use std::ops::Range;

use gpui_kit::{Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point};
use kastell_core::richtext::Pos;

use super::{Edit, RichTextEditor};

impl RichTextEditor {
    fn to_utf16(&self, pos: Pos) -> usize {
        let flat = self.doc.flat_text();
        let offset = self.doc.flat_offset(self.doc.clamp(pos)).min(flat.len());
        flat[..offset].encode_utf16().count()
    }

    fn pos_at_utf16(&self, utf16: usize) -> Pos {
        let flat = self.doc.flat_text();
        let mut count = 0;
        for (offset, c) in flat.char_indices() {
            if count >= utf16 {
                return self.doc.pos_at(offset);
            }
            count += c.len_utf16();
        }
        self.doc.end()
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<Pos> {
        self.pos_at_utf16(range.start)..self.pos_at_utf16(range.end)
    }

    fn range_to_utf16(&self, range: &Range<Pos>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }
}

impl EntityInputHandler for RichTextEditor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range);
        *adjusted = Some(self.range_to_utf16(&range));
        Some(self.doc.text_in(range))
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let (start, end) = self.ordered();
        Some(UTF16Selection { range: self.range_to_utf16(&(start..end)), reversed: self.head < self.anchor })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.range_from_utf16(&r)).or_else(|| self.marked.take());
        self.marked = None;
        let kind = if text.chars().count() == 1 { Edit::Typing } else { Edit::Other };
        self.replace(range, text, kind, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.range_from_utf16(&r)).or_else(|| self.marked.take());
        let inserted = self.replace(range, text, Edit::Typing, cx);
        self.marked = (!text.is_empty()).then(|| inserted.clone());
        if let Some(selected) = selected {
            let base = self.to_utf16(inserted.start);
            let len = text.encode_utf16().count();
            let start = self.pos_at_utf16(base + selected.start.min(len));
            let end = self.pos_at_utf16(base + selected.end.min(len));
            self.anchor = start;
            self.head = end;
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range);
        let geometry = self.geometry.get(&(range.start.block as u64))?;
        let start = geometry.position_for_index(range.start.offset);
        let end =
            if range.end.block == range.start.block { geometry.position_for_index(range.end.offset) } else { start };
        let height = geometry.line_height();
        Some(Bounds::from_corners(start, point(end.x.max(start.x), start.y + height)))
    }

    fn character_index_for_point(&mut self, at: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        self.hit(at).map(|(pos, _)| self.to_utf16(pos))
    }
}
