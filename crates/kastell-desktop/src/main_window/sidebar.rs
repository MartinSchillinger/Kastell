//! The left side of the window: the rail, accounts, folders and
//! favorites, and the folder dialogs.

use super::account_moves::DraggedAccount;
use super::current_place::{CurrentPlace, current_place};
use super::folder_moves::{DraggedFolder, RowPart, SidebarCard, WorkingGuard};
use super::move_dialog::full_name;
use super::*;
use crate::commands::NewMessage;
use crate::layout::{navigation_bar, toggle_navigation_bar};
use crate::sidebar_settings::{SidebarSettings, can_hide};
use crate::state::CoreTask;
use crate::text_size::sized;
use gpui_kit::component::button::DropdownButton;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{DragMoveEvent, px};
use kastell_core::service::ChangedMailboxes;

/// The height of an account's own row.
const ACCOUNT_ROW: f32 = 30.;

impl MainWindow {
    /// The narrow bar on the far left: the app's sections and the settings.
    /// Open, it shows their names next to the icons.
    pub(super) fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let bar = navigation_bar(cx);
        let in_settings = self.settings_page.is_some();
        let active = |section| !in_settings && self.section == section;
        let entry = |id, icon, label| RailItem { id, icon, label: t(cx, label), text: None, active: false };
        let search = entry("nav-search", IconName::Search, "nav-search");
        let mail = RailItem { active: active(Section::Mail), ..entry("nav-mail", IconName::Mail, "nav-mail") };
        let contacts =
            RailItem { active: active(Section::Contacts), ..entry("nav-contacts", IconName::Users, "nav-contacts") };
        let calendar =
            RailItem { active: active(Section::Calendar), ..entry("nav-calendar", IconName::Calendar, "nav-calendar") };
        let files =
            RailItem { active: active(Section::Files), ..entry("nav-files", IconName::FolderOpen, "nav-files") };
        let settings =
            RailItem { active: in_settings, ..entry("nav-settings", IconName::Settings, "settings-heading") };
        let toggle = if bar.open {
            let text = Some(t(cx, "nav-close-short"));
            RailItem { text, ..entry("nav-toggle", IconName::PanelLeftClose, "nav-close") }
        } else {
            entry("nav-toggle", IconName::PanelLeftOpen, "nav-open")
        };
        let (toggle_name, toggle_key) = (toggle.label.clone(), toggle.label.clone());
        let [search_name, mail_name, contacts_name, calendar_name, files_name, settings_name] =
            [&search, &mail, &contacts, &calendar, &files, &settings].map(|item| item.label.clone());
        let has_files = self.current_account().is_some_and(|a| self.has_files(a.id));
        div()
            .id("navigation")
            .role(Role::Navigation)
            .test_support()
            .aria_label(t(cx, "nav-label"))
            .w(bar.width())
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .when(bar.open, |el| el.items_stretch().px(sized(8.)))
            .gap_2()
            .py_3()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                div()
                    .pb_2()
                    .flex()
                    .items_center()
                    .gap(sized(10.))
                    .when(bar.open, |el| el.pl(sized(4.)))
                    .child(img(theme::logo_mark(theme.mode)).flex_none().size(sized(32.)))
                    .when(bar.open, |el| el.child(div().font_weight(FontWeight::SEMIBOLD).child("Kastell"))),
            )
            .child(
                search
                    .render(bar.open, cx)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_global_search(window, cx);
                    }))
                    .access_letter(search_name, &t(cx, "nav-search-key")),
            )
            .child(
                mail.render(bar.open, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.show_mail(cx)))
                    .access_letter(mail_name, &t(cx, "nav-mail-key")),
            )
            .child(
                contacts
                    .render(bar.open, cx)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.show_contacts(window, cx);
                    }))
                    .access_letter(contacts_name, &t(cx, "nav-contacts-key")),
            )
            .child(
                calendar
                    .render(bar.open, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.show_calendar(cx)))
                    .access_letter(calendar_name, &t(cx, "nav-calendar-key")),
            )
            .when(has_files, |el| {
                el.child(
                    files
                        .render(bar.open, cx)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_files(window, cx);
                        }))
                        .access_letter(files_name, &t(cx, "nav-files-key")),
                )
            })
            .child(div().flex_1())
            .child(
                toggle
                    .render(bar.open, cx)
                    .aria_expanded(bar.open)
                    .when(!bar.open, |el| {
                        el.tooltip(move |window, cx| Tooltip::new(toggle_name.clone()).build(window, cx))
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_navigation(cx)))
                    .access_key(toggle_key)
                    .minor(),
            )
            .child(
                settings
                    .render(bar.open, cx)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings(window, cx);
                    }))
                    .access_letter(settings_name, &t(cx, "nav-settings-key")),
            )
    }

    /// Shows the names in the navigation bar, or only the icons again.
    pub(super) fn toggle_navigation(&mut self, cx: &mut Context<Self>) {
        toggle_navigation_bar(cx);
        cx.notify();
    }

    /// The folders of one account as a tree, under the account's heading,
    /// and the line for those the user hid.
    pub(super) fn render_folders(
        &self,
        entry: &AccountEntry,
        current: Option<&CurrentPlace>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let account_id = entry.account.id;
        let entry = &AccountEntry { account: entry.account.clone(), mailboxes: self.shown_mailboxes(entry) };
        let mut list = div()
            .id(SharedString::from(format!("folders-{account_id}")))
            .role(Role::Tree)
            .test_support()
            .aria_label(t_args(cx, "sidebar-folders-of", &[("account", &entry.account.display_name)]))
            .flex()
            .flex_col()
            .gap_0p5()
            .on_drop(cx.listener(|this, dragged: &DraggedFolder, _, cx| this.drop_folder(dragged, cx)));
        let hidden = sidebar_settings(cx).hidden_among(account_id, &entry.mailboxes);
        let (hidden, shown): (Vec<Mailbox>, Vec<Mailbox>) =
            entry.mailboxes.iter().cloned().partition(|m| hidden.contains(&m.id));
        let mut last_depth = 0;
        for (mailbox, spot) in folder_rows(account_id, &shown, false, &sidebar_settings(cx)) {
            last_depth = spot.depth;
            list = list.child(self.render_folder_row(entry, mailbox, Some(spot), current, cx));
        }
        // Below a subfolder at the end there is no row to drop a folder at
        // the top level next to.
        let end = (last_depth > 0 && self.is_folder_over(account_id, cx)).then(|| {
            div()
                .id(SharedString::from(format!("folders-end-{account_id}")))
                .test_support()
                .relative()
                .h(sized(14.))
                .children(self.drop_part(account_id, None, cx).map(|_| drop_line(RowPart::Above, 28., cx)))
                .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<DraggedFolder>, _, cx| {
                    this.drag_folder_over_end(event, account_id, cx)
                }))
        });
        let hidden = self.render_hidden_folders(entry, &hidden, current, cx);
        div().flex().flex_col().gap_0p5().child(list.children(end)).children(hidden)
    }

    /// The starred folders of all accounts, in the order they were starred.
    /// Folders that are gone (or whose account is) are left out.
    pub(super) fn render_favorites(
        &self,
        current: Option<&CurrentPlace>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let favorites = sidebar_settings(cx).favorites;
        let rows: Vec<AnyElement> = favorites
            .iter()
            .filter_map(|favorite| {
                let entry = self.accounts.iter().find(|e| e.account.id == favorite.account)?;
                let mailbox = entry.mailboxes.iter().find(|m| m.id == favorite.mailbox)?;
                Some(self.render_folder_row(entry, mailbox, None, current, cx))
            })
            .collect();
        let content = if rows.is_empty() {
            div()
                .id("favorites-empty")
                .test_support()
                .role(Role::Paragraph)
                .aria_label(t(cx, "sidebar-favorites-empty"))
                .px_3()
                .py_1()
                .text_smallest(cx)
                .text_color(theme.muted_foreground)
                .child(t(cx, "sidebar-favorites-empty"))
                .into_any_element()
        } else {
            div()
                .id("favorites")
                .role(Role::List)
                .test_support()
                .aria_label(t(cx, "sidebar-favorites"))
                .flex()
                .flex_col()
                .gap_0p5()
                .children(rows)
                .into_any_element()
        };
        div().flex().flex_col().gap_1().child(section_label(t(cx, "sidebar-favorites"), cx)).child(content)
    }

    /// One folder in the sidebar: in the account's tree (with its place
    /// there) or among the favorites. Hovering shows the star that adds the
    /// folder to the favorites or takes it out again; mail can be dropped on
    /// it. In the tree an arrow on the left opens and folds its subfolders.
    pub(super) fn render_folder_row(
        &self,
        entry: &AccountEntry,
        mailbox: &Mailbox,
        tree: Option<TreeSpot>,
        current: Option<&CurrentPlace>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let account_id = entry.account.id;
        let in_favorites = tree.is_none();
        let among_hidden = tree.is_some_and(|spot| spot.hidden);
        // Hidden folders are shown without the folders they are in, so
        // their names say where they are.
        let name = if tree.is_some_and(|spot| spot.hidden && spot.depth == 0) {
            full_name(mailbox, &entry.mailboxes, cx)
        } else {
            folder_name(mailbox, &entry.mailboxes, cx)
        };
        let fold = tree.and_then(|spot| spot.fold);
        let prefix = if in_favorites { "favorite" } else { "mailbox" };
        let row_id = SharedString::from(format!("{prefix}-{account_id}-{}", mailbox.id));
        let place = if in_favorites { CurrentPlace::Favorite } else { CurrentPlace::Folder };
        let selected = current == Some(&place(account_id, mailbox.id.clone()));
        // The open folder where it is not highlighted only has a colored icon.
        let open = self.selected.as_ref().is_some_and(|(a, m)| *a == account_id && *m == mailbox.id);
        let hovered = self.hovered_folder.as_ref() == Some(&row_id);
        let menu_mailbox = self.folder_menu_of(entry, mailbox, tree, cx);
        let mailbox_id = mailbox.id.clone();
        // Folders that only hold others, such as IMAP's "Shared Folders",
        // cannot be opened.
        let readable = mailbox.may_read();
        // A folded folder also counts the unread mail of its subfolders, so
        // new mail there is not missed.
        let unread_count = mailbox.unread_emails + tree.map_or(0, |spot| spot.folded_unread);
        let unread_id = SharedString::from(format!("{prefix}-unread-{account_id}-{}", mailbox.id));
        let unread = unread_badge(unread_id, unread_count, selected, cx);
        let button = self.render_folder_button(account_id, &menu_mailbox, &name, tree, hovered, cx);
        let side_color = if selected { theme::current_place_text(&theme) } else { theme.muted_foreground };
        // Among the favorites the account is named when there are several.
        let account_name = (in_favorites && self.accounts.len() > 1).then(|| {
            div()
                .flex_none()
                .max_w(sized(80.))
                .truncate()
                .text_smallest(cx)
                .text_color(side_color)
                .child(entry.account.display_name.clone())
        });
        let label = if in_favorites {
            t_args(cx, "sidebar-favorite-label", &[("folder", &name), ("account", &entry.account.display_name)])
        } else {
            name.clone()
        };
        let icon_color = if open && !selected { theme.primary } else { side_color };
        let arrow = tree.filter(|spot| spot.nested);
        let arrow = arrow.map(|_| self.render_fold_arrow(account_id, &mailbox.id, &name, fold, side_color, cx));
        let indent = match tree {
            None => 12.,
            // The arrow takes the room the icon had before.
            Some(spot) if spot.nested => 10. + 16. * spot.depth as f32,
            Some(spot) => 28. + 16. * spot.depth as f32,
        };
        let drop_bg = theme.list_active;
        let drop_part = tree.and_then(|_| self.drop_part(account_id, Some(&mailbox.id), cx));
        // Below an open folder is the first place in it.
        let line_indent = if fold == Some(true) && drop_part == Some(RowPart::Below) { indent + 16. } else { indent };
        let dragged_folder = DraggedFolder { account: account_id, id: mailbox.id.clone(), name: name.clone() };
        let weak = cx.entity().downgrade();
        let (hover_key, number_id) = (row_id.clone(), row_id.clone());
        div()
            .id(row_id)
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.hover_folder(&hover_key, *hovered, cx)))
            .pressable(cx)
            .role(if in_favorites { Role::ListItem } else { Role::TreeItem })
            .test_support()
            .aria_label(label)
            .aria_selected(selected)
            .when_some(fold, |el, open| el.aria_expanded(open))
            .flex()
            .items_center()
            .gap_2()
            .h(sized(34.))
            // In the tree the folders sit under the account's name.
            .pl(sized(indent))
            .pr_2()
            .rounded(theme.radius)
            .when(readable, |el| el.cursor_pointer())
            .when(!readable, |el| el.text_color(theme.muted_foreground))
            .when(selected, |el| {
                el.bg(theme::current_place(&theme)).text_color(side_color).font_weight(FontWeight::MEDIUM)
            })
            .when(!selected, |el| el.hover(|el| el.bg(theme.secondary)))
            .relative()
            .children(drop_part.map(|part| match part {
                RowPart::Middle => drop_frame(cx).into_any_element(),
                _ => drop_line(part, line_indent, cx).into_any_element(),
            }))
            .children(arrow)
            .child(Icon::new(mailbox_icon(mailbox.role)).small().text_color(icon_color))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .children(account_name)
            .children(button)
            .children(unread)
            .drag_over::<DraggedThreads>(
                move |style, dragged, _, _| {
                    if dragged.account == Some(account_id) { style.bg(drop_bg) } else { style }
                },
            )
            .on_drop(cx.listener({
                let mailbox_id = mailbox.id.clone();
                move |this, dragged: &DraggedThreads, _, cx| {
                    this.drop_threads(dragged, account_id, mailbox_id.clone(), cx)
                }
            }))
            // Among the favorites and the hidden ones the folders have no
            // place in the tree.
            .when(!in_favorites && !among_hidden, |el| {
                let row = mailbox.id.clone();
                el.on_drag(dragged_folder, |dragged, grabbed, _, cx| {
                    let name = dragged.name.clone();
                    cx.new(|_| SidebarCard { icon: IconName::Folder, name, grabbed })
                })
                .on_drag_move(cx.listener(
                    move |this, event: &DragMoveEvent<DraggedFolder>, _, cx| {
                        this.drag_folder_over_row(event, account_id, &row, cx)
                    },
                ))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if readable {
                    this.select_mailbox(account_id, mailbox_id.clone(), window, cx);
                    this.opened_by_favorite = in_favorites;
                    this.prefer_all_inboxes(false, cx);
                }
            }))
            .context_menu(move |menu, window, cx| folder_menu(menu, &weak, account_id, &menu_mailbox, window, cx))
            .access_number(number_id)
            .available(readable)
            .into_any_element()
    }

    /// What the menu of a folder needs to know about it.
    fn folder_menu_of(&self, entry: &AccountEntry, mailbox: &Mailbox, tree: Option<TreeSpot>, cx: &App) -> FolderMenu {
        let account_id = entry.account.id;
        let settings = sidebar_settings(cx);
        let favorite = settings.is_favorite(account_id, &mailbox.id);
        let has_children = entry.mailboxes.iter().any(|m| m.parent_id.as_deref() == Some(mailbox.id.as_str()));
        let shareable = entry.account.features().folder_sharing && mailbox.may_share();
        // What is in a hidden folder can only come back together with it.
        let marked = settings.is_hidden(account_id, &mailbox.id);
        let hidden = marked && tree.is_none_or(|spot| spot.hidden && spot.depth == 0);
        let can_hide = !hidden
            && can_hide(&entry.mailboxes, &mailbox.id)
            && match tree {
                Some(spot) => !spot.hidden,
                None => !settings.hidden_among(account_id, &entry.mailboxes).contains(&mailbox.id),
            };
        FolderMenu {
            id: mailbox.id.clone(),
            name: mailbox.name.clone(),
            role: mailbox.role,
            has_children,
            shareable,
            favorite,
            hidden,
            can_hide,
        }
    }

    /// The button at the end of a folder's row. The star shows while the
    /// pointer is on the folder; in the tree a favorite keeps its filled star,
    /// so it can be told apart. A hidden folder has the button that brings it
    /// back there.
    fn render_folder_button(
        &self,
        account_id: AccountId,
        folder: &FolderMenu,
        name: &str,
        tree: Option<TreeSpot>,
        hovered: bool,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let theme = cx.theme().clone();
        let in_favorites = tree.is_none();
        let among_hidden = tree.is_some_and(|spot| spot.hidden);
        let prefix = if in_favorites { "favorite" } else { "mailbox" };
        let side_button = |name: &str, icon: IconName, color, label: SharedString| {
            div()
                .id(SharedString::from(format!("{prefix}-{name}-{account_id}-{}", folder.id)))
                .pressable(cx)
                .role(Role::Button)
                .test_support()
                .aria_label(label.clone())
                .flex_none()
                .size(sized(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.radius)
                .cursor_pointer()
                .hover(|el| el.bg(theme.background))
                .child(Icon::new(icon).small().text_color(color))
                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        };
        if folder.hidden && among_hidden {
            hovered.then(|| {
                let label = t_args(cx, "sidebar-folder-unhide", &[("folder", name)]);
                let id = folder.id.clone();
                side_button("unhide", IconName::Eye, theme.muted_foreground, label).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.set_folder_hidden(account_id, &id, false, cx);
                    },
                ))
            })
        } else {
            (hovered || (folder.favorite && !in_favorites)).then(|| {
                let key = if folder.favorite { "sidebar-favorite-remove" } else { "sidebar-favorite-add" };
                let label = t_args(cx, key, &[("folder", name)]);
                let (icon, color) = if folder.favorite {
                    (IconName::StarFill, theme.warning)
                } else {
                    (IconName::Star, theme.muted_foreground)
                };
                let toggle_id = folder.id.clone();
                side_button("star", icon, color, label).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_favorite(account_id, &toggle_id, cx);
                }))
            })
        }
    }

    /// The arrow that opens or folds the subfolders; other folders of a
    /// nested tree keep its room free.
    fn render_fold_arrow(
        &self,
        account_id: AccountId,
        mailbox: &str,
        name: &str,
        fold: Option<bool>,
        color: gpui_kit::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let slot = div().flex_none().size(sized(16.)).flex().items_center().justify_center();
        let Some(open) = fold else { return slot.into_any_element() };
        let key = if open { "sidebar-subfolders-hide" } else { "sidebar-subfolders-show" };
        let label = t_args(cx, key, &[("folder", name)]);
        let toggle_id = mailbox.to_owned();
        slot.id(SharedString::from(format!("mailbox-fold-{account_id}-{mailbox}")))
            .pressable(cx)
            .role(Role::Button)
            .test_support()
            .aria_label(label)
            .aria_expanded(open)
            .rounded(theme.radius)
            .cursor_pointer()
            .hover(|el| el.bg(theme.background))
            .child(
                Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(color),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_folder_expanded(account_id, &toggle_id, cx);
            }))
            .into_any_element()
    }

    /// Remembers which sidebar folder the pointer is on, for its star.
    pub fn hover_folder(&mut self, row: &SharedString, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.hovered_folder = Some(row.clone());
        } else if self.hovered_folder.as_ref() == Some(row) {
            self.hovered_folder = None;
        }
        cx.notify();
    }

    /// Adds a folder to the favorites at the top of the sidebar, or takes it out.
    pub fn toggle_favorite(&mut self, account: AccountId, mailbox: &str, cx: &mut Context<Self>) {
        update_sidebar_settings(cx, |settings| settings.toggle_favorite(account, mailbox));
        // Without its star the open folder is highlighted in the tree, and
        // starring it again does not move the highlight.
        if self.selected.as_ref().is_some_and(|(a, m)| *a == account && m == mailbox) {
            self.opened_by_favorite = false;
        }
        cx.notify();
    }

    /// Shows or folds away the subfolders of a folder in the sidebar.
    pub fn toggle_folder_expanded(&mut self, account: AccountId, mailbox: &str, cx: &mut Context<Self>) {
        update_sidebar_settings(cx, |settings| settings.toggle_expanded(account, mailbox));
        cx.notify();
    }

    /// Shows or hides the folders of an account in the sidebar.
    pub fn toggle_account_folders(&mut self, account: AccountId, cx: &mut Context<Self>) {
        update_sidebar_settings(cx, |settings| settings.toggle_collapsed(account));
        cx.notify();
    }

    pub fn folder_dialog(&self) -> Option<&FolderDialog> {
        self.folder_dialog.as_ref()
    }

    /// Opens the dialog to create, rename or delete a folder.
    pub fn open_folder_dialog(
        &mut self,
        account: AccountId,
        action: FolderAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = match &action {
            FolderAction::Rename { name, .. } => Some(name.clone()),
            FolderAction::Create { .. } => Some(String::new()),
            FolderAction::Delete { .. } => None,
        };
        let name = current.map(|value| {
            let placeholder = t(cx, "folder-name");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value));
            window.focus(&input.focus_handle(cx), cx);
            input
        });
        let subscription = name.as_ref().map(|input| {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.confirm_folder_dialog(cx);
                }
            })
        });
        self.folder_dialog =
            Some(FolderDialog { account, action, name, error: None, busy: false, _subscription: subscription });
        cx.notify();
    }

    pub fn file_picker(&self) -> Option<&Entity<FilePickerView>> {
        self.file_picker.as_ref().map(|(view, _)| view)
    }

    /// Opens the dialog that picks from the account's file storage; `done`
    /// gets what was picked, then the dialog closes.
    pub fn open_file_picker(
        &mut self,
        account: Account,
        purpose: PickFor,
        cx: &mut Context<Self>,
        done: impl Fn(&mut Self, &FilePickerEvent, &mut Context<Self>) + 'static,
    ) {
        let view = cx.new(|cx| FilePickerView::new(account, purpose, cx));
        let subscription = cx.subscribe(&view, move |this, _, event: &FilePickerEvent, cx| {
            done(this, event, cx);
            this.file_picker = None;
            cx.notify();
        });
        self.file_picker = Some((view, subscription));
        cx.notify();
    }

    pub fn share_folder(&self) -> Option<&Entity<ShareFolderView>> {
        self.share_folder.as_ref().map(|(view, _)| view)
    }

    /// Opens the dialog that shares a folder with other users.
    pub fn open_share_folder(
        &mut self,
        account: AccountId,
        mailbox: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account) else { return };
        let Some(mailbox) = entry.mailboxes.iter().find(|m| m.id == mailbox).cloned() else { return };
        let name = folder_name(&mailbox, &entry.mailboxes, cx);
        let account = entry.account.clone();
        let view = cx.new(|cx| ShareFolderView::new(account.clone(), mailbox, name, window, cx));
        let subscription = cx.subscribe(&view, move |this, _, event: &ShareFolderEvent, cx| match event {
            ShareFolderEvent::Changed(mailboxes) => this.mailboxes_changed(account.id, mailboxes.clone(), cx),
            ShareFolderEvent::Closed => {
                this.share_folder = None;
                cx.notify();
            }
        });
        self.share_folder = Some((view, subscription));
        cx.notify();
    }

    pub fn close_folder_dialog(&mut self, cx: &mut Context<Self>) {
        self.folder_dialog = None;
        cx.notify();
    }

    /// Runs what the folder dialog asks for on the server.
    pub fn confirm_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.folder_dialog else { return };
        if dialog.busy {
            return;
        }
        let name = dialog.name.as_ref().map(|input| input.read(cx).value().trim().to_owned()).unwrap_or_default();
        if dialog.name.is_some() && name.is_empty() {
            dialog.error = Some(t(cx, "folder-name-missing"));
            cx.notify();
            return;
        }
        let Some(account) = self.accounts.iter().find(|e| e.account.id == dialog.account).map(|e| e.account.clone())
        else {
            return;
        };
        dialog.busy = true;
        dialog.error = None;
        let action = dialog.action.clone();
        let unchanged = |mailboxes| ChangedMailboxes { mailboxes, ids: Default::default() };
        let work = {
            let (account, action) = (account.clone(), action.clone());
            move |core: std::sync::Arc<kastell_core::service::Kastell>| async move {
                match &action {
                    FolderAction::Create { parent } => {
                        core.create_mailbox(&account, &name, parent.as_deref()).await.map(|(_, list)| unchanged(list))
                    }
                    FolderAction::Rename { id, .. } => core.rename_mailbox(&account, id, &name).await,
                    FolderAction::Delete { id, .. } => core.delete_mailbox(&account, id).await.map(unchanged),
                }
            }
        };
        let working = WorkingGuard::new(cx);
        cx.core_task(work, move |this, result, cx| {
            let _working = working;
            match result {
                Ok(changed) => {
                    this.folder_dialog = None;
                    this.folders_changed(account.id, changed, cx);
                    // A new folder may get the same id, and must show.
                    if let FolderAction::Delete { id, .. } = &action {
                        this.set_folder_hidden(account.id, id, false, cx);
                    }
                    if let FolderAction::Delete { id, .. } = &action
                        && this.selected.as_ref().is_some_and(|(a, m)| *a == account.id && m == id)
                    {
                        // The open folder is gone: the mail view opens the inbox.
                        this.mail_view = None;
                        this.selected = Some((account.id, String::new()));
                    }
                }
                Err(error) => {
                    if let Some(dialog) = &mut this.folder_dialog {
                        dialog.busy = false;
                        dialog.error = Some(toast::load_failed(&error, cx));
                    }
                }
            }
            cx.notify();
        });
        cx.notify();
    }

    /// New folder data for an account, from a folder change.
    pub(super) fn mailboxes_changed(&mut self, account: AccountId, mailboxes: Vec<Mailbox>, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.mail_view {
            let mailboxes = mailboxes.clone();
            view.update(cx, |view, cx| view.set_mailboxes(account, mailboxes, cx));
        }
        if let Some(entry) = self.accounts.iter_mut().find(|e| e.account.id == account) {
            entry.mailboxes = mailboxes;
        }
        cx.notify();
    }

    /// Marks every message of a folder as read.
    pub fn mark_folder_read(&mut self, account: AccountId, mailbox: String, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.iter().find(|e| e.account.id == account).map(|e| e.account.clone()) else {
            return;
        };
        let work = {
            let account = account.clone();
            move |core: std::sync::Arc<kastell_core::service::Kastell>| async move {
                core.mark_mailbox_read(&account, &mailbox).await
            }
        };
        cx.core_task(work, move |this, result, cx| {
            if let Err(error) = result {
                toast::core_error("mark folder as read", &error, cx);
            }
            this.request_sync(account.id, SyncPart::Mail, cx);
            if let Some((view, _)) = &this.mail_view {
                view.update(cx, |view, cx| view.refresh_account(account.id, cx));
            }
        });
    }

    pub(super) fn render_folder_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.folder_dialog.as_ref()?;
        let theme = cx.theme().clone();
        let (title, confirm, text) = match &dialog.action {
            FolderAction::Create { parent: None } => (t(cx, "folder-new"), t(cx, "folder-create"), None),
            FolderAction::Create { parent: Some(_) } => (t(cx, "folder-new-sub"), t(cx, "folder-create"), None),
            FolderAction::Rename { .. } => (t(cx, "folder-rename"), t(cx, "folder-rename-confirm"), None),
            FolderAction::Delete { name, .. } => (
                t(cx, "folder-delete"),
                t(cx, "action-delete"),
                Some(t_args(cx, "folder-delete-hint", &[("name", name)])),
            ),
        };
        let danger = matches!(dialog.action, FolderAction::Delete { .. });
        let error = dialog.error.clone().map(|error| {
            div()
                .id("folder-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(error.clone())
                .text_sm()
                .text_color(theme.danger)
                .child(error)
        });
        Some(
            crate::modal::backdrop(cx)
                .child(
                    div()
                        .id("folder-dialog")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(title.clone())
                        .w(sized(400.))
                        .flex()
                        .flex_col()
                        .gap_4()
                        .p_6()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .shadow_lg()
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                        .children(text.map(|text| div().text_sm().text_color(theme.muted_foreground).child(text)))
                        .children(dialog.name.as_ref().map(|input| {
                            Input::new(input)
                                .id("folder-name")
                                .aria_label(t(cx, "folder-name"))
                                .access_field(t(cx, "folder-name"))
                        }))
                        .children(error)
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("folder-cancel")
                                        .ghost()
                                        .label(t(cx, "dialog-cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| this.close_folder_dialog(cx)))
                                        .access_key(t(cx, "dialog-cancel")),
                                )
                                .child(
                                    Button::new("folder-confirm")
                                        .when(danger, |b| b.danger())
                                        .when(!danger, |b| b.primary())
                                        .label(confirm.clone())
                                        .loading(dialog.busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.confirm_folder_dialog(cx)))
                                        .access_key(confirm),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Conversations dropped on a folder of their account move there.
    pub fn drop_threads(&mut self, dragged: &DraggedThreads, account: AccountId, to: String, cx: &mut Context<Self>) {
        if dragged.account != Some(account) {
            return;
        }
        let Some((view, _)) = &self.mail_view else { return };
        let threads = dragged.threads.clone();
        view.update(cx, |view, cx| view.move_threads(threads, to, cx));
    }

    pub(super) fn render_appearance(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = theme::appearance(cx);
        let theme = cx.theme();
        let mut switcher = div()
            .id("appearance")
            .role(Role::RadioGroup)
            .test_support()
            .aria_label(t(cx, "appearance-label"))
            .flex()
            .gap_0p5()
            .p_0p5()
            .rounded(theme.radius)
            .bg(theme.secondary);
        for appearance in theme::Appearance::ALL {
            let (icon, key) = match appearance {
                theme::Appearance::System => (IconName::Monitor, "appearance-system"),
                theme::Appearance::Light => (IconName::Sun, "appearance-light"),
                theme::Appearance::Dark => (IconName::Moon, "appearance-dark"),
            };
            let label = t(cx, key);
            switcher = switcher.child(
                Button::new(SharedString::from(format!("appearance-{}", appearance.as_str())))
                    .ghost()
                    .small()
                    .icon(Icon::new(icon))
                    .accessibility_label(label.clone())
                    .tooltip(label.clone())
                    .toggled(current == appearance)
                    .aria_selected(current == appearance)
                    .on_click(move |_, window, cx| {
                        theme::set_appearance(appearance, window, cx);
                    })
                    .access_key(label)
                    .minor(),
            );
        }
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_2()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(t(cx, "appearance-label"))
            .child(switcher)
    }

    /// Every account with its folders below it. A click on the account folds
    /// its folders away or shows them again, and dragging it changes the order.
    pub(super) fn render_accounts(
        &self,
        current: Option<&CurrentPlace>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let settings = sidebar_settings(cx);
        // Accounts with only calendars and contacts have no folders.
        let entries: Vec<&AccountEntry> = self.accounts.iter().filter(|e| e.account.has_mail()).collect();
        let dragging = self.is_dragging_account(cx);
        let mut list = self
            .account_list(ACCOUNT_ROW, cx)
            .id("accounts")
            .role(Role::List)
            .test_support()
            .aria_label(t(cx, "sidebar-accounts"));
        for entry in entries {
            let id = entry.account.id;
            let email = account_label(&entry.account, cx).to_string();
            // Screen readers hear the address too when the user gave the
            // account a name; others see it when pointing at the account.
            let label = if entry.account.display_name == entry.account.default_name() {
                email.clone()
            } else {
                format!("{}, {email}", entry.account.display_name)
            };
            // While one is dragged, the names alone keep the list short.
            let expanded = !dragging && !settings.is_collapsed(id);
            // Folded away, the account shows the unread mail of its inbox.
            let unread = (!expanded)
                .then(|| entry.mailboxes.iter().find(|m| m.role == Some(MailboxRole::Inbox)))
                .flatten()
                .map(|m| m.unread_emails)
                .filter(|n| *n > 0)
                .map(|n| div().text_smallest(cx).child(n.to_string()));
            let selected = current == Some(&CurrentPlace::Account(id));
            let muted = if selected { theme::current_place_text(&theme) } else { theme.muted_foreground };
            let chevron = if expanded { IconName::ChevronDown } else { IconName::ChevronRight };
            let header = div()
                .id(SharedString::from(format!("account-{id}")))
                .pressable(cx)
                .role(Role::Button)
                .test_support()
                .aria_label(SharedString::from(label))
                .aria_expanded(expanded)
                .flex()
                .items_center()
                .gap_2()
                .h(sized(ACCOUNT_ROW))
                .px_2()
                .rounded(theme.radius)
                .cursor_pointer()
                .font_weight(FontWeight::SEMIBOLD)
                // Only while the open folder is hidden in the account.
                .when(selected, |el| el.aria_selected(true).bg(theme::current_place(&theme)).text_color(muted))
                .when(!selected, |el| el.hover(|el| el.bg(theme.secondary)))
                .child(Icon::new(chevron).small().text_color(muted))
                .child(div().size(sized(8.)).flex_none().rounded_full().bg(theme::avatar_color(&theme, &email)))
                .child(div().flex_1().min_w_0().truncate().child(entry.account.display_name.clone()))
                .children(unread.map(|unread| unread.text_color(muted)))
                .tooltip({
                    let email = SharedString::from(email.clone());
                    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(email.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_account_folders(id, cx)));
            let header = self.movable_account(header, &entry.account, cx).access_number(format!("account-{id}"));
            let storage = (!dragging).then(|| self.render_storage_meter(id, cx)).flatten();
            let folders = expanded.then(|| self.render_folders(entry, current, cx));
            list = list.child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(self.account_drop_part(id, cx).map(|part| drop_line(part, 8., cx)))
                    .child(header)
                    .children(storage)
                    .children(folders),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt(self.room_above_accounts(cx))
            .child(section_label(t(cx, "sidebar-accounts"), cx))
            .child(list)
    }

    /// A thin bar under the account's name once its storage is 80 % full.
    /// A click opens the account details with the storage card.
    pub(super) fn render_storage_meter(&self, id: AccountId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let quota = self.storage_quota(id)?;
        let share = quota.share();
        if share < STORAGE_SIDEBAR_FROM {
            return None;
        }
        let theme = cx.theme().clone();
        let percent = format!("{:.0}", (share * 100.).floor());
        let text = t_args(cx, "storage-sidebar", &[("percent", &percent)]);
        let key_name = text.clone();
        let color = if quota.is_nearly_full() { theme.danger } else { theme.warning };
        #[allow(clippy::cast_possible_truncation)]
        let fill = share.clamp(0., 1.) as f32;
        Some(
            div()
                .id(SharedString::from(format!("storage-meter-{id}")))
                .pressable(cx)
                .role(Role::ProgressIndicator)
                .test_support()
                .aria_label(text.clone())
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .pl(sized(30.))
                .pb_1()
                .cursor_pointer()
                .child(div().text_smallest(cx).text_color(color).child(text))
                .child(
                    div()
                        .h(sized(4.))
                        .w_full()
                        .rounded_full()
                        .bg(theme.muted)
                        .child(div().h_full().w(gpui_kit::relative(fill)).rounded_full().bg(color)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_settings(SettingsPage::Account(id, AccountPage::Account), window, cx);
                }))
                .access_key(key_name)
                .minor()
                .into_any_element(),
        )
    }

    /// "New": a click writes a message, the arrow next to it offers a
    /// message, a contact or an event. Each choice needs an account that
    /// can hold it.
    fn render_new_button(&self, has_mail: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let has = |feature: fn(&Account) -> bool| self.accounts.iter().any(|e| feature(&e.account));
        let has_contacts = has(|a| a.features().contacts);
        let has_calendars = has(|a| a.features().calendars);
        let weak = cx.entity().downgrade();
        DropdownButton::new("new-button")
            .w_full()
            .primary()
            .large()
            .button(
                Button::new("compose-button")
                    .flex_1()
                    .icon(Icon::new(IconName::Plus))
                    .label(t(cx, "sidebar-new"))
                    .accessibility_label(t(cx, "sidebar-compose"))
                    .tooltip_with_action(t(cx, "sidebar-compose"), &NewMessage, Some(commands::CONTEXT))
                    .disabled(!has_mail)
                    .on_click(cx.listener(|this, _, window, cx| this.compose(ComposeMode::New, window, cx))),
            )
            .menu_accessibility_label(t(cx, "sidebar-new-menu"))
            .disabled(!(has_mail || has_contacts || has_calendars))
            .dropdown_menu(move |menu, _, cx| {
                let run = |action: fn(&mut MainWindow, &mut Window, &mut Context<MainWindow>)| {
                    let weak = weak.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        weak.update(cx, |this, cx| action(this, window, cx)).ok();
                    }
                };
                menu.accessibility_label(t(cx, "sidebar-new-menu"))
                    .item(
                        PopupMenuItem::new(t(cx, "sidebar-compose"))
                            .icon(Icon::new(IconName::SquarePen))
                            .disabled(!has_mail)
                            .on_click(run(|this, window, cx| this.compose(ComposeMode::New, window, cx))),
                    )
                    .item(
                        PopupMenuItem::new(t(cx, "contacts-new-title"))
                            .icon(Icon::new(IconName::UserPlus))
                            .disabled(!has_contacts)
                            .on_click(run(MainWindow::new_contact)),
                    )
                    .item(
                        PopupMenuItem::new(t(cx, "calendar-new-title"))
                            .icon(Icon::new(IconName::CalendarPlus))
                            .disabled(!has_calendars)
                            .on_click(run(MainWindow::new_event)),
                    )
            })
            .access_key(t(cx, "sidebar-new"))
            .available(has_mail)
    }

    /// The one entry of the sidebar that is highlighted.
    fn current_place(&self, cx: &App) -> Option<CurrentPlace> {
        if self.shows_all_inboxes(cx) {
            return Some(CurrentPlace::AllInboxes);
        }
        if self.shows_snoozed(cx) {
            return Some(CurrentPlace::Snoozed);
        }
        let (account, mailbox) = self.selected.as_ref()?;
        let entry = self.accounts.iter().find(|e| e.account.id == *account)?;
        let mailboxes = self.shown_mailboxes(entry);
        let revealed = self.revealed_folders.contains(account);
        current_place(*account, mailbox, self.opened_by_favorite, revealed, &mailboxes, &sidebar_settings(cx))
    }

    /// The mail sidebar: "New", the lists across accounts, the favorite folders, and every
    /// account with its folders.
    pub(super) fn render_sidebar(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let has_mail = self.first_mail_account().is_some();
        let current = self.current_place(cx);
        let current = current.as_ref();
        let across = [self.render_all_inboxes(current, cx), self.render_snoozed_entry(current, cx)];
        let across = across
            .iter()
            .any(Option::is_some)
            .then(|| div().flex().flex_col().gap_0p5().children(across.into_iter().flatten()));
        let favorites = has_mail.then(|| self.render_favorites(current, cx));
        let accounts = has_mail.then(|| self.render_accounts(current, cx));
        let appearance = Self::render_appearance(cx);
        let theme = cx.theme().clone();

        let sidebar = div()
            .id("sidebar")
            .w(width)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap_4()
            .p_3()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(self.render_new_button(has_mail, cx))
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.folder_moves.scroll)
                    .on_drag_move(
                        cx.listener(|this, event: &DragMoveEvent<DraggedFolder>, _, cx| this.drag_folder(event, cx)),
                    )
                    .on_drag_move(
                        cx.listener(|this, event: &DragMoveEvent<DraggedAccount>, _, cx| this.drag_account(event, cx)),
                    )
                    .on_drop(cx.listener(|this, dragged: &DraggedAccount, _, cx| this.drop_account(dragged, cx)))
                    .flex()
                    .flex_col()
                    .gap_5()
                    .children(across)
                    .children(favorites)
                    .children(accounts),
            )
            .child(div().pt_3().border_t_1().border_color(theme.sidebar_border).child(appearance));
        layout::resizable(sidebar, Pane::Sidebar, cx)
    }
}

/// The number of unread messages at the end of a row; `None` if there are none.
pub(super) fn unread_badge(id: SharedString, count: u64, selected: bool, cx: &App) -> Option<impl IntoElement + use<>> {
    (count > 0).then(|| {
        let count = count.to_string();
        let label = t_args(cx, "sidebar-unread", &[("count", &count)]);
        count_badge(id, count, label, selected, cx)
    })
}

/// A number at the end of a row, and what it counts.
pub(super) fn count_badge(
    id: SharedString,
    count: String,
    label: SharedString,
    selected: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .id(id)
        .role(Role::Label)
        .test_support()
        .aria_label(label)
        .min_w(sized(22.))
        .px_1p5()
        .rounded_full()
        .text_smallest(cx)
        .font_weight(FontWeight::SEMIBOLD)
        .flex()
        .justify_center()
        .when(selected, |el| el.bg(theme.background).text_color(theme.foreground))
        .when(!selected, |el| el.bg(theme.secondary).text_color(theme.muted_foreground))
        .child(count)
}

/// The rows for a tree of folders: those whose folders above are all open.
/// `hidden` says that these are the hidden folders of the account.
pub(super) fn folder_rows<'a>(
    account: AccountId,
    mailboxes: &'a [Mailbox],
    hidden: bool,
    settings: &SidebarSettings,
) -> Vec<(&'a Mailbox, TreeSpot)> {
    let has_children = |id: &str| mailboxes.iter().any(|m| m.parent_id.as_deref() == Some(id));
    // Leaves keep room for the arrow when any folder of the account has one,
    // so the folder icons line up.
    let nested = mailboxes.iter().any(|m| has_children(&m.id));
    let mut folded_below: Option<usize> = None;
    let mut rows = Vec::new();
    for (mailbox, depth) in kastell_core::model::mailbox_tree(mailboxes) {
        if folded_below.is_some_and(|folded| depth > folded) {
            continue;
        }
        let fold = has_children(&mailbox.id).then(|| settings.is_expanded(account, &mailbox.id));
        folded_below = (fold == Some(false)).then_some(depth);
        let folded_unread = if fold == Some(false) { unread_below(mailboxes, &mailbox.id) } else { 0 };
        rows.push((mailbox, TreeSpot { depth, fold, nested, folded_unread, hidden }));
    }
    rows
}

