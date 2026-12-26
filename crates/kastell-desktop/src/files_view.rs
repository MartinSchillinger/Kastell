//! The account's file storage on the server: a folder tree on the left,
//! the content of the open folder on the right, with upload (button or
//! drag & drop from the file manager), download, folders, renaming,
//! moving (drag a row onto a folder) and a search that the server runs
//! over names and contents.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    AnyElement, AppContext, ClickEvent, Context, Entity, ExternalPaths, FontWeight, IntoElement, ParentElement,
    PathPromptOptions, Render, Role, SharedString, Styled, Subscription, TestSupportExt, Window, div, prelude::*,
};
use kastell_core::account::{Account, AccountId};
use kastell_core::model::{FileKind, FileNode, OnExists, file_path, sort_files};

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys;
use crate::i18n::{self, I18n, t, t_args};
use crate::incoming;
use crate::mail_view::{DragPreview, safe_file_name};
use crate::open_files;
use crate::state::{AppState, CoreTask};
use crate::text_size::{SmallestText as _, sized};
use crate::toast;

/// How many hits a search shows.
const SEARCH_LIMIT: usize = 200;

/// Files and folders dragged onto a folder of the tree.
#[derive(Clone)]
pub struct DraggedFiles {
    pub account: AccountId,
    pub ids: Vec<String>,
    pub label: SharedString,
}

/// What the small dialog over the list asks.
pub enum Dialog {
    NewFolder(Entity<InputState>),
    Rename(String, Entity<InputState>),
    Delete(String),
    /// Opening this file could start a program.
    OpenProgram(String),
    /// Files to upload of which one has the name of a file in the folder.
    Clash {
        paths: Vec<PathBuf>,
        name: String,
    },
}

pub struct FilesView {
    account: Account,
    files: Vec<FileNode>,
    /// The open folder; `None` for the top.
    folder: Option<String>,
    selected: Option<String>,
    search: Entity<InputState>,
    /// The hits of the last search, while the search field holds text.
    results: Option<Vec<FileNode>>,
    loading: bool,
    busy: bool,
    dialog: Option<Dialog>,
    _subscriptions: Vec<Subscription>,
}

impl FilesView {
    pub fn new(account: Account, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let files = cx.global::<AppState>().core.cached_files(account.id);
        let files = toast::stored(files, cx).unwrap_or_default();
        let search =
            cx.new(|cx| i18n::placeholder(InputState::new(window, cx), "files-search-placeholder", window, cx));
        let subscription = cx.subscribe(&search, |this: &mut Self, input, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => {
                let text = input.read(cx).value().to_string();
                this.search(&text, cx);
            }
            InputEvent::Change if input.read(cx).value().trim().is_empty() => {
                this.results = None;
                cx.notify();
            }
            _ => {}
        });
        let mut this = Self {
            account,
            loading: files.is_empty(),
            files,
            folder: None,
            selected: None,
            search,
            results: None,
            busy: false,
            dialog: None,
            _subscriptions: vec![subscription],
        };
        this.sync(cx);
        this
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn files(&self) -> &[FileNode] {
        &self.files
    }

