//! Kastell's icon in the system tray (the notification area on Windows, the
//! menu bar on macOS, a StatusNotifierItem on Linux desktops).
//!
//! The icon shows a gold dot while inboxes hold unread mail and names the
//! number in its tooltip. Its menu opens Kastell, writes a new message or
//! quits. While the icon is there, closing the window keeps Kastell running
//! in the background (see [`crate::background`]).

use std::collections::HashMap;

use gpui_kit::{App, Global};
use kastell_core::account::AccountId;
use kastell_core::model::{Mailbox, MailboxRole};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::i18n::{t, t_args};

/// What the user picked on the tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Open,
    Compose,
    Quit,
}

/// The texts of the menu, in the user's language.
#[derive(Debug, Clone)]
pub struct Labels {
    pub open: String,
    pub compose: String,
    pub quit: String,
}

impl Labels {
    fn translated(cx: &App) -> Self {
        Self { open: t(cx, "tray-open").into(), compose: t(cx, "tray-compose").into(), quit: t(cx, "tray-quit").into() }
    }
}

/// The running tray icon and the unread counts it shows.
pub struct Tray {
    icon: platform::Icon,
    unread: HashMap<AccountId, u64>,
}

impl Global for Tray {}

/// Puts the icon into the tray. Returns `None` where the desktop has no
/// tray (for example GNOME without an extension); Kastell then quits when
/// its window closes, as before.
pub fn start(cx: &mut App) -> Option<UnboundedReceiver<TrayEvent>> {
    let (sender, receiver) = unbounded_channel();
    match platform::Icon::new(Labels::translated(cx), tooltip(0, cx), sender) {
        Ok(icon) => {
            cx.set_global(Tray { icon, unread: HashMap::new() });
            Some(receiver)
        }
        Err(error) => {
            tracing::info!(%error, "no tray icon");
            None
        }
    }
}

/// Whether the icon is there, so that Kastell can run without a window.
pub fn is_running(cx: &App) -> bool {
    cx.has_global::<Tray>()
}

/// Takes an account's latest mailboxes into the icon's count.
pub fn set_mailboxes(account: AccountId, mailboxes: &[Mailbox], cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let unread = inbox_unread(mailboxes);
    if cx.global::<Tray>().unread.get(&account) == Some(&unread) {
        return;
    }
    cx.global_mut::<Tray>().unread.insert(account, unread);
    refresh(cx);
}

/// Forgets a removed account.
pub fn forget(account: AccountId, cx: &mut App) {
    if cx.has_global::<Tray>() && cx.global_mut::<Tray>().unread.remove(&account).is_some() {
        refresh(cx);
    }
}

/// Shows the menu and the tooltip in the language that was just chosen.
pub fn language_changed(cx: &mut App) {
    if cx.has_global::<Tray>() {
        let labels = Labels::translated(cx);
        cx.global_mut::<Tray>().icon.relabel(labels);
        refresh(cx);
    }
}

/// The number the icon shows: unread mail in all inboxes.
pub fn total(cx: &App) -> u64 {
    cx.try_global::<Tray>().map_or(0, |tray| tray.unread.values().sum())
}

fn refresh(cx: &mut App) {
    let total = total(cx);
    let tooltip = tooltip(total, cx);
    cx.global_mut::<Tray>().icon.show(total, tooltip);
}

pub fn inbox_unread(mailboxes: &[Mailbox]) -> u64 {
    mailboxes.iter().filter(|m| m.role == Some(MailboxRole::Inbox)).map(|m| m.unread_emails).sum()
}

fn tooltip(unread: u64, cx: &App) -> String {
    if unread == 0 {
        t(cx, "app-title").into()
    } else {
        t_args(cx, "tray-unread", &[("count", &unread.to_string())]).into()
    }
}