/// The frame around the folder that the dragged one would go into.
fn drop_frame(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .absolute()
        .inset_0()
        .rounded(theme.radius)
        .border_2()
        .border_color(theme.primary)
        .bg(theme.primary.opacity(0.08))
}

/// The line between two folders or accounts where the dragged one would go.
pub(super) fn drop_line(part: RowPart, indent: f32, cx: &App) -> impl IntoElement + use<> {
    div()
        .absolute()
        .left(sized(indent))
        .right_1()
        .h(px(2.))
        .when(part == RowPart::Above, |el| el.top(px(-2.)))
        .when(part == RowPart::Below, |el| el.bottom(px(-2.)))
        .rounded_full()
        .bg(cx.theme().primary)
}

/// A button of the navigation bar: an icon on a tinted square when active.
struct RailItem {
    id: &'static str,
    icon: IconName,
    /// Its name, which the open bar shows unless there is a shorter `text`.
    label: SharedString,
    text: Option<SharedString>,
    active: bool,
}

impl RailItem {
    fn render(self, open: bool, cx: &App) -> impl StatefulInteractiveElement + IntoElement + use<> {
        let theme = cx.theme();
        let text = self.text.unwrap_or_else(|| self.label.clone());
        div()
            .id(self.id)
            .role(Role::Button)
            .pressable(cx)
            .test_support()
            .aria_label(self.label)
            .aria_selected(self.active)
            .h(sized(40.))
            .flex_none()
            .flex()
            .items_center()
            .rounded(theme.radius_lg)
            .cursor_pointer()
            .when(self.active, |el| el.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground))
            .when(!self.active, |el| el.text_color(theme.muted_foreground).hover(|el| el.bg(theme.secondary)))
            .when(!open, |el| el.w(sized(40.)).justify_center())
            .when(open, |el| el.px(sized(12.)).gap(sized(10.)))
            .child(Icon::new(self.icon).flex_none())
            .when(open, |el| el.child(div().flex_1().min_w_0().truncate().child(text)))
    }
}