    pub fn folder(&self) -> Option<&str> {
        self.folder.as_deref()
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn results(&self) -> Option<&[FileNode]> {
        self.results.as_deref()
    }

    pub fn dialog(&self) -> Option<&Dialog> {
        self.dialog.as_ref()
    }

    /// The text field of the open dialog, if it has one.
    pub fn dialog_input(&self) -> Option<&Entity<InputState>> {
        match self.dialog.as_ref()? {
            Dialog::NewFolder(input) | Dialog::Rename(_, input) => Some(input),
            _ => None,
        }
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    pub fn is_loading(&self) -> bool {
        self.loading || self.busy
    }

    fn file(&self, id: &str) -> Option<&FileNode> {
        self.files.iter().find(|f| f.id == id).or_else(|| self.results.iter().flatten().find(|f| f.id == id))
    }

    /// The content of the open folder, folders first.
    pub fn listed(&self) -> Vec<FileNode> {
        if let Some(results) = &self.results {
            return results.clone();
        }
        let mut list: Vec<FileNode> =
            self.files.iter().filter(|f| f.parent_id.as_deref() == self.folder.as_deref()).cloned().collect();
        sort_files(&mut list);
        list
    }

    /// Reads the cache again after the core changed it.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let files = cx.global::<AppState>().core.cached_files(self.account.id);
        let Some(files) = toast::stored(files, cx) else { return };
        self.files = files;
        if self.folder.as_ref().is_some_and(|id| !self.files.iter().any(|f| &f.id == id)) {
            self.folder = None;
        }
        if self.selected.as_ref().is_some_and(|id| self.file(id).is_none()) {
            self.selected = None;
        }
        cx.notify();
    }

    /// Brings the cache up to date with the server.
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let account = self.account.clone();
        cx.core_task(
            move |core| async move { core.sync_files(&account).await },
            move |this, result, cx| {
                this.loading = false;
                match result {
                    Ok(_) => this.reload(cx),
                    Err(error) => toast::failed("files-error", &error, cx),
                }
                cx.notify();
            },
        );
    }

