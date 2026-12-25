//! The icons Kastell uses, on top of the default component icons.
//!
//! Only the icons listed here are embedded, not the whole Lucide catalog.

use std::borrow::Cow;

use gpui_kit::assets::{Assets, icon_assets};
use gpui_kit::{AssetSource, SharedString};

icon_assets!(
    ExtraIcons,
    [
        AppWindow,
        Archive,
        Bell,
        Bold,
        CalendarDays,
        CalendarPlus,
        ArrowLeft,
        AtSign,
        Check,
        Clock,
        CodeXml,
        Command,
        Copy,
        CornerLeftUp,
        Download,
        ExternalLink,
        Eye,
        EyeOff,
        FileArchive,
        FileBraces,
        FileDown,
        FileImage,
        FileMusic,
        FilePlay,
        FileUp,
        FolderOpen,
        FolderInput,
        FolderPlus,
        FolderTree,
        Forward,
        Heading,
        Info,
        Italic,
        KeyRound,
        Keyboard,
        Languages,
        LayoutGrid,
        Link,
        List,
        ListOrdered,
        Lock,
        LogOut,
        Funnel,
        LockOpen,
        Mail,
        MailCheck,
        MailOpen,
        MapPin,
        Monitor,
        PanelLeftClose,
        PanelLeftOpen,
        Paperclip,
        Pencil,
        Phone,
        Pin,
        PinOff,
        Printer,
        RefreshCw,
        RemoveFormatting,
        Reply,
        ReplyAll,
        RotateCcw,
        Save,
        ScanText,
        Send,
        Share2,
        ShieldAlert,
        ShieldCheck,
        Signature,
        SlidersHorizontal,
        SquarePen,
        Strikethrough,
        SwatchBook,
        TextQuote,
        Trash,
        TreePalm,
        Underline,
        Undo2,
        Upload,
        UserCog,
        UserPlus,
        Users,
        Zap,
    ]
);

/// Kastell's own icons, drawn like Lucide's, for what the catalog lacks.
const OWN_ICONS: [(&str, &[u8]); 1] = [(GMAIL_ICON, include_bytes!("../assets/icons/gmail.svg"))];

/// Marks accounts at Google; for [`gpui_kit::component::Icon::path`].
pub const GMAIL_ICON: &str = "icons/kastell/gmail.svg";

/// The asset source of the app: Kastell's extra icons, then the defaults.
pub struct KastellAssets;

impl AssetSource for KastellAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = OWN_ICONS.iter().find(|(own, _)| *own == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths
            .extend(OWN_ICONS.iter().filter(|(own, _)| own.starts_with(path)).map(|(own, _)| SharedString::from(*own)));
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names after `IconName::` in Kastell's source, in the spelling of
    /// their files: `Share2` is `share-2`.
    fn used_icons(dir: &std::path::Path, icons: &mut std::collections::BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                used_icons(&path, icons);
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            for rest in source.split("IconName::").skip(1) {
                let name = rest.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
                let mut file = String::new();
                for c in name.chars() {
                    if !file.is_empty() && !c.is_ascii_lowercase() {
                        file.push('-');
                    }
                    file.push(c.to_ascii_lowercase());
                }
                if !file.is_empty() {
                    icons.insert(file);
                }
            }
        }
    }

    #[test]
    fn every_icon_kastell_uses_is_embedded() {
        let mut icons = std::collections::BTreeSet::new();
        used_icons(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")), &mut icons);
        assert!(icons.contains("share-2") && icons.contains("inbox"), "{icons:?}");
        let missing: Vec<_> =
            icons.into_iter().filter(|icon| KastellAssets.load(&format!("icons/{icon}.svg")).is_err()).collect();
        assert!(missing.is_empty(), "missing in icon_assets!: {missing:?}");
    }
}
