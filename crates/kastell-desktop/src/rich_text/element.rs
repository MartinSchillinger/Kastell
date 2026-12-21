//! The element that lays out the editor's lines inside an editor-host scope,
//! keeps the geometry they report, and draws the caret on top.

use gpui_kit::base::text::editor_host::collect_leaf_geometry;
use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, ElementInputHandler, Entity, GlobalElementId, InspectorElementId,
    LayoutId, PaintQuad, Pixels, Window, fill, px, size,
};

use super::RichTextEditor;

pub struct Content {
    editor: Entity<RichTextEditor>,
    child: Option<AnyElement>,
}

impl Content {
    pub fn new(editor: Entity<RichTextEditor>, child: AnyElement) -> Self {
        Self { editor, child: Some(child) }
    }
}

impl Element for Content {
    type RequestLayoutState = AnyElement;
    type PrepaintState = Option<PaintQuad>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let mut child = self.child.take().expect("laid out once");
        (child.request_layout(window, cx), child)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        child: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<PaintQuad> {
        let decorations = self.editor.read(cx).decorations(cx);
        let (_, geometry) = collect_leaf_geometry(decorations, || child.prepaint(window, cx));
        let color = cx.theme().caret;
        let (caret, scrolled) = self.editor.update(cx, |editor, _| {
            editor.geometry = geometry;
            (editor.caret(), editor.reveal_caret())
        });
        if scrolled {
            window.refresh();
        }
        caret.map(|(origin, height)| fill(Bounds::new(origin, size(px(1.5), height)), color))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child: &mut AnyElement,
        caret: &mut Option<PaintQuad>,
        window: &mut Window,
        cx: &mut App,
    ) {
        child.paint(window, cx);
        let focus = self.editor.read(cx).focus_handle.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.editor.clone()), cx);
        if focus.is_focused(window)
            && let Some(caret) = caret.take()
        {
            window.paint_quad(caret);
        }
    }
}