    /// Runs a change on the server, then shows the cache as it is after.
    fn change(
        &mut self,
        cx: &mut Context<Self>,
        done: Option<&'static str>,
        work: impl std::future::Future<Output = kastell_core::Result<()>> + Send + 'static,
    ) {
        self.busy = true;
        let task = cx.global::<AppState>().run(work);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        if let Some(done) = done {
                            toast::success(t(cx, done), cx);
                        }
                    }
                    Err(error) => toast::failed("files-error", &error, cx),
                }
                this.reload(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn open_folder(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.folder = id;
        self.selected = None;
        self.results = None;
        cx.notify();
    }

    /// Shows a file or folder in the folder it is in, whatever the list was
    /// searched for.
    pub fn show_file(&mut self, file: &FileNode, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| state.set_value("", window, cx));
        self.open_folder(file.parent_id.clone(), cx);
        self.select(&file.id, cx);
    }

    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.to_owned());
        cx.notify();
    }

    fn click_row(&mut self, id: String, event: &ClickEvent, cx: &mut Context<Self>) {
        if event.click_count() >= 2 {
            self.open(&id, cx);
        } else {
            self.select(&id, cx);
        }
    }

    /// Opens a folder, or a file in the app the system uses for its type.
    pub fn open(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(node) = self.file(id).cloned() else { return };
        match node.kind {
            FileKind::Directory => self.open_folder(Some(node.id), cx),
            FileKind::SymLink => {}
            FileKind::File if incoming::program_type(&node.name).is_some() => {
                self.dialog = Some(Dialog::OpenProgram(node.id));
                cx.notify();
            }
            FileKind::File => self.open_file(node, cx),
        }
    }

    /// Opens a file in the app the system uses for its type.
    fn open_file(&mut self, node: FileNode, cx: &mut Context<Self>) {
        let path = match open_files::place(&safe_file_name(&node.name), cx) {
            Ok(path) => path,
            Err(error) => {
                toast::error(t_args(cx, "error-generic", &[("details", &error.to_string())]), cx);
                return;
            }
        };
        self.download(node, path, false, cx);
    }

    /// Asks where to save the selected file, then saves it there.
    pub fn save_selected(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.selected.as_deref().and_then(|id| self.file(id)).cloned() else { return };
        if node.is_folder() {
            return;
        }
        let folder = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
        let chosen = cx.prompt_for_new_path(&folder, Some(&safe_file_name(&node.name)));
        cx.spawn(async move |this, cx| {
            let Some(path) = toast::chosen(chosen, cx).await else { return };
            this.update(cx, |this, cx| this.download(node, path, true, cx)).ok();
        })
        .detach();
    }

    /// Writes a file to `path`; then opens it, or says where it is.
    pub fn download(&mut self, node: FileNode, path: PathBuf, saved: bool, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let target = path.clone();
        let task = state.run_try(async move {
            core.download_file(&account, &node, &target).await?;
            incoming::mark_from_internet(&target);
            if !saved {
                open_files::seal(&target)?;
            }
            Ok(())
        });
        self.busy = true;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) if saved => {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        toast::success(t_args(cx, "files-saved", &[("name", &name)]), cx);
                    }
                    Ok(()) => cx.open_with_system(&path),
                    Err(error) => toast::failed("files-error", &error, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Lets the user pick files to upload into the open folder.
    pub fn pick_upload(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t(cx, "files-upload")),
        });
        cx.spawn(async move |this, cx| {
            if let Some(paths) = toast::chosen(paths, cx).await {
                this.update(cx, |this, cx| this.upload(paths, cx)).ok();
            }
        })
        .detach();
    }

    /// Uploads files into the open folder. If one has the name of a file
    /// there, asks first whether to replace it or keep both.
    pub fn upload(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
        if paths.is_empty() {
            return;
        }
        let taken = paths.iter().find_map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            self.files
                .iter()
                .any(|f| f.parent_id.as_deref() == self.folder.as_deref() && f.name == name)
                .then_some(name)
        });
        match taken {
            Some(name) => {
                self.dialog = Some(Dialog::Clash { paths, name });
                cx.notify();
            }
            None => self.upload_with(paths, OnExists::Fail, cx),
        }
    }

    /// Answers the question about a name that is taken: `None` cancels.
    pub fn resolve_clash(&mut self, choice: Option<OnExists>, cx: &mut Context<Self>) {
        let Some(Dialog::Clash { paths, .. }) = self.dialog.take() else { return };
        if let Some(choice) = choice {
            self.upload_with(paths, choice, cx);
        }
        cx.notify();
    }

    fn upload_with(&mut self, paths: Vec<PathBuf>, on_exists: OnExists, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        let account = self.account.clone();
        let parent = self.folder.clone();
        let done = if paths.len() == 1 { "files-uploaded-one" } else { "files-uploaded" };
        self.change(cx, Some(done), async move {
            for path in paths {
                core.upload_file_from(&account, parent.as_deref(), &path, on_exists).await?;
            }
            Ok(())
        });
    }

    pub fn ask_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "files-folder-name")));
        self.watch_dialog_input(&input, window, cx);
        self.dialog = Some(Dialog::NewFolder(input));
        cx.notify();
    }

    /// Focuses the dialog's field; Enter there confirms.
    fn watch_dialog_input(&mut self, input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        input.update(cx, |input, cx| input.focus(window, cx));
        let subscription = cx.subscribe(input, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.confirm_dialog(cx);
            }
        });
        self._subscriptions.truncate(1);
        self._subscriptions.push(subscription);
    }

    pub fn ask_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.selected.as_deref().and_then(|id| self.file(id)).cloned() else { return };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(node.name.clone()));
        self.watch_dialog_input(&input, window, cx);
        self.dialog = Some(Dialog::Rename(node.id, input));
        cx.notify();
    }

    pub fn ask_delete(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else { return };
        self.dialog = Some(Dialog::Delete(id));
        cx.notify();
    }

    pub fn cancel_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        cx.notify();
    }

    /// Carries out what the dialog asks: create, rename or delete.
    pub fn confirm_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.take() else { return };
        let core = cx.global::<AppState>().core.clone();
        let account = self.account.clone();
        match dialog {
            Dialog::NewFolder(input) => {
                let name = input.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return;
                }
                let parent = self.folder.clone();
                self.change(cx, None, async move {
                    core.create_file_folder(&account, parent.as_deref(), &name).await.map(|_| ())
                });
            }
            Dialog::Rename(id, input) => {
                let name = input.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return;
                }
                self.change(cx, None, async move { core.rename_file(&account, &id, &name).await });
            }
            Dialog::Delete(id) => {
                self.selected = None;
                self.change(cx, Some("files-deleted"), async move { core.delete_files(&account, &[id]).await });
            }
            Dialog::OpenProgram(id) => {
                if let Some(node) = self.file(&id).cloned() {
                    self.open_file(node, cx);
                }
            }
            clash @ Dialog::Clash { .. } => self.dialog = Some(clash),
        }
        cx.notify();
    }

    /// Moves files and folders into `parent` (`None` for the top). A
    /// folder does not go into itself or below itself.
    pub fn move_files(&mut self, ids: Vec<String>, parent: Option<String>, cx: &mut Context<Self>) {
        if let Some(target) = &parent {
            let path = file_path(&self.files, target);
            if path.iter().any(|node| ids.contains(&node.id)) {
                return;
            }
        }
        let core = cx.global::<AppState>().core.clone();
        let account = self.account.clone();
        self.change(cx, None, async move { core.move_files(&account, &ids, parent.as_deref()).await });
    }

    /// Asks the server for files whose name or content holds `text`.
    pub fn search(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            self.results = None;
            cx.notify();
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run_try(async move { core.search_files(&account, &text, SEARCH_LIMIT).await });
        self.busy = true;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(found) => this.results = Some(found),
                    Err(error) => toast::failed("files-error", &error, cx),
                }
                this.selected = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut crumbs = div().flex().items_center().gap_1().min_w_0().child(crumb(
            "files-crumb-top".into(),
            t(cx, "files-title"),
            None,
            cx,
        ));
        if let Some(folder) = &self.folder {
            for node in file_path(&self.files, folder) {
                crumbs =
                    crumbs.child(Icon::new(IconName::ChevronRight).small().text_color(theme.muted_foreground)).child(
                        crumb(format!("files-crumb-{}", node.id), node.name.clone().into(), Some(node.id.clone()), cx),
                    );
            }
        }
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .pt_4()
            .pb_3()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().min_w_0().child(crumbs))
            .child(
                div().w(sized(240.)).child(
                    Input::new(&self.search)
                        .id("files-search")
                        .aria_label(t(cx, "files-search"))
                        .prefix(Icon::new(IconName::Search).small().text_color(theme.muted_foreground))
                        .access_field(t(cx, "files-search")),
                ),
            )
            .child(
                Button::new("files-new-folder")
                    .small()
                    .icon(Icon::new(IconName::FolderPlus))
                    .label(t(cx, "files-new-folder"))
                    .disabled(self.results.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.ask_new_folder(window, cx)))
                    .access_key(t(cx, "files-new-folder"))
                    .available(!self.results.is_some()),
            )
            .child(
                Button::new("files-upload")
                    .primary()
                    .small()
                    .icon(Icon::new(IconName::Upload))
                    .label(t(cx, "files-upload"))
                    .disabled(self.results.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.pick_upload(cx)))
                    .access_key(t(cx, "files-upload"))
                    .available(!self.results.is_some()),
            )
    }

    /// The folders as a tree; files and folders dropped on one move there.
    fn render_tree(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut folders: Vec<&FileNode> = self.files.iter().filter(|f| f.is_folder()).collect();
        folders.sort_by_key(|f| f.name.to_lowercase());
        let mut rows = vec![self.tree_row(None, t(cx, "files-all"), 0, cx)];
        let mut stack: Vec<(Option<String>, usize)> = vec![(None, 0)];
        // Depth first, children in name order.
        let mut ordered = Vec::new();
        while let Some((parent, depth)) = stack.pop() {
            let children: Vec<&&FileNode> =
                folders.iter().filter(|f| f.parent_id == parent).collect::<Vec<_>>().into_iter().rev().collect();
            for child in children {
                stack.push((Some(child.id.clone()), depth + 1));
            }
            if let Some(id) = parent
                && let Some(node) = folders.iter().find(|f| f.id == id)
            {
                ordered.push((*node, depth));
            }
        }
        for (node, depth) in ordered {
            rows.push(self.tree_row(Some(node.id.clone()), node.name.clone().into(), depth, cx));
        }
        div()
            .id("files-tree")
            .role(Role::Tree)
            .test_support()
            .aria_label(t(cx, "files-folders"))
            .w(sized(220.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2()
            .border_r_1()
            .border_color(theme.border)
            .children(rows)
            .overflow_y_scrollbar()
    }

    fn tree_row(&self, id: Option<String>, name: SharedString, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let selected = self.results.is_none() && self.folder == id;
        let account = self.account.id;
        let element_id = format!("files-folder-{}", id.as_deref().unwrap_or("top"));
        let number_id = element_id.clone();
        let drop_bg = theme.drop_target;
        let (open_id, drop_id) = (id.clone(), id.clone());
        #[allow(clippy::cast_precision_loss)]
        let indent = sized(8. + 14. * depth.saturating_sub(1) as f32);
        div()
            .id(SharedString::from(element_id))
            .pressable(cx)
            .role(Role::TreeItem)
            .test_support()
            .aria_label(name.clone())
            .aria_selected(selected)
            .flex()
            .items_center()
            .gap_2()
            .h(sized(28.))
            .pl(indent)
            .pr_2()
            .rounded(theme.radius)
            .text_sm()
            .cursor_pointer()
            .when(selected, |el| el.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground))
            .when(!selected, |el| el.hover(|el| el.bg(theme.secondary)))
            .child(
                Icon::new(if id.is_none() { IconName::HardDrive } else { IconName::Folder })
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(div().flex_1().min_w_0().truncate().child(name))
            .drag_over::<DraggedFiles>(
                move |style, dragged, _, _| {
                    if dragged.account == account { style.bg(drop_bg) } else { style }
                },
            )
            .on_drop(cx.listener(move |this, dragged: &DraggedFiles, _, cx| {
                if dragged.account == this.account.id {
                    this.move_files(dragged.ids.clone(), drop_id.clone(), cx);
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.open_folder(open_id.clone(), cx)))
            .access_number(number_id)
            .into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let language = cx.global::<I18n>().language().to_owned();
        let listed = self.listed();
        let account = self.account.id;
        let mut list = div()
            .id("files-list")
            .role(Role::List)
            .test_support()
            .aria_label(if self.results.is_some() { t(cx, "files-results") } else { t(cx, "files-content") })
            .flex()
            .flex_col();
        for node in &listed {
            let id = node.id.clone();
            let selected = self.selected.as_deref() == Some(id.as_str());
            let icon = match node.kind {
                FileKind::Directory => IconName::Folder,
                FileKind::SymLink => IconName::Link,
                FileKind::File => file_icon(node.media_type()),
            };
            let size = if node.is_folder() { String::new() } else { crate::format::file_size(node.size, &language) };
            let modified = node.modified.as_deref().map(|m| m.get(..10).unwrap_or(m).to_owned()).unwrap_or_default();
            // Hits of a search show where they are.
            let place = self.results.is_some().then(|| {
                let path: Vec<String> = node
                    .parent_id
                    .as_deref()
                    .map(|p| file_path(&self.files, p).iter().map(|n| n.name.clone()).collect())
                    .unwrap_or_default();
                div().text_smallest(cx).text_color(theme.muted_foreground).truncate().child(if path.is_empty() {
                    t(cx, "files-title").to_string()
                } else {
                    path.join(" / ")
                })
            });
            let dragged = DraggedFiles { account, ids: vec![id.clone()], label: node.name.clone().into() };
            let label = SharedString::from(node.name.clone());
            let number_id = format!("file-row-{id}");
            let drop_target = node.is_folder().then(|| id.clone());
            let drop_bg = theme.drop_target;
            list = list.child(
                div()
                    .id(SharedString::from(format!("file-row-{id}")))
                    .pressable(cx)
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(label.clone())
                    .aria_selected(selected)
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.list_active))
                    .when(!selected, |el| el.hover(|el| el.bg(theme.list_hover)))
                    .child(Icon::new(icon).text_color(if node.is_folder() {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().truncate().child(label))
                            .children(place),
                    )
                    .child(div().w(sized(90.)).text_sm().text_color(theme.muted_foreground).child(size))
                    .child(div().w(sized(90.)).text_sm().text_color(theme.muted_foreground).child(modified))
                    .on_drag(dragged, |dragged, _, _, cx| {
                        let label = dragged.label.clone();
                        cx.new(|_| DragPreview(label))
                    })
                    .when_some(drop_target, |el, target| {
                        el.drag_over::<DraggedFiles>(
                            move |style, dragged, _, _| {
                                if dragged.account == account { style.bg(drop_bg) } else { style }
                            },
                        )
                        .on_drop(cx.listener(move |this, dragged: &DraggedFiles, _, cx| {
                            if dragged.account == this.account.id {
                                this.move_files(dragged.ids.clone(), Some(target.clone()), cx);
                            }
                        }))
                    })
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| this.click_row(id.clone(), event, cx)))
                    .access_number(number_id),
            );
        }
        let empty = listed.is_empty().then(|| {
            let key = if self.results.is_some() {
                "files-no-results"
            } else if self.loading {
                "files-loading"
            } else {
                "files-empty"
            };
            div()
                .id("files-empty")
                .role(Role::Status)
                .test_support()
                .aria_label(t(cx, key))
                .p_8()
                .flex()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t(cx, key))
        });
        let drop_bg = theme.drop_target;
        div()
            .id("files-drop")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .children(self.render_actions(cx))
            .child(div().flex_1().min_h_0().child(list.children(empty)).overflow_y_scrollbar())
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(drop_bg))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.upload(paths.paths().to_vec(), cx)))
    }

    /// What can be done with the selected row.
    fn render_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let node = self.selected.as_deref().and_then(|id| self.file(id))?;
        let theme = cx.theme().clone();
        let busy = self.busy;
        let folder = node.is_folder();
        Some(
            div()
                .id("files-actions")
                .role(Role::Toolbar)
                .test_support()
                .aria_label(t(cx, "files-actions"))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.secondary)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(node.name.clone()),
                )
                .child(
                    Button::new("files-open")
                        .small()
                        .icon(Icon::new(if folder { IconName::FolderOpen } else { IconName::ExternalLink }))
                        .label(t(cx, "files-open"))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(id) = this.selected.clone() {
                                this.open(&id, cx);
                            }
                        }))
                        .access_key(t(cx, "files-open"))
                        .available(!busy),
                )
                .when(!folder, |el| {
                    el.child(
                        Button::new("files-save")
                            .small()
                            .icon(Icon::new(IconName::Download))
                            .label(t(cx, "files-save"))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.save_selected(cx)))
                            .access_key(t(cx, "files-save"))
                            .available(!busy),
                    )
                })
                .child(
                    Button::new("files-rename")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::Pencil))
                        .label(t(cx, "files-rename"))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| this.ask_rename(window, cx)))
                        .access_key(t(cx, "files-rename"))
                        .available(!busy),
                )
                .child(
                    Button::new("files-delete")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::Trash))
                        .label(t(cx, "files-delete"))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.ask_delete(cx)))
                        .access_key(t(cx, "files-delete"))
                        .available(!busy),
                )
                .into_any_element(),
        )
    }

    fn render_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.dialog.as_ref()?;
        let theme = cx.theme().clone();
        let (title, body, confirm): (SharedString, Option<AnyElement>, Option<(SharedString, bool)>) = match dialog {
            Dialog::NewFolder(input) => (
                t(cx, "files-new-folder"),
                Some(
                    Input::new(input)
                        .id("files-dialog-input")
                        .aria_label(t(cx, "files-folder-name"))
                        .access_field(t(cx, "files-folder-name"))
                        .into_any_element(),
                ),
                Some((t(cx, "files-create"), false)),
            ),
            Dialog::Rename(_, input) => (
                t(cx, "files-rename"),
                Some(
                    Input::new(input)
                        .id("files-dialog-input")
                        .aria_label(t(cx, "files-new-name"))
                        .access_field(t(cx, "files-new-name"))
                        .into_any_element(),
                ),
                Some((t(cx, "files-rename"), false)),
            ),
            Dialog::Delete(id) => {
                let node = self.file(id);
                let name = node.map(|n| n.name.clone()).unwrap_or_default();
                let key =
                    if node.is_some_and(FileNode::is_folder) { "files-delete-folder" } else { "files-delete-file" };
                (t_args(cx, key, &[("name", &name)]), None, Some((t(cx, "files-delete"), true)))
            }
            Dialog::OpenProgram(id) => {
                let name = self.file(id).map(|n| incoming::without_hidden(&n.name)).unwrap_or_default();
                let kind = incoming::program_type(&name).unwrap_or_default();
                let text = t_args(cx, "attachment-risky", &[("name", &name), ("type", &kind)]);
                (text, None, Some((t(cx, "attachment-risky-open"), true)))
            }
            Dialog::Clash { name, .. } => (t_args(cx, "files-clash", &[("name", name)]), None, None),
        };
        let buttons = match confirm {
            Some((label, danger)) => div()
                .flex()
                .gap_2()
                .child(
                    Button::new("files-dialog-confirm")
                        .when(danger, |b| b.danger())
                        .when(!danger, |b| b.primary())
                        .label(label.clone())
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_dialog(cx)))
                        .access_key(label),
                )
                .child(
                    Button::new("files-dialog-cancel")
                        .ghost()
                        .label(t(cx, "add-account-cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_dialog(cx)))
                        .access_key(t(cx, "add-account-cancel")),
                ),
            None => div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    Button::new("files-clash-replace")
                        .primary()
                        .label(t(cx, "files-replace"))
                        .on_click(cx.listener(|this, _, _, cx| this.resolve_clash(Some(OnExists::Replace), cx)))
                        .access_key(t(cx, "files-replace")),
                )
                .child(
                    Button::new("files-clash-keep")
                        .label(t(cx, "files-keep-both"))
                        .on_click(cx.listener(|this, _, _, cx| this.resolve_clash(Some(OnExists::Rename), cx)))
                        .access_key(t(cx, "files-keep-both")),
                )
                .child(
                    Button::new("files-clash-cancel")
                        .ghost()
                        .label(t(cx, "add-account-cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.resolve_clash(None, cx)))
                        .access_key(t(cx, "add-account-cancel")),
                ),
        };
        Some(
            crate::modal::backdrop(cx)
                .child(
                    div()
                        .id("files-dialog")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(title.clone())
                        .w(sized(380.))
                        .flex()
                        .flex_col()
                        .gap_4()
                        .p_5()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .shadow_lg()
                        .on_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, _, cx| {
                            if event.keystroke.key == "escape" {
                                this.cancel_dialog(cx);
                            }
                        }))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                        .children(body)
                        .child(buttons),
                )
                .into_any_element(),
        )
    }
}

