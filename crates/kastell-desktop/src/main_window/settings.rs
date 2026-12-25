//! The settings: navigation, pages, the about page and updates.

use super::account_moves::{DraggedAccount, MovableRow};
use super::sidebar::drop_line;
use super::*;
use crate::calendar_settings::{CalendarSettings, calendar_settings, update_calendar_settings};
use crate::list_settings::{ListSettings, QuickAction, list_settings, update_list_settings};
use crate::logging::LogSettings;
use crate::settings_change::{show_again, track};
use crate::text_size::{TextSize, TextSizeSetting, set_text_size, sized, text_size};
use gpui_kit::DragMoveEvent;

/// An entry of the settings menu.
pub(super) struct SettingsPart {
    pub page: SettingsPage,
    pub id: &'static str,
    pub icon: IconName,
    /// The key of its name.
    pub name: &'static str,
}

/// The height of an account's own row in the settings menu.
const ACCOUNT_ROW: f32 = 36.;

impl MainWindow {
    /// Opens the settings at their first page.
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings(SettingsPage::Appearance, window, cx);
    }

    /// Shows an account's pages in the settings menu, or folds them away.
    pub fn toggle_account_settings(&mut self, id: AccountId, cx: &mut Context<Self>) {
        if !self.unfolded_accounts.remove(&id) {
            self.unfolded_accounts.insert(id);
        }
        cx.notify();
    }

    /// The user chose an account in the settings menu. From the settings of
    /// another one this leads to the same section here.
    fn open_account_in_menu(&mut self, id: AccountId, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_account_settings(id, cx);
        let Some(SettingsPage::Account(shown, section)) = self.settings_page else { return };
        if shown == id || !self.unfolded_accounts.contains(&id) {
            return;
        }
        let Some(entry) = self.accounts.iter().find(|entry| entry.account.id == id) else { return };
        let sections = AccountPage::of(&entry.account);
        let section = if sections.contains(&section) { section } else { sections[0] };
        self.show_settings(SettingsPage::Account(id, section), window, cx);
    }

    /// Shows a settings page or a section of the general one: the menu takes the place of the
    /// sidebar and the page fills the rest of the window.
    pub fn show_settings(&mut self, page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) {
        if let SettingsPage::Account(account_id, account_page) = page {
            let shown = matches!(self.settings_page, Some(SettingsPage::Account(shown, _)) if shown == account_id);
            if let Some(view) = self.account_settings(account_id).cloned() {
                view.update(cx, |view, cx| {
                    if shown {
                        view.set_page(account_page, window, cx)
                    } else {
                        view.come_back(account_page, window, cx)
                    }
                });
            } else {
                let Some(entry) = self.accounts.iter().find(|e| e.account.id == account_id) else { return };
                let account = entry.account.clone();
                let view = cx.new(|cx| AccountSettingsView::new(account, account_page, window, cx));
                let subscription = cx.subscribe(&view, move |this, _, event: &SettingsEvent, cx| match event {
                    SettingsEvent::RemoveAccount(id) => {
                        // Back to mail, or to the welcome screen if it was the last account.
                        this.set_settings_page(None, cx);
                        this.remove_account(*id, cx);
                        cx.notify();
                    }
                    SettingsEvent::AccountChanged(account) => this.account_changed(account, cx),
                    SettingsEvent::Read(page) => {
                        this.settings_section_read(SettingsPage::Account(account_id, *page), cx)
                    }
                    SettingsEvent::NotSaved(page, why) => this.setting_not_saved(account_id, *page, why, cx),
                });
                self.account_settings.insert(account_id, (view, subscription));
            }
            // However the page was reached, the menu shows where it is.
            self.unfolded_accounts.insert(account_id);
        }
        if page.is_general() {
            self.show_general_section(page, window, cx);
        }
        self.leave_compose(cx);
        self.set_settings_page(Some(page), cx);
        self.ask_system(cx);
        cx.notify();
    }

    /// An account was changed in its settings and is saved.
    pub(crate) fn account_changed(&mut self, account: &Account, cx: &mut Context<Self>) {
        let old = self.accounts.iter().find(|e| e.account.id == account.id).map(|e| &e.account);
        let dav_changed = old.is_some_and(|old| old.dav != account.dav);
        let switched =
            old.is_some_and(|old| std::mem::discriminant(&old.server) != std::mem::discriminant(&account.server));
        if let Some(entry) = self.accounts.iter_mut().find(|e| e.account.id == account.id) {
            entry.account = account.clone();
        }
        if let Some(view) = self.account_settings(account.id).cloned() {
            view.update(cx, |view, cx| view.set_account(account, cx));
        }
        if let Some((mail, _)) = &self.mail_view {
            mail.update(cx, |view, cx| view.set_account(account, cx));
        }
        if let Some(calendar) = &self.calendar {
            calendar.update(cx, |view, cx| view.set_account(account, cx));
        }
        if switched {
            self.protocol_switched(account.clone(), cx);
            return;
        }
        // Calendars and contacts with a sign-in of their own (Google) arrive
        // or leave now.
        if dav_changed {
            self.request_sync(account.id, SyncPart::Contacts, cx);
            self.request_sync(account.id, SyncPart::Calendars, cx);
        }
        cx.notify();
    }

    /// Finds out again what the page shows of the system's own settings.
    pub(super) fn ask_system(&self, cx: &mut Context<Self>) {
        if self.settings_page.is_some_and(SettingsPage::is_general) {
            crate::default_mail::refresh(cx);
            crate::autostart::refresh(cx);
        }
    }

    /// An account moved to another protocol and its cache was emptied:
    /// forget what came from the old one and load everything again.
    pub(super) fn protocol_switched(&mut self, account: Account, cx: &mut Context<Self>) {
        let id = account.id;
        if let Some(entry) = self.accounts.iter_mut().find(|e| e.account.id == id) {
            entry.mailboxes.clear();
        }
        tray::set_mailboxes(id, &[], cx);
        // Folder ids belong to the protocol.
        update_sidebar_settings(cx, |settings| settings.forget_folders(id));
        self.revealed_folders.remove(&id);
        if self.selected.as_ref().is_some_and(|(selected, _)| *selected == id) {
            self.selected = Some((id, String::new()));
            self.mail_view = None;
        } else if self.mail_view.as_ref().is_some_and(|(view, _)| view.read(cx).shows(id)) {
            self.mail_view = None;
        }
        if self.contacts.as_ref().is_some_and(|(view, _)| view.read(cx).account().id == id) {
            self.contacts = None;
        }
        // The calendar view is made again with the accounts' new state.
        self.calendar = None;
        if self.files.as_ref().is_some_and(|view| view.read(cx).account().id == id) {
            self.files = None;
        }
        self.file_accounts.remove(&id);
        self.storage.remove(&id);
        // Start over with the new protocol: the first round catches up quietly.
        let sync = &cx.global::<AppState>().sync;
        sync.stop(id);
        sync.start(&account);
        cx.notify();
    }

    /// Removes an account and everything Kastell stored for it.
    pub fn remove_account(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        state.sync.stop(id);
        match state.core.remove_account(id) {
            Ok(None) => {}
            Ok(Some(error)) => toast::failed("account-secrets-left", &error, cx),
            Err(error) => {
                toast::failed("account-error-remove", &error, cx);
                // It is still there, so it goes on as before.
                if let Some(entry) = self.accounts.iter().find(|entry| entry.account.id == id) {
                    state.sync.start(&entry.account);
                }
                return;
            }
        }
        self.account_settings.remove(&id);
        tray::forget(id, cx);
        update_sidebar_settings(cx, |settings| settings.forget_account(id));
        if let Some(file) = cx.try_global::<crate::settings_file::SettingsFile>() {
            file.forget_earlier_files();
        }
        self.unfolded_accounts.remove(&id);
        self.revealed_folders.remove(&id);
        if self.selected.as_ref().is_some_and(|(account, _)| *account == id) {
            self.selected = None;
            self.mail_view = None;
        }
        if self.contacts.as_ref().is_some_and(|(view, _)| view.read(cx).account().id == id) {
            self.contacts = None;
            self.section = Section::Mail;
        }
        if self.calendar.as_ref().is_some_and(|view| view.read(cx).has_account(id)) {
            self.calendar = None;
            self.section = Section::Mail;
        }
        self.load_cached(cx);
        cx.notify();
    }

    pub fn update_check(&self) -> &UpdateCheck {
        &self.update_check
    }

    /// Looks for a newer version now, as the button in the settings asks.
    /// A version the user put off with "Later" is offered again.
    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        let Some(source) = cx.global::<AppState>().updates.clone() else { return };
        if self.update_check == UpdateCheck::Checking {
            return;
        }
        let state = cx.global::<AppState>().clone();
        self.update_check = UpdateCheck::Checking;
        self._manual_check = Some(cx.spawn(async move |this, cx| {
            let found = fetch_update(&state, source).await;
            this.update(cx, |this, cx| {
                this.update_check = match found {
                    Ok(Some(found)) => {
                        this.update_dismissed = None;
                        this.update_found(found, InstallKind::detect(), cx);
                        UpdateCheck::Idle
                    }
                    Ok(None) => UpdateCheck::UpToDate,
                    Err(error) => UpdateCheck::Failed(error.into()),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn update_status(&self) -> Option<&UpdateStatus> {
        self.update.as_ref()
    }

    /// A check found a newer version.
    pub fn update_found(&mut self, found: Available, kind: InstallKind, cx: &mut Context<Self>) {
        if self.update_dismissed.as_deref() == Some(found.version.as_str())
            || matches!(self.update, Some(UpdateStatus::Installing { .. }))
        {
            return;
        }
        self.update = Some(UpdateStatus::Available { update: found, kind });
        cx.notify();
    }

    /// Hides the bar until a newer version comes out.
    pub fn dismiss_update(&mut self, cx: &mut Context<Self>) {
        if let Some(UpdateStatus::Available { update, .. } | UpdateStatus::Failed { update, .. }) = self.update.take() {
            self.update_dismissed = Some(update.version);
        }
        cx.notify();
    }

    /// Downloads, verifies and installs the update, then restarts Kastell.
    /// Copies that cannot update themselves open the download page instead.
    pub fn install_update(&mut self, cx: &mut Context<Self>) {
        let (found, kind) = match &self.update {
            Some(UpdateStatus::Available { update, kind } | UpdateStatus::Failed { update, kind, .. }) => {
                (update.clone(), *kind)
            }
            _ => return,
        };
        if kind == InstallKind::Manual {
            if let Err(error) = open::that_detached(update::RELEASES_URL) {
                tracing::warn!(%error, "could not open the download page");
            }
            return;
        }
        self.update = Some(UpdateStatus::Installing { version: found.version.clone() });
        let state = cx.global::<AppState>().clone();
        let task = state.run({
            let found = found.clone();
            async move {
                tokio::task::spawn_blocking(move || {
                    let package = update::download(&found)?;
                    update::install(&found, package)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                // On Windows the setup has already taken over.
                Ok(()) => crate::closing::restart(cx),
                Err(error) => {
                    tracing::warn!(%error, "update failed");
                    this.update = Some(UpdateStatus::Failed { update: found, kind, error: error.into() });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_update(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let status = self.update.as_ref()?;
        let (message, actions) = match status {
            UpdateStatus::Installing { version } => (t_args(cx, "update-installing", &[("version", version)]), false),
            UpdateStatus::Available { update, .. } => {
                (t_args(cx, "update-available", &[("version", &update.version)]), true)
            }
            UpdateStatus::Failed { error, .. } => (t_args(cx, "update-failed", &[("details", error)]), true),
        };
        let install_label = match status {
            UpdateStatus::Available { kind: InstallKind::Manual, .. }
            | UpdateStatus::Failed { kind: InstallKind::Manual, .. } => t(cx, "update-download"),
            UpdateStatus::Failed { .. } => t(cx, "update-retry"),
            _ => t(cx, "update-install"),
        };
        let theme = cx.theme();
        let buttons = actions.then(|| {
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("update-later")
                        .ghost()
                        .label(t(cx, "update-later"))
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss_update(cx))),
                )
                .child(
                    Button::new("update-install")
                        .primary()
                        .label(install_label)
                        .on_click(cx.listener(|this, _, _, cx| this.install_update(cx))),
                )
        });
        Some(
            div()
                .id("update-banner")
                .role(Role::Status)
                .test_support()
                .aria_label(message.clone())
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .bg(theme.info)
                .text_color(theme.info_foreground)
                .child(div().flex_1().min_w_0().child(message))
                .children(buttons)
                .into_any_element(),
        )
    }

    /// The settings menu, in place of the sidebar while the settings are open.
    pub(super) fn render_settings_nav(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let current = self.settings_page;
        let unsaved = self.unsaved_settings(cx);
        let item =
            |id: SharedString, icon: IconName, label: SharedString, page: SettingsPage, cx: &mut Context<Self>| {
                let active = current == Some(page);
                let number = id.clone();
                let unsaved = unsaved.iter().any(|(id, own)| page == SettingsPage::Account(*id, *own));
                div()
                    .id(id)
                    .role(Role::Link)
                    .pressable(cx)
                    .test_support()
                    .aria_label(if unsaved {
                        t_args(cx, "settings-nav-unsaved", &[("name", &label)])
                    } else {
                        label.clone()
                    })
                    .aria_selected(active)
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(sized(36.))
                    .px_3()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(active, |el| {
                        el.bg(theme.sidebar_accent)
                            .text_color(theme.sidebar_accent_foreground)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!active, |el| el.hover(|el| el.bg(theme.secondary)))
                    .child(Icon::new(icon).small().text_color(if active {
                        theme.sidebar_accent_foreground
                    } else {
                        theme.muted_foreground
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .children(unsaved.then(|| unsaved_dot(cx)))
                    .relative()
                    .children(active.then(|| self.menu_mark_keeper(cx)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_settings(page, window, cx);
                        this.focus_settings_section(page, window, cx);
                    }))
                    .access_number(number)
            };
        let general = div().flex().flex_col().gap_1().child(section_label(t(cx, "settings-general"), cx)).children(
            SettingsPage::general(cx)
                .into_iter()
                .map(|part| item(part.id.into(), part.icon, t(cx, part.name), part.page, cx)),
        );
        let dragging = self.is_dragging_account(cx);
        let mut accounts = Vec::new();
        for entry in &self.accounts {
            let id = entry.account.id;
            // While one is dragged, the names alone keep the list short.
            let unfolded = !dragging && self.unfolded_accounts.contains(&id);
            let shows_page = matches!(current, Some(SettingsPage::Account(shown, _)) if shown == id);
            let toggle = cx.listener(move |this, _, window, cx| this.open_account_in_menu(id, window, cx));
            // Unfolded, the page itself has the mark.
            let marked = !unfolded && unsaved.iter().any(|(account, _)| *account == id);
            let header = render_account_header(&entry.account, unfolded, shows_page, marked, toggle, cx);
            let block = div()
                .relative()
                .flex()
                .flex_col()
                .gap_1()
                .children(self.account_drop_part(id, cx).map(|part| drop_line(part, 8., cx)))
                .child(
                    self.movable_account(header, &entry.account, cx).access_number(format!("settings-account-{id}")),
                );
            if !unfolded {
                accounts.push(block);
                continue;
            }
            let mut pages = div().flex().flex_col().gap_1().pl_4();
            for page in AccountPage::of(&entry.account) {
                let (icon, key) = page_name(page);
                pages = pages.child(item(
                    SharedString::from(format!("settings-nav-{id}-{}", page.id())),
                    icon,
                    t(cx, key),
                    SettingsPage::Account(id, page),
                    cx,
                ));
            }
            accounts.push(block.child(pages));
        }
        let add_label = t(cx, "sidebar-add-account");
        let accounts = div()
            .flex()
            .flex_col()
            .gap_1()
            .pt(self.room_above_accounts(cx))
            .child(section_label(t(cx, "sidebar-accounts"), cx))
            .children((!accounts.is_empty()).then(|| self.account_list(ACCOUNT_ROW, cx).children(accounts)))
            .child(
                div()
                    .id("add-account-button")
                    .pressable(cx)
                    .role(Role::Button)
                    .test_support()
                    .aria_label(add_label.clone())
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(sized(36.))
                    .px_3()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .hover(|el| el.bg(theme.secondary))
                    .child(Icon::new(IconName::UserPlus).small().text_color(theme.muted_foreground))
                    .child(div().flex_1().min_w_0().truncate().child(add_label))
                    .on_click(cx.listener(|this, _, window, cx| this.open_add_account(window, cx)))
                    .access_key(t(cx, "sidebar-add-account")),
            );
        div()
            .id("settings-nav")
            .role(Role::Navigation)
            .test_support()
            .aria_label(t(cx, "settings-heading"))
            .w(width)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap_5()
            .p_3()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(div().px_2().pt_1().text_lg().font_weight(FontWeight::BOLD).child(t(cx, "settings-heading")))
            .child(
                div()
                    .id("settings-nav-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.account_moves.settings_scroll)
                    .on_drag_move(
                        cx.listener(|this, event: &DragMoveEvent<DraggedAccount>, _, cx| this.drag_account(event, cx)),
                    )
                    .on_drop(cx.listener(|this, dragged: &DraggedAccount, _, cx| this.drop_account(dragged, cx)))
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(general)
                    .child(accounts),
            )
    }

    /// The appearance page of the settings: three cards to choose from.
    pub(super) fn render_about_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let source = cx.global::<AppState>().updates.clone();
        let version = source.as_ref().map_or_else(update::current_version, |s| s.current_version.clone()).to_string();
        let checking = self.update_check == UpdateCheck::Checking;
        let status = match (&self.update, &self.update_check) {
            (_, UpdateCheck::Checking) => Some(t(cx, "about-checking")),
            (Some(UpdateStatus::Available { update, .. }), _) => {
                Some(t_args(cx, "update-available", &[("version", &update.version)]))
            }
            (Some(UpdateStatus::Installing { version }), _) => {
                Some(t_args(cx, "update-installing", &[("version", version)]))
            }
            (Some(UpdateStatus::Failed { error, .. }), _) => Some(t_args(cx, "update-failed", &[("details", error)])),
            (None, UpdateCheck::UpToDate) => Some(t(cx, "about-up-to-date")),
            (None, UpdateCheck::Failed(error)) => Some(t_args(cx, "about-check-failed", &[("details", error)])),
            (None, UpdateCheck::Idle) if source.is_none() => Some(t(cx, "about-no-updates")),
            (None, UpdateCheck::Idle) => None,
        };
        let can_install = matches!(self.update, Some(UpdateStatus::Available { .. } | UpdateStatus::Failed { .. }));
        let install_label = match &self.update {
            Some(
                UpdateStatus::Available { kind: InstallKind::Manual, .. }
                | UpdateStatus::Failed { kind: InstallKind::Manual, .. },
            ) => t(cx, "update-download"),
            _ => t(cx, "update-install"),
        };
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .id("about-version")
                    .role(Role::Paragraph)
                    .test_support()
                    .aria_label(t_args(cx, "about-version", &[("version", &version)]))
                    .child(t_args(cx, "about-version", &[("version", &version)])),
            )
            .children(status.map(|status| {
                div()
                    .id("update-check-status")
                    .role(Role::Status)
                    .test_support()
                    .aria_label(status.clone())
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(status)
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("check-updates")
                            .label(t(cx, "about-check"))
                            .loading(checking)
                            .disabled(source.is_none() || checking)
                            .on_click(cx.listener(|this, _, _, cx| this.check_for_updates(cx)))
                            .access_key(t(cx, "about-check"))
                            .available(source.is_some() && !checking),
                    )
                    .children(can_install.then(|| {
                        Button::new("about-install")
                            .primary()
                            .label(install_label.clone())
                            .on_click(cx.listener(|this, _, _, cx| this.install_update(cx)))
                            .access_key(install_label)
                    })),
            );
        let card = settings_card("about-settings", t(cx, "about-card"), Some(t(cx, "about-hint")), content, cx)
            .into_any_element();
        let log_card = Self::render_log_card(cx);
        settings_section("about-page", t(cx, "about-title"), None, vec![card, log_card], cx)
    }

    /// The log level and a way to the log files, to send along with a bug report.
    pub(super) fn render_log_card(cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let dir = logging::default_dir();
        let folder = t_args(cx, "log-folder", &[("path", &dir.display().to_string())]);
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                Checkbox::new("log-verbose")
                    .label(t(cx, "log-verbose"))
                    .checked(logging::verbose(cx))
                    .on_click(|checked, _, cx| {
                        let use_level = |_: &mut Window, cx: &mut App| logging::use_level(cx);
                        track::<LogSettings>(SharedString::from("log"), use_level, cx, |cx| {
                            logging::set_verbose(*checked, cx)
                        });
                    })
                    .access_key(t(cx, "log-verbose"))
                    .minor(),
            )
            .child(
                div()
                    .id("log-folder")
                    .role(Role::Paragraph)
                    .test_support()
                    .aria_label(folder.clone())
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(folder),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("log-export")
                            .label(t(cx, "log-export"))
                            .on_click(|_, _, cx| export_report(cx))
                            .access_key(t(cx, "log-export")),
                    )
                    .child(
                        Button::new("log-open-folder")
                            .label(t(cx, "log-open-folder"))
                            .on_click(move |_, _, cx| {
                                let opened = std::fs::create_dir_all(&dir).and_then(|()| open::that_detached(&dir));
                                if let Err(error) = opened {
                                    let text = t_args(cx, "log-open-failed", &[("details", &error.to_string())]);
                                    toast::error(text, cx);
                                }
                            })
                            .access_key(t(cx, "log-open-folder")),
                    ),
            );
        settings_card("log-settings", t(cx, "log-card"), Some(t(cx, "log-hint")), content, cx).into_any_element()
    }

    pub(super) fn render_appearance_page(cx: &mut Context<Self>) -> AnyElement {
        let current = theme::appearance(cx);
        let theme = cx.theme().clone();
        let options = theme::Appearance::ALL.map(|appearance| {
            let (icon, key, hint) = match appearance {
                theme::Appearance::System => (IconName::Monitor, "appearance-system", "appearance-system-hint"),
                theme::Appearance::Light => (IconName::Sun, "appearance-light", "appearance-light-hint"),
                theme::Appearance::Dark => (IconName::Moon, "appearance-dark", "appearance-dark-hint"),
            };
            let active = current == appearance;
            let id = SharedString::from(format!("appearance-option-{}", appearance.as_str()));
            let icon = Icon::new(icon).text_color(if active { theme.primary } else { theme.muted_foreground });
            choice(id, icon, key, hint, active, cx)
                .on_click(move |_, window, cx| {
                    let control = SharedString::from("appearance");
                    track::<theme::AppearanceSetting>(control, theme::refresh, cx, |cx| {
                        theme::set_appearance(appearance, window, cx)
                    });
                })
                .access_key(t(cx, key))
                .minor()
        });
        let card = settings_card(
            "appearance-settings",
            t(cx, "appearance-card"),
            Some(t(cx, "appearance-hint")),
            div().w_full().flex().gap_3().children(options),
            cx,
        );
        let current = text_size(cx);
        let medium = theme.font_size / current.scale();
        let sizes = TextSize::ALL.map(|size| {
            let (key, hint) = match size {
                TextSize::Small => ("text-size-small", "text-size-small-hint"),
                TextSize::Medium => ("text-size-medium", "text-size-medium-hint"),
                TextSize::Large => ("text-size-large", "text-size-large-hint"),
            };
            let active = current == size;
            // Each choice shows a sample as large as the text would be.
            let sample = div()
                .h(sized(24.))
                .flex()
                .items_center()
                .text_size(medium * size.scale())
                .text_color(if active { theme.primary } else { theme.muted_foreground })
                .child("Aa");
            choice(SharedString::from(format!("text-size-{}", size.as_str())), sample, key, hint, active, cx)
                .on_click(move |_, window, cx| {
                    let control = SharedString::from("text-size");
                    track::<TextSizeSetting>(control, theme::refresh, cx, |cx| set_text_size(size, window, cx));
                })
                .access_key(t(cx, key))
                .minor()
        });
        let title = t(cx, "text-size-card");
        let sizes = settings_card(
            "text-size-settings",
            title.clone(),
            Some(t(cx, "text-size-hint")),
            div()
                .id("text-size-options")
                .role(Role::RadioGroup)
                .test_support()
                .aria_label(title)
                .w_full()
                .flex()
                .gap_3()
                .children(sizes),
            cx,
        );
        let chosen = list_settings(cx).quick_actions;
        let actions = QuickAction::ALL.map(|action| {
            let id = SharedString::from(format!("quick-action-option-{}", action.as_str()));
            Checkbox::new(id.clone())
                .label(t(cx, action.label_key()))
                .checked(chosen.contains(action))
                .on_click(cx.listener(move |_, _, _, cx| {
                    track::<ListSettings>(id.clone(), show_again, cx, |cx| {
                        update_list_settings(cx, |settings| settings.quick_actions.toggle(action))
                    });
                    cx.notify();
                }))
                .access_key(t(cx, action.label_key()))
                .minor()
        });
        let quick = settings_card(
            "quick-actions-settings",
            t(cx, "quick-actions-card"),
            Some(t(cx, "quick-actions-hint")),
            div().flex().flex_col().gap_2().children(actions),
            cx,
        );
        let tinted = calendar_settings(cx).tinted_editor;
        let event_dialog = settings_card(
            "event-dialog-settings",
            t(cx, "event-dialog-card"),
            Some(t(cx, "event-dialog-hint")),
            Checkbox::new("event-dialog-tinted")
                .label(t(cx, "event-dialog-tinted"))
                .checked(tinted)
                .on_click(cx.listener(|_, _, _, cx| {
                    track::<CalendarSettings>(SharedString::from("event-dialog"), show_again, cx, |cx| {
                        update_calendar_settings(cx, |settings| settings.tinted_editor = !settings.tinted_editor)
                    });
                    cx.notify();
                }))
                .access_key(t(cx, "event-dialog-tinted"))
                .minor(),
            cx,
        );
        settings_section(
            "appearance-page",
            t(cx, "appearance-label"),
            None,
            vec![
                card.into_any_element(),
                sizes.into_any_element(),
                quick.into_any_element(),
                event_dialog.into_any_element(),
            ],
            cx,
        )
    }
}

/// One of a few choices next to each other: `mark` on top, then its name and
/// what it means.
fn choice(
    id: SharedString,
    mark: impl IntoElement,
    label: &'static str,
    hint: &'static str,
    active: bool,
    cx: &App,
) -> impl StatefulInteractiveElement + IntoElement {
    let theme = cx.theme();
    let label = t(cx, label);
    div()
        .id(id)
        .pressable(cx)
        .role(Role::RadioButton)
        .test_support()
        .aria_label(label.clone())
        .aria_selected(active)
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .cursor_pointer()
        .when(active, |el| el.border_color(theme.primary).bg(theme.accent))
        .when(!active, |el| el.border_color(theme.border).hover(|el| el.bg(theme.secondary)))
        .child(mark)
        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
        .child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, hint)))
}

/// An account in the settings menu: what it connects with and its name. A
/// click shows its pages or folds them away. Folded, it stands in for the
/// page that is open.
fn render_account_header<F: Fn(&ClickEvent, &mut Window, &mut App) + 'static>(
    account: &Account,
    unfolded: bool,
    shows_page: bool,
    unsaved: bool,
    on_click: F,
    cx: &App,
) -> impl MovableRow + use<F> {
    let theme = cx.theme();
    let (icon, kind) = connection_icon(account);
    let kind = t(cx, kind);
    let active = shows_page && !unfolded;
    let color = if active { theme.sidebar_accent_foreground } else { theme.muted_foreground };
    let details = SharedString::from(format!("{kind} · {}", account_label(account, cx)));
    let label = SharedString::from(format!("{}, {kind}", account.display_name));
    div()
        .id(SharedString::from(format!("settings-account-{}", account.id)))
        .pressable(cx)
        .role(Role::Button)
        .test_support()
        .aria_label(if unsaved { t_args(cx, "settings-nav-unsaved", &[("name", &label)]) } else { label })
        .aria_expanded(unfolded)
        .flex()
        .items_center()
        .gap_2()
        .h(sized(ACCOUNT_ROW))
        .px_2()
        .rounded(theme.radius)
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .when(active, |el| el.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground))
        .when(!active, |el| el.hover(|el| el.bg(theme.secondary)))
        .child(
            Icon::new(if unfolded { IconName::ChevronDown } else { IconName::ChevronRight }).small().text_color(color),
        )
        .child(icon.small().text_color(color))
        .child(div().flex_1().min_w_0().truncate().child(account.display_name.clone()))
        .children(unsaved.then(|| unsaved_dot(cx)))
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(details.clone()).build(window, cx))
        .on_click(on_click)
}

/// The mark for something that is not saved.
fn unsaved_dot(cx: &App) -> impl IntoElement + use<> {
    div().flex_none().size(sized(8.)).rounded_full().bg(cx.theme().warning)
}

/// The icon of a page in the menu, and the key of its name.
pub(super) fn page_name(page: AccountPage) -> (IconName, &'static str) {
    match page {
        AccountPage::Identities => (IconName::Signature, "settings-identities"),
        AccountPage::Connection => (IconName::SlidersHorizontal, "connection-title"),
        AccountPage::Security => (IconName::ShieldCheck, "security-title"),
        AccountPage::Vacation => (IconName::TreePalm, "vacation-title"),
        AccountPage::Filters => (IconName::Funnel, "filters-title"),
        AccountPage::Encryption => (IconName::Lock, "crypto-title"),
        AccountPage::Assistants => (IconName::Bot, "mcp-title"),
        AccountPage::Account => (IconName::UserCog, "settings-account"),
    }
}

/// The icon for how an account connects, and the key of its name.
fn connection_icon(account: &Account) -> (Icon, &'static str) {
    if account.is_shared() {
        return (Icon::new(IconName::Users), "connection-kind-shared");
    }
    match &account.server {
        Server::Jmap { .. } => (Icon::new(IconName::Zap), "connection-kind-jmap"),
        Server::Imap(_) if kastell_core::google::is_google(account) => {
            (Icon::default().path(crate::assets::GMAIL_ICON), "connection-kind-gmail")
        }
        Server::Imap(_) => (Icon::new(IconName::Inbox), "connection-kind-imap"),
        Server::Graph { .. } => (Icon::new(IconName::LayoutGrid), "connection-kind-exchange"),
        Server::Dav(_) => (Icon::new(IconName::CalendarDays), "connection-kind-dav"),
    }
}
