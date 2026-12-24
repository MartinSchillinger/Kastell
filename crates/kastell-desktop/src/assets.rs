//! The icons Kastell uses, on top of the default component icons.
//!
//! Only the icons listed here are embedded, not the whole Lucide catalog.

use std::borrow::Cow;

use gpui_kit::assets::{Assets, icon_assets};
use gpui_kit::{AssetSource, SharedString};

icon_assets!(
    ExtraIcons,
    [
        Archive,
        Bell,
        Bold,
        CalendarDays,
        CalendarPlus,
        ArrowLeft,
        Check,
        CodeXml,
        Copy,
        Download,
        ExternalLink,
        FileBraces,
        FileDown,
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
        Languages,
        LayoutGrid,
        Link,
        List,
        ListOrdered,
        Lock,
        Funnel,
        Mail,
        MailCheck,
        MailOpen,
        Monitor,
        Paperclip,
        Pencil,
        Phone,
        Pin,
        PinOff,
        RefreshCw,
        RemoveFormatting,
        Reply,
        ReplyAll,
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
    use gpui_kit::assets::IconName;

    use super::*;

    #[test]
    fn every_icon_kastell_uses_is_embedded() {
        for icon in [
            IconName::Archive,
            IconName::FolderInput,
            IconName::Forward,
            IconName::Mail,
            IconName::MailOpen,
            IconName::Monitor,
            IconName::Paperclip,
            IconName::Reply,
            IconName::ReplyAll,
            IconName::Send,
            IconName::ShieldAlert,
            IconName::SquarePen,
            IconName::Trash,
            IconName::UserPlus,
            IconName::Signature,
            IconName::UserCog,
            IconName::Users,
            IconName::Pencil,
            IconName::Phone,
            IconName::Bell,
            IconName::Share2,
            IconName::CalendarPlus,
            IconName::CalendarDays,
            IconName::SwatchBook,
            IconName::Languages,
            IconName::FileDown,
            IconName::FileUp,
            IconName::FileBraces,
            IconName::FolderOpen,
            IconName::RefreshCw,
            IconName::ArrowLeft,
            IconName::Copy,
            IconName::Bold,
            IconName::Italic,
            IconName::Underline,
            IconName::Strikethrough,
            IconName::Heading,
            IconName::List,
            IconName::ListOrdered,
            IconName::TextQuote,
            IconName::Link,
            IconName::RemoveFormatting,
            IconName::Pin,
            IconName::PinOff,
            // From the default set.
            IconName::Calendar,
            IconName::ChevronLeft,
            IconName::ChevronRight,
            IconName::Close,
            IconName::Bot,
            IconName::Palette,
            IconName::Inbox,
            IconName::File,
            IconName::FileText,
            IconName::Folder,
            IconName::Star,
            IconName::StarFill,
            IconName::Search,
            IconName::ChevronsUpDown,
            IconName::Settings,
            IconName::Sun,
            IconName::Moon,
            IconName::Plus,
            IconName::SlidersHorizontal,
            IconName::Check,
            IconName::FolderPlus,
            IconName::FolderTree,
            IconName::Download,
            IconName::ExternalLink,
        ] {
            let path = icon.path();
            assert!(KastellAssets.load(&path).unwrap().is_some(), "{path} is missing");
        }
    }
}