fn crumb(id: String, label: SharedString, folder: Option<String>, cx: &mut Context<FilesView>) -> impl IntoElement {
    let theme = cx.theme().clone();
    let key_name = label.clone();
    div()
        .id(SharedString::from(id))
        .pressable(cx)
        .role(Role::Link)
        .test_support()
        .aria_label(label.clone())
        .px_1()
        .rounded(theme.radius)
        .text_lg()
        .font_weight(FontWeight::BOLD)
        .truncate()
        .cursor_pointer()
        .hover(|el| el.bg(theme.secondary))
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| this.open_folder(folder.clone(), cx)))
        .access_key(key_name)
        .minor()
}

/// An icon by media type.
pub(crate) fn file_icon(media_type: &str) -> IconName {
    match media_type.split('/').next().unwrap_or_default() {
        "image" => IconName::FileImage,
        "audio" => IconName::FileMusic,
        "video" => IconName::FilePlay,
        "text" => IconName::FileText,
        _ if media_type.contains("zip") => IconName::FileArchive,
        _ if media_type == "application/pdf" => IconName::FileText,
        _ => IconName::File,
    }
}

impl Render for FilesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("files")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().flex().child(self.render_tree(cx)).child(self.render_list(cx)))
            .children(self.render_dialog(cx))
    }
}
