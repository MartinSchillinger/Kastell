//! Copying links, so that they stay links where they are pasted.
//!
//! GPUI's clipboard holds plain text only. Links therefore go through the
//! system's clipboard directly, as HTML and as text, and through GPUI where
//! that is not possible.

use std::cell::RefCell;

use gpui_kit::{App, ClipboardItem, Global};
use kastell_core::richtext::link_html;

/// The system's clipboard, once something was copied to it. It stays open:
/// on Linux it hands the copied link to other programs when they paste.
#[derive(Default)]
struct SystemClipboard(RefCell<Option<arboard::Clipboard>>);

impl Global for SystemClipboard {}

/// Lets links go to the system's clipboard. Tests do without, so that they
/// leave the real one alone.
pub fn init(cx: &mut App) {
    cx.set_global(SystemClipboard::default());
}

/// Copies a link that reads `text`. Programs that take plain text only get
/// the address.
pub fn copy_link(url: &str, text: &str, cx: &mut App) {
    if let Some(clipboard) = cx.try_global::<SystemClipboard>() {
        match write_html(&mut clipboard.0.borrow_mut(), &link_html(url, text), url) {
            Ok(()) => return,
            Err(error) => tracing::warn!(%error, "a link was copied as plain text only"),
        }
    }
    cx.write_to_clipboard(ClipboardItem::new_string(url.to_owned()));
}

fn write_html(open: &mut Option<arboard::Clipboard>, html: &str, plain: &str) -> Result<(), arboard::Error> {
    let clipboard = match open {
        Some(clipboard) => clipboard,
        None => open.insert(arboard::Clipboard::new()?),
    };
    clipboard.set_html(html, Some(plain))
}
