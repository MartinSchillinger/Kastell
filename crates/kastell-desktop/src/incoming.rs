//! Care with what other people send: the links in their messages and the
//! files they attach.

use std::path::Path;

use gpui_kit::base::TextView;
use gpui_kit::component::ActiveTheme;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{AnyView, App, ClipboardItem, ParentElement, SharedString, Styled, Window, div};
use kastell_core::html::codes::copied_code;
use kastell_core::html::safe_link;

use crate::i18n::t;
use crate::text_size::{SmallestText as _, sized};
use crate::toast;

/// File types that run a program or change the system when opened, on any
/// of the systems Kastell runs on, or that carry other files past the
/// system's own warnings (disk images). Lower case.
const PROGRAMS: &[&str] = &[
    // Windows
    "ade",
    "adp",
    "appinstaller",
    "application",
    "appref-ms",
    "appx",
    "appxbundle",
    "bat",
    "cab",
    "chm",
    "cmd",
    "com",
    "cpl",
    "crx",
    "diagcab",
    "dll",
    "exe",
    "gadget",
    "grp",
    "hlp",
    "hta",
    "inf",
    "ins",
    "isp",
    "jar",
    "jnlp",
    "job",
    "js",
    "jse",
    "library-ms",
    "lnk",
    "mcf",
    "mde",
    "msc",
    "msh",
    "msh1",
    "msh2",
    "mshxml",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "mst",
    "msu",
    "ocx",
    "osd",
    "pcd",
    "pif",
    "prf",
    "prg",
    "printerexport",
    "ps1",
    "ps1xml",
    "ps2",
    "ps2xml",
    "psc1",
    "psc2",
    "psd1",
    "psm1",
    "rdp",
    "reg",
    "rgs",
    "scf",
    "scr",
    "sct",
    "scx",
    "search-ms",
    "searchconnector-ms",
    "settingcontent-ms",
    "shb",
    "shs",
    "sys",
    "theme",
    "themepack",
    "udl",
    "url",
    "vb",
    "vbe",
    "vbs",
    "vxd",
    "website",
    "wim",
    "ws",
    "wsb",
    "wsc",
    "wsf",
    "wsh",
    "xbap",
    "xnk",
    // Office files with macros or add-ins
    "accda",
    "accdb",
    "accde",
    "accdr",
    "docm",
    "dotm",
    "iqy",
    "mda",
    "mdb",
    "mdz",
    "one",
    "onepkg",
    "potm",
    "ppam",
    "ppsm",
    "pptm",
    "sldm",
    "slk",
    "vsto",
    "wll",
    "xla",
    "xlam",
    "xll",
    "xlsb",
    "xlsm",
    "xltm",
    // Disk images
    "dmg",
    "img",
    "iso",
    "vhd",
    "vhdx",
    // macOS
    "action",
    "app",
    "applescript",
    "command",
    "fileloc",
    "inetloc",
    "mobileconfig",
    "mpkg",
    "osx",
    "pkg",
    "scpt",
    "scptd",
    "terminal",
    "tool",
    "webloc",
    "workflow",
    // Linux and scripts everywhere
    "appimage",
    "bash",
    "bin",
    "csh",
    "deb",
    "desktop",
    "elf",
    "flatpak",
    "flatpakref",
    "ksh",
    "out",
    "php",
    "pl",
    "py",
    "pyc",
    "pyw",
    "rb",
    "rpm",
    "run",
    "sh",
    "snap",
    "zsh",
];

/// The file type of a name if opening it could start a program.
pub fn program_type(name: &str) -> Option<String> {
    // Windows ignores dots and spaces at the end.
    let name = name.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let (_, extension) = name.rsplit_once('.')?;
    let extension = extension.trim().to_lowercase();
    PROGRAMS.contains(&extension.as_str()).then_some(extension)
}

/// Text without invisible characters that change the order or the look of
/// the others: with them, `invoice_fdp.exe` can read `invoice_exe.pdf`.
pub fn without_hidden(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !matches!(c,
                '\u{061c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .collect()
}

/// Notes on a file that it came from the internet, as browsers do, so that
/// Windows (SmartScreen) and Office (Protected View) take care with it.
/// Other systems, and drives that can't keep the note, do without.
pub fn mark_from_internet(path: &Path) {
    if cfg!(windows) {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        if let Err(error) = std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n") {
            tracing::warn!(%error, "could not mark a file as coming from the internet");
        }
    }
}

/// Lets a message's text show where its links lead and open only those
/// that [`safe_link`] accepts. A click on a one-time code copies it.
/// `on_right_click` gets the link of a right click, for a menu.
pub fn with_safe_links(
    text: TextView,
    on_right_click: impl Fn(&SharedString, &mut App) + Send + Sync + 'static,
) -> TextView {
    text.link_tooltip(link_tooltip).on_link_click(move |link, event, _, cx| {
        if event.is_right_click() {
            on_right_click(link, cx);
        } else {
            follow_link(link, cx);
        }
    })
}

/// Tells where a link of a message leads.
pub fn link_tooltip(link: &SharedString, window: &mut Window, cx: &mut App) -> AnyView {
    if copied_code(link).is_some() {
        return Tooltip::new(t(cx, "code-copy")).build(window, cx);
    }
    let target = safe_link(link).map_or_else(|| link.to_string(), |url| url.to_string());
    Tooltip::element(move |_, cx| {
        div().max_w(sized(480.)).text_smallest(cx).text_color(cx.theme().popover_foreground).child(shortened(&target))
    })
    .build(window, cx)
}

/// Does what a click on a link of a message is for.
pub fn follow_link(link: &str, cx: &mut App) {
    match copied_code(link) {
        Some(code) => copy_code(code, cx),
        None => open_link(link, cx),
    }
}

/// Copies a one-time code. The message about it, which is also logged, does
/// not repeat the code.
pub fn copy_code(code: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(code.to_owned()));
    toast::success(t(cx, "toast-code-copied"), cx);
}

/// Opens a link of a message with the system's app for it.
pub fn open_link(link: &str, cx: &App) {
    match safe_link(link) {
        Some(url) => cx.open_url(url.as_str()),
        None => tracing::warn!("a link of a message was not opened: it leads to no page or address"),
    }
}

/// The start of a long link; the host, which matters most, comes first.
fn shortened(link: &str) -> String {
    const LONGEST: usize = 200;
    match link.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &link[..end]),
        None => link.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_files_that_run_programs() {
        for (name, expected) in [
            ("invoice.exe", "exe"),
            ("invoice.pdf.EXE", "exe"),
            ("invoice.pdf      .lnk", "lnk"),
            ("invoice.js. .", "js"),
            ("Report.docm", "docm"),
            ("start.desktop", "desktop"),
        ] {
            assert_eq!(program_type(name).as_deref(), Some(expected), "{name}");
        }
        for name in ["invoice.pdf", "photo.jpg", "letter.docx", "archive.zip", "exe", "", "notes.exe.txt"] {
            assert_eq!(program_type(name), None, "{name}");
        }
    }

    #[test]
    fn names_show_their_real_type() {
        assert_eq!(without_hidden("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(without_hidden("Grüße 👩‍🚀.pdf"), "Grüße 👩‍🚀.pdf");
    }

    #[test]
    fn long_links_are_cut() {
        assert_eq!(shortened("https://a.example/ü"), "https://a.example/ü");
        assert_eq!(shortened(&"ü".repeat(300)).chars().count(), 201);
    }
}
