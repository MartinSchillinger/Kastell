//! A small dialog over the window that picks from the account's file
//! storage: files to attach to a message, or the folder to save an
//! attachment in.

use std::collections::BTreeSet;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    AnyElement, Context, EventEmitter, FontWeight, IntoElement, ParentElement, Render, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*,
};
use kastell_core::account::Account;
use kastell_core::model::{FileKind, FileNode, file_path, sort_files};

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys;
use crate::files_view::file_icon;
use crate::i18n::{I18n, t};
use crate::state::{AppState, CoreTask};
use crate::text_size::{SmallestText as _, sized};
use crate::toast;

/// What the picker is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickFor {
    /// Files to attach to a message.
    Attach,
    /// The folder to save something in.
    Save,
}

pub enum FilePickerEvent {
    /// The files chosen to attach.
    Files(Vec<FileNode>),
    /// The folder chosen to save in; `None` for the top.
    Folder(Option<String>),
    Closed,
}

pub struct FilePickerView {
    account: Account,
    purpose: PickFor,
    files: Vec<FileNode>,
    folder: Option<String>,
    chosen: BTreeSet<String>,
    loading: bool,
}

impl EventEmitter<FilePickerEvent> for FilePickerView {}

impl FilePickerView {
    pub fn new(account: Account, purpose: PickFor, cx: &mut Context<Self>) -> Self {
        let files = cx.global::<AppState>().core.cached_files(account.id);
        let files = toast::stored(files, cx).unwrap_or_default();
        let mut this =
            Self { account, purpose, loading: files.is_empty(), files, folder: None, chosen: BTreeSet::new() };
        this.sync(cx);
        this
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn purpose(&self) -> PickFor {
        self.purpose
    }

    pub fn folder(&self) -> Option<&str> {
        self.folder.as_deref()
    }

    pub fn chosen(&self) -> Vec<String> {
        self.chosen.iter().cloned().collect()
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Brings the cached listing up to date.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let account = self.account.clone();
        cx.core_task(
            move |core| async move { core.sync_files(&account).await },
            move |this, result, cx| {
                this.loading = false;
                match result {
                    Ok(_) => {
                        let files = cx.global::<AppState>().core.cached_files(this.account.id);
                        this.files = toast::stored(files, cx).unwrap_or_default();
                        let files = &this.files;
                        this.chosen.retain(|id| files.iter().any(|f| &f.id == id));
                        if this.folder.as_deref().is_some_and(|id| !files.iter().any(|f| f.id == id)) {
                            this.folder = None;
                        }
                    }
                    Err(error) => toast::failed("files-error", &error, cx),
                }
                cx.notify();
            },
        );
    }

    /// What the open folder holds: only folders when saving.
    pub fn listed(&self) -> Vec<FileNode> {
        let mut listed: Vec<FileNode> = self
            .files
            .iter()
            .filter(|f| f.parent_id == self.folder)
            .filter(|f| self.purpose == PickFor::Attach || f.is_folder())
            .filter(|f| f.kind != FileKind::SymLink)
            .cloned()
            .collect();
        sort_files(&mut listed);
        listed
    }

    pub fn open_folder(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.folder = id;
        cx.notify();
    }

    /// Opens a folder, or adds or takes away a file from the chosen ones.
    pub fn click(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(node) = self.files.iter().find(|f| f.id == id) else { return };
        if node.is_folder() {
            self.open_folder(Some(node.id.clone()), cx);
        } else if !self.chosen.remove(id) {
            self.chosen.insert(id.to_owned());
        }
        cx.notify();
    }

    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        match self.purpose {
            PickFor::Attach => {
                let files: Vec<FileNode> = self.files.iter().filter(|f| self.chosen.contains(&f.id)).cloned().collect();
                if !files.is_empty() {
                    cx.emit(FilePickerEvent::Files(files));
                }
            }
            PickFor::Save => cx.emit(FilePickerEvent::Folder(self.folder.clone())),
        }
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(FilePickerEvent::Closed);
    }