/// The Kastell mark as RGBA pixels, with a gold dot at the top right while
/// there is unread mail.
pub fn pixels(unread: bool) -> (Vec<u8>, u32, u32) {
    let decoder = png::Decoder::new(std::io::Cursor::new(&include_bytes!("../icons/32x32.png")[..]));
    let mut reader = decoder.read_info().expect("valid built-in icon");
    let mut buffer = vec![0; reader.output_buffer_size().expect("small icon")];
    let info = reader.next_frame(&mut buffer).expect("valid built-in icon");
    buffer.truncate(info.buffer_size());
    let (width, height) = (info.width, info.height);
    let mut rgba = match info.color_type {
        png::ColorType::Rgba => buffer,
        png::ColorType::Rgb => buffer.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        other => panic!("built-in icon has color type {other:?}"),
    };
    if unread {
        // Gold of the theme (#D4A537), with a dark rim so it shows on light and dark bars.
        let (cx, cy, r) = (width as f32 - 7.5, 7.5, 7.0_f32);
        for y in 0..height {
            for x in 0..width {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let color = if d <= r - 1.5 {
                    [0xD4, 0xA5, 0x37, 0xFF]
                } else if d <= r {
                    [0x14, 0x1E, 0x33, 0xFF]
                } else {
                    continue;
                };
                let i = ((y * width + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&color);
            }
        }
    }
    (rgba, width, height)
}

#[cfg(target_os = "linux")]
mod platform {
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::{MenuItem, StandardItem};
    use tokio::sync::mpsc::UnboundedSender;

    use super::{Labels, TrayEvent, pixels};

    struct Item {
        labels: Labels,
        tooltip: String,
        unread: bool,
        events: UnboundedSender<TrayEvent>,
    }

    impl ksni::Tray for Item {
        // A click opens Kastell; the menu sits on the right button.
        const MENU_ON_ACTIVATE: bool = false;

        fn id(&self) -> String {
            crate::APP_ID.into()
        }

        fn title(&self) -> String {
            self.tooltip.clone()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let (rgba, width, height) = pixels(self.unread);
            // StatusNotifierItem wants ARGB in network byte order.
            let data = rgba.chunks(4).flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
            vec![ksni::Icon { width: width as i32, height: height as i32, data }]
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip { title: self.tooltip.clone(), ..Default::default() }
        }

        fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
            let _ = self.events.send(TrayEvent::Open);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let item = |label: &str, event: TrayEvent| -> MenuItem<Self> {
                StandardItem {
                    label: label.to_owned(),
                    activate: Box::new(move |this: &mut Self, _xdg_token| {
                        let _ = this.events.send(event);
                    }),
                    ..Default::default()
                }
                .into()
            };
            vec![
                item(&self.labels.open, TrayEvent::Open),
                item(&self.labels.compose, TrayEvent::Compose),
                MenuItem::Separator,
                item(&self.labels.quit, TrayEvent::Quit),
            ]
        }
    }

    pub struct Icon(Handle<Item>);

    impl Icon {
        pub fn new(labels: Labels, tooltip: String, events: UnboundedSender<TrayEvent>) -> Result<Self, String> {
            let item = Item { labels, tooltip, unread: false, events };
            item.spawn().map(Icon).map_err(|e| e.to_string())
        }

        pub fn show(&mut self, unread: u64, tooltip: String) {
            self.0.update(|item| {
                item.unread = unread > 0;
                item.tooltip = tooltip;
            });
        }

        pub fn relabel(&mut self, labels: Labels) {
            self.0.update(|item| item.labels = labels);
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod platform {
    use tokio::sync::mpsc::UnboundedSender;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{Labels, TrayEvent, pixels};

    pub struct Icon {
        tray: TrayIcon,
        open: MenuItem,
        compose: MenuItem,
        quit: MenuItem,
    }

    fn image(unread: bool) -> Result<tray_icon::Icon, String> {
        let (rgba, width, height) = pixels(unread);
        tray_icon::Icon::from_rgba(rgba, width, height).map_err(|e| e.to_string())
    }

    impl Icon {
        pub fn new(labels: Labels, tooltip: String, events: UnboundedSender<TrayEvent>) -> Result<Self, String> {
            let menu = Menu::new();
            let open = MenuItem::with_id("open", &labels.open, true, None);
            let compose = MenuItem::with_id("compose", &labels.compose, true, None);
            let quit = MenuItem::with_id("quit", &labels.quit, true, None);
            menu.append_items(&[&open, &compose, &PredefinedMenuItem::separator(), &quit])
                .map_err(|e| e.to_string())?;
            let menu_events = events.clone();
            MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
                let event = match event.id.0.as_str() {
                    "open" => TrayEvent::Open,
                    "compose" => TrayEvent::Compose,
                    "quit" => TrayEvent::Quit,
                    _ => return,
                };
                let _ = menu_events.send(event);
            })));
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } =
                    event
                {
                    let _ = events.send(TrayEvent::Open);
                }
            }));
            let tray = TrayIconBuilder::new()
                .with_id("kastell")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip(tooltip)
                .with_icon(image(false)?)
                .build()
                .map_err(|e| e.to_string())?;
            Ok(Self { tray, open, compose, quit })
        }

        pub fn show(&mut self, unread: u64, tooltip: String) {
            if let Ok(icon) = image(unread > 0) {
                let _ = self.tray.set_icon(Some(icon));
            }
            let _ = self.tray.set_tooltip(Some(tooltip));
        }

        pub fn relabel(&mut self, labels: Labels) {
            self.open.set_text(labels.open);
            self.compose.set_text(labels.compose);
            self.quit.set_text(labels.quit);
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod platform {
    use tokio::sync::mpsc::UnboundedSender;

    use super::{Labels, TrayEvent};

    pub struct Icon;

    impl Icon {
        pub fn new(_: Labels, _: String, _: UnboundedSender<TrayEvent>) -> Result<Self, String> {
            Err("no tray on this system".into())
        }

        pub fn show(&mut self, _: u64, _: String) {}

        pub fn relabel(&mut self, _: Labels) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mailbox(role: Option<MailboxRole>, unread: u64) -> Mailbox {
        serde_json::from_value(serde_json::json!({
            "id": "m", "name": "m", "role": role, "unreadEmails": unread, "totalEmails": unread,
        }))
        .unwrap()
    }

    #[test]
    fn counts_unread_mail_in_inboxes_only() {
        let boxes = [mailbox(Some(MailboxRole::Inbox), 3), mailbox(Some(MailboxRole::Trash), 5), mailbox(None, 2)];
        assert_eq!(inbox_unread(&boxes), 3);
    }

    #[test]
    fn the_icon_gets_a_dot_for_unread_mail() {
        let (plain, width, height) = pixels(false);
        let (dotted, ..) = pixels(true);
        assert_eq!(plain.len(), (width * height * 4) as usize);
        let at = |rgba: &[u8], x: u32, y: u32| rgba[((y * width + x) * 4) as usize..][..4].to_vec();
        assert_eq!(at(&dotted, width - 8, 7), vec![0xD4, 0xA5, 0x37, 0xFF]);
        assert_eq!(at(&plain, 2, height - 3), at(&dotted, 2, height - 3), "the rest stays as it is");
    }
}