    fn render_crumbs(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut crumbs = div().flex().flex_wrap().items_center().gap_1().text_sm();
        let mut items = vec![("file-picker-top".to_owned(), t(cx, "files-title"), None)];
        if let Some(folder) = &self.folder {
            for node in file_path(&self.files, folder) {
                items.push((format!("file-picker-crumb-{}", node.id), node.name.clone().into(), Some(node.id.clone())));
            }
        }
        let last = items.len() - 1;
        for (i, (id, label, folder)) in items.into_iter().enumerate() {
            if i > 0 {
                crumbs = crumbs.child(div().text_color(theme.muted_foreground).child("/"));
            }
            let key_name = label.clone();
            crumbs = crumbs.child(
                div()
                    .id(SharedString::from(id))
                    .pressable(cx)
                    .role(Role::Link)
                    .test_support()
                    .aria_label(label.clone())
                    .px_1()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(i == last, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .hover(|el| el.bg(theme.secondary))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_folder(folder.clone(), cx)))
                    .access_key(key_name)
                    .minor(),
            );
        }
        crumbs.into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language().to_owned();
        let listed = self.listed();
        let mut list = div()
            .id("file-picker-list")
            .role(Role::List)
            .test_support()
            .aria_label(t(cx, "files-content"))
            .flex()
            .flex_col();
        if listed.is_empty() {
            let key = if self.loading {
                "files-loading"
            } else if self.purpose == PickFor::Save {
                "file-picker-no-folders"
            } else {
                "files-empty"
            };
            list = list.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(t(cx, key)));
        }
        for node in listed {
            let id = node.id.clone();
            let chosen = self.chosen.contains(&id);
            let icon = if node.is_folder() { IconName::Folder } else { file_icon(node.media_type()) };
            let size = (!node.is_folder()).then(|| crate::format::file_size(node.size, &language));
            let label = SharedString::from(node.name.clone());
            let number_id = format!("file-pick-{id}");
            list = list.child(
                div()
                    .id(SharedString::from(format!("file-pick-{id}")))
                    .pressable(cx)
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(label.clone())
                    .aria_selected(chosen)
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(chosen, |el| el.bg(theme.list_active))
                    .when(!chosen, |el| el.hover(|el| el.bg(theme.list_hover)))
                    .child(Icon::new(icon).text_color(if node.is_folder() {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    }))
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(label))
                    .children(size.map(|size| div().text_smallest(cx).text_color(theme.muted_foreground).child(size)))
                    .children(chosen.then(|| Icon::new(IconName::Check).small().text_color(theme.primary)))
                    .on_click(cx.listener(move |this, _, _, cx| this.click(&id, cx)))
                    .access_number(number_id),
            );
        }
        div().h(sized(320.)).overflow_y_scrollbar().child(list).into_any_element()
    }
}

impl Render for FilePickerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (title, confirm) = match self.purpose {
            PickFor::Attach => (t(cx, "file-picker-attach"), t(cx, "file-picker-attach-confirm")),
            PickFor::Save => (t(cx, "file-picker-save"), t(cx, "file-picker-save-confirm")),
        };
        let disabled = self.purpose == PickFor::Attach && self.chosen.is_empty();
        div()
            .id("file-picker")
            .role(Role::Dialog)
            .test_support()
            .aria_label(title.clone())
            .w(sized(480.))
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_lg()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(self.render_crumbs(cx))
            .child(self.render_list(cx))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("file-picker-cancel")
                            .ghost()
                            .label(t(cx, "add-account-cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))
                            .access_key(t(cx, "add-account-cancel")),
                    )
                    .child(
                        Button::new("file-picker-confirm")
                            .primary()
                            .label(confirm.clone())
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm(cx)))
                            .access_key(confirm)
                            .available(!disabled),
                    ),
            )
    }
}
