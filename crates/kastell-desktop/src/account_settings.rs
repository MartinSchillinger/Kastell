//! Settings of one account on one page: sender identities with their
//! signatures, the vacation reply and filters, what AI assistants may do
//! through MCP, and the account itself. What is on the server loads when its
//! section comes into view.
//! Also the card and page frames that every settings page uses.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement, Render, Role,
    SharedString, Styled, Subscription, Task, TestSupportExt, Window, div, prelude::*, relative,
};
use kastell_core::Error;
use kastell_core::account::{Account, AccountId, AuthMethod, EmailAddress};
use kastell_core::compose::parse_addresses;
use kastell_core::google::{self, GoogleOAuth};
use kastell_core::jmap::{Quota, StorageEncryption};
use kastell_core::mcp::Access;
use kastell_core::model::{Identity, format_addresses};
use kastell_core::receipt::ReceiptPolicy;
use kastell_core::richtext::Document;
use kastell_core::service::Kastell;

use crate::access_keys::AccessKeys as _;
use crate::connection_settings::{self, ConnectionView};
use crate::encryption_settings::EncryptionView;
use crate::i18n::{t, t_args};
use crate::mail_rules::{FiltersView, NotSaved, Status, VacationView, changed_elsewhere, load_failed, unsaved_label};
use crate::page_scroll::{FocusArea, NearView, PageEvent, PageScroll, part_sections};
use crate::rich_text::RichTextEditor;
use crate::security_settings::{AccountChanged, SecurityView, TwoFactor};
use crate::settings_change::{SettingChange, Undo, announce, with_account_settings, withdraw};
use crate::state::{AppState, CoreTask};
use crate::text_size::{SmallestText as _, sized};
use crate::toast;

#[derive(Debug, Clone)]
pub enum SettingsEvent {
    RemoveAccount(AccountId),
    /// The account was changed and saved, for example its sign-in.
    AccountChanged(Box<Account>),
    /// Something was not saved, and only its section says why.
    NotSaved(AccountPage, SharedString),
    /// The user scrolled to another section, or a button led there.
    Read(AccountPage),
}

/// The sections of an account's settings, as the settings menu lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountPage {
    /// Sender addresses and signatures.
    Identities,
    /// Protocol, servers, sign-in and how often to check.
    Connection,
    /// Kastell's sign-in, two-factor sign-in and app passwords.
    Security,
    /// The automatic reply while away.
    Vacation,
    /// Rules the server applies to incoming mail.
    Filters,
    /// OpenPGP keys for signed and encrypted mail.
    Encryption,
    /// What AI assistants may do through MCP.
    Assistants,
    /// Account details and removing the account.
    Account,
}

impl AccountPage {
    pub const ALL: [AccountPage; 8] = [
        AccountPage::Identities,
        AccountPage::Connection,
        AccountPage::Security,
        AccountPage::Vacation,
        AccountPage::Filters,
        AccountPage::Encryption,
        AccountPage::Assistants,
        AccountPage::Account,
    ];

    /// The pages an account has, by what it offers (see
    /// [`Account::features`]). Folders someone else shares are read and
    /// written as the user, so only a few settings apply to them.
    pub fn of(account: &Account) -> Vec<AccountPage> {
        if account.is_shared() {
            return vec![AccountPage::Assistants, AccountPage::Account];
        }
        if !account.has_mail() {
            return vec![AccountPage::Connection, AccountPage::Assistants, AccountPage::Account];
        }
        let features = account.features();
        Self::ALL
            .into_iter()
            .filter(|page| match page {
                AccountPage::Vacation => features.vacation,
                AccountPage::Filters => features.filters,
                _ => true,
            })
            .collect()
    }

    pub fn id(self) -> &'static str {
        match self {
            AccountPage::Identities => "identities",
            AccountPage::Connection => "connection",
            AccountPage::Security => "security",
            AccountPage::Vacation => "vacation",
            AccountPage::Filters => "filters",
            AccountPage::Encryption => "encryption",
            AccountPage::Assistants => "assistants",
            AccountPage::Account => "account",
        }
    }

    /// About how high the section gets once it is loaded, at the usual text
    /// size, so that little moves when it is.
    fn usual_height(self) -> f32 {
        match self {
            AccountPage::Identities => 470.,
            AccountPage::Security => 480.,
            AccountPage::Vacation => 560.,
            AccountPage::Filters => 280.,
            _ => 0.,
        }
    }
}

struct IdentityRow {
    identity: Identity,
    name: Entity<InputState>,
    /// Where answers go (`Reply-To`), as typed: addresses separated by commas.
    reply_to: Entity<InputState>,
    signature: Entity<RichTextEditor>,
    /// The form as it was filled or saved last.
    saved: IdentityForm,
    busy: bool,
    /// The server has another version than `identity` by now.
    conflict: bool,
}

/// What the form for a sender holds: name, reply-to address and signature.
type IdentityForm = (SharedString, SharedString, Document);

impl IdentityRow {
    fn form(&self, cx: &App) -> IdentityForm {
        let signature = self.signature.read(cx).document().clone();
        (self.name.read(cx).value(), self.reply_to.read(cx).value(), signature)
    }

    fn is_unsaved(&self, cx: &App) -> bool {
        self.saved != self.form(cx)
    }
}

pub struct AccountSettingsView {
    account: Account,
    /// The account's name as typed.
    name: Entity<InputState>,
    rows: Vec<IdentityRow>,
    identities: Asked,
    /// The server is creating a sender.
    adding: bool,
    /// Why a change of a sender was refused.
    error: Option<SharedString>,
    new_email: Entity<InputState>,
    confirm_remove: bool,
    mcp_access: Access,
    config_copied: bool,
    /// The section the user is at.
    page: AccountPage,
    scroll: PageScroll<AccountPage>,
    vacation: Option<(Entity<VacationView>, Subscription)>,
    filters: Option<(Entity<FiltersView>, Subscription)>,
    encryption: Option<(Entity<EncryptionView>, Subscription)>,
    security: Option<(Entity<SecurityView>, Subscription)>,
    connection: Option<(Entity<ConnectionView>, [Subscription; 2])>,
    /// The account's storage limits; `None` while loading or if the
    /// server has none to tell.
    quotas: Option<Vec<Quota>>,
    quotas_asked: Asked,
    _quotas: Task<()>,
    /// Whether the server encrypts stored mail, for the security section.
    storage_encryption: Option<StorageEncryption>,
    storage_asked: Asked,
    _storage: Task<()>,
    _identities: Task<()>,
    /// The sign-in to Google for calendars and contacts, while it runs or
    /// after it failed.
    google: GoogleSignIn,
    _rename: Subscription,
}

/// Where a question to the server stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Asked {
    /// Nobody looked at the answer yet.
    #[default]
    Not,
    Waiting,
    Answered,
    Failed(SharedString),
}

/// Where the sign-in to Google for calendars and contacts stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum GoogleSignIn {
    #[default]
    Idle,
    /// Waiting for the user in the browser, or for Google.
    Waiting,
    Failed(SharedString),
}

impl EventEmitter<SettingsEvent> for AccountSettingsView {}

impl AccountSettingsView {
    pub fn new(account: Account, page: AccountPage, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = SharedString::from(account.email.to_string());
        let new_email = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let default_name = SharedString::from(account.default_name());
        let current_name = account.display_name.clone();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(default_name).default_value(current_name));
        let rename = cx.subscribe_in(&name, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } | InputEvent::Blur = event {
                this.rename(window, cx);
            }
        });
        let mcp_access = cx.global::<AppState>().core.mcp_access(account.id);
        let mcp_access = toast::stored(mcp_access, cx).unwrap_or_default();
        let mut this = Self {
            account,
            name,
            rows: Vec::new(),
            identities: Asked::Not,
            adding: false,
            error: None,
            new_email,
            confirm_remove: false,
            mcp_access,
            config_copied: false,
            page,
            scroll: PageScroll::default(),
            vacation: None,
            filters: None,
            encryption: None,
            security: None,
            connection: None,
            quotas: None,
            quotas_asked: Asked::Not,
            _quotas: Task::ready(()),
            storage_encryption: None,
            storage_asked: Asked::Not,
            _storage: Task::ready(()),
            _identities: Task::ready(()),
            google: GoogleSignIn::Idle,
            _rename: rename,
        };
        this.scroll.go_to(page, false, cx);
        this.open_connection(window, cx);
        this.load_section(page, window, cx);
        this
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn page(&self) -> AccountPage {
        self.page
    }

    /// Saves the account's name as typed. If that fails, the user hears
    /// about it and the text stays.
    pub fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_renamed(cx) {
            return;
        }
        let (id, before) = (self.account.id, self.account.display_name.clone());
        let typed = self.name.read(cx).value();
        match cx.global::<AppState>().core.rename_account(id, &typed) {
            Ok(account) => {
                let after = account.display_name.clone();
                self.show_name(&after, window, cx);
                cx.emit(SettingsEvent::AccountChanged(Box::new(account)));
                if after != before {
                    let undo = Undo::with_core(
                        move |core| {
                            let (before, after) = (before.clone(), after.clone());
                            async move { core.undo_rename(id, &before, &after) }
                        },
                        move |account, window, cx| {
                            with_account_settings(id, cx, |view, cx| {
                                if !view.is_renamed(cx) {
                                    view.show_name(&account.display_name, window, cx);
                                }
                            });
                            crate::update_main_window(cx, |main, cx| main.account_changed(&account, cx));
                        },
                    );
                    announce(SettingChange::new(None, undo), cx);
                }
            }
            Err(error) => toast::failed("error-generic", &error, cx),
        }
        cx.notify();
    }

    /// Whether the typed name is not the saved one.
    fn is_renamed(&self, cx: &App) -> bool {
        self.name.read(cx).value() != self.account.display_name
    }

    fn show_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.account.display_name = name.to_owned();
        let name = SharedString::from(name.to_owned());
        self.name.update(cx, |input, cx| input.set_value(name, window, cx));
    }

    /// The account was changed, here or somewhere else.
    pub fn set_account(&mut self, account: &Account, cx: &mut Context<Self>) {
        self.account = account.clone();
        let account = || account.clone();
        if let Some((view, _)) = &self.vacation {
            view.update(cx, |view, _| view.set_account(account()));
        }
        if let Some((view, _)) = &self.filters {
            view.update(cx, |view, _| view.set_account(account()));
        }
        if let Some((view, _)) = &self.encryption {
            view.update(cx, |view, _| view.set_account(account()));
        }
        if let Some((view, _)) = &self.security {
            view.update(cx, |view, _| view.set_account(account()));
        }
        if let Some((view, _)) = &self.connection {
            view.update(cx, |view, cx| view.set_account(account(), cx));
        }
        cx.notify();
    }

    /// The pages with something typed or chosen that is not saved.
    pub fn unsaved(&self, cx: &App) -> Vec<AccountPage> {
        AccountPage::ALL.into_iter().filter(|page| self.is_unsaved(*page, cx)).collect()
    }

    fn is_unsaved(&self, page: AccountPage, cx: &App) -> bool {
        match page {
            AccountPage::Identities => {
                !self.new_email.read(cx).value().trim().is_empty() || self.rows.iter().any(|row| row.is_unsaved(cx))
            }
            AccountPage::Connection => self.connection.as_ref().is_some_and(|(view, _)| view.read(cx).is_unsaved(cx)),
            AccountPage::Vacation => self.vacation.as_ref().is_some_and(|(view, _)| view.read(cx).is_unsaved(cx)),
            AccountPage::Filters => self.filters.as_ref().is_some_and(|(view, _)| view.read(cx).is_unsaved(cx)),
            AccountPage::Account => self.is_renamed(cx),
            AccountPage::Security | AccountPage::Encryption | AccountPage::Assistants => false,
        }
    }

    /// The user goes to another account or leaves the settings. What they
    /// typed stays here, but no password.
    pub fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rename(window, cx);
        if let Some((view, _)) = &self.connection {
            view.update(cx, |view, cx| view.forget_passwords(window, cx));
        }
        if let Some((view, _)) = &self.security {
            view.update(cx, |view, cx| view.forget_passwords(window, cx));
        }
        if let Some((view, _)) = &self.encryption {
            view.update(cx, |view, cx| view.forget_passwords(window, cx));
        }
    }

    /// The user comes back: everything is read again, except where something
    /// is not saved or still under way.
    pub fn come_back(&mut self, page: AccountPage, window: &mut Window, cx: &mut Context<Self>) {
        self.load_again(window, cx);
        let access = cx.global::<AppState>().core.mcp_access(self.account.id);
        if let Some(access) = toast::stored(access, cx) {
            self.mcp_access = access;
        }
        self.google = match &self.google {
            GoogleSignIn::Waiting => GoogleSignIn::Waiting,
            _ => GoogleSignIn::Idle,
        };
        self.config_copied = false;
        self.confirm_remove = false;
        self.page = page;
        self.scroll.go_to(page, false, cx);
        self.load_section(page, window, cx);
        cx.notify();
    }

    fn load_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = self.unsaved(cx);
        let keeps = |page| unsaved.contains(&page);
        self.vacation.take_if(|(view, _)| !keeps(AccountPage::Vacation) && *view.read(cx).status() != Status::Saving);
        self.filters.take_if(|(view, _)| !keeps(AccountPage::Filters) && *view.read(cx).status() != Status::Saving);
        self.encryption.take_if(|(view, _)| !view.read(cx).is_busy() && !view.read(cx).is_storage_busy());
        self.security.take_if(|(view, _)| view.read(cx).is_idle());
        self.connection.take_if(|(view, _)| {
            !keeps(AccountPage::Connection) && *view.read(cx).status() != connection_settings::Status::Checking
        });
        if !keeps(AccountPage::Identities) && !self.is_busy() {
            self.error = None;
            self.identities = Asked::Not;
        }
        self.quotas_asked = Asked::Not;
        self.storage_asked = Asked::Not;
        self.open_connection(window, cx);
        self.scroll.look_again();
    }

    /// Leads to a section of the page.
    pub fn set_page(&mut self, page: AccountPage, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.scroll.go_to(page, true, cx);
        self.confirm_remove = false;
        self.load_section(page, window, cx);
        cx.notify();
    }

    /// The keyboard goes on in a section, at its first control.
    pub fn focus_section(&self, page: AccountPage, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.scroll.focus_handle(page, cx);
        window.focus(&handle, cx);
    }

    /// Whether some of the section is on screen.
    pub fn is_in_view(&self, page: AccountPage) -> bool {
        self.scroll.is_in_view(page)
    }

    fn scrolled(&mut self, event: PageEvent<AccountPage>, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            PageEvent::Read(page) => {
                self.page = page;
                cx.emit(SettingsEvent::Read(page));
            }
            PageEvent::InView(pages) => {
                for page in pages {
                    self.load_section(page, window, cx);
                }
            }
        }
        cx.notify();
    }

    /// Loads what a section shows, unless that happened already.
    fn load_section(&mut self, page: AccountPage, window: &mut Window, cx: &mut Context<Self>) {
        let account = self.account.clone();
        match page {
            AccountPage::Identities if self.identities == Asked::Not => self.load(window, cx),
            AccountPage::Account if self.quotas_asked == Asked::Not => self.load_quotas(window, cx),
            AccountPage::Vacation if self.vacation.is_none() => {
                let view = cx.new(|cx| VacationView::new(account, window, cx));
                self.vacation = Some((view.clone(), Self::on_not_saved(&view, page, cx)));
            }
            AccountPage::Filters if self.filters.is_none() => {
                let view = cx.new(|cx| FiltersView::new(account, window, cx));
                self.filters = Some((view.clone(), Self::on_not_saved(&view, page, cx)));
            }
            AccountPage::Encryption if self.encryption.is_none() => {
                let view = cx.new(|cx| EncryptionView::new(account, window, cx));
                self.encryption = Some((view.clone(), Self::on_not_saved(&view, page, cx)));
            }
            AccountPage::Security if self.security.is_none() => {
                let view = cx.new(|cx| SecurityView::new(account, window, cx));
                let subscription = cx.subscribe(&view, |this, _, AccountChanged(account), cx| {
                    this.set_account(account, cx);
                    cx.emit(SettingsEvent::AccountChanged(Box::new(account.clone())));
                });
                self.security = Some((view, subscription));
            }
            _ => {}
        }
        if page == AccountPage::Security && self.storage_asked == Asked::Not {
            self.load_storage_encryption(window, cx);
        }
    }

    /// The servers are known on this device.
    fn open_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connection.is_some() {
            return;
        }
        let account = self.account.clone();
        let view = cx.new(|cx| ConnectionView::new(account, window, cx));
        let changed = cx.subscribe_in(&view, window, |this, _, AccountChanged(account), window, cx| {
            let switched = std::mem::discriminant(&account.server) != std::mem::discriminant(&this.account.server);
            this.set_account(account, cx);
            if switched {
                this.protocol_switched(window, cx);
            }
            cx.emit(SettingsEvent::AccountChanged(Box::new(account.clone())));
        });
        self.connection = Some((view.clone(), [changed, Self::on_not_saved(&view, AccountPage::Connection, cx)]));
    }

    fn on_not_saved<V: EventEmitter<NotSaved>>(
        view: &Entity<V>,
        page: AccountPage,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe(view, move |_, _, NotSaved(why), cx| cx.emit(SettingsEvent::NotSaved(page, why.clone())))
    }

    /// The account moved to another protocol: the sections ask the new server.
    /// Something that is not saved stays; the server refuses it if it no
    /// longer fits.
    fn protocol_switched(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quotas = None;
        self.storage_encryption = None;
        // What the old server still answers no longer counts.
        for task in [&mut self._quotas, &mut self._storage] {
            *task = Task::ready(());
        }
        if !self.is_unsaved(AccountPage::Identities, cx) {
            self.rows.clear();
            self.identities = Asked::Not;
            self._identities = Task::ready(());
        }
        self.load_again(window, cx);
        cx.notify();
    }

    pub fn connection_view(&self) -> Option<&Entity<ConnectionView>> {
        self.connection.as_ref().map(|(view, _)| view)
    }

    pub fn security_view(&self) -> Option<&Entity<SecurityView>> {
        self.security.as_ref().map(|(view, _)| view)
    }

    pub fn vacation_view(&self) -> Option<&Entity<VacationView>> {
        self.vacation.as_ref().map(|(view, _)| view)
    }

    pub fn filters_view(&self) -> Option<&Entity<FiltersView>> {
        self.filters.as_ref().map(|(view, _)| view)
    }

    pub fn encryption_view(&self) -> Option<&Entity<EncryptionView>> {
        self.encryption.as_ref().map(|(view, _)| view)
    }

    pub fn identities(&self) -> Vec<&Identity> {
        self.rows.iter().map(|r| &r.identity).collect()
    }

    pub fn mcp_access(&self) -> Access {
        self.mcp_access
    }

    /// Changes what assistants may do with this account. Takes effect at
    /// once, also for a running MCP server.
    pub fn set_mcp_access(&mut self, access: Access, cx: &mut Context<Self>) {
        let (account, before) = (self.account.id, self.mcp_access);
        if access == before {
            return;
        }
        match cx.global::<AppState>().core.set_mcp_access(account, access) {
            Ok(()) => {
                self.mcp_access = access;
                let control = SharedString::from(format!("mcp-access-{account}"));
                announce(SettingChange::new(control, Undo::Access { account, before, after: access }), cx);
            }
            Err(error) => {
                withdraw(cx);
                toast::failed("error-generic", &error, cx);
            }
        }
        cx.notify();
    }

    /// Shows what assistants may do since a change was taken back.
    pub fn show_mcp_access(&mut self, access: Access, cx: &mut Context<Self>) {
        self.mcp_access = access;
        cx.notify();
    }

    /// Changes what happens when a message asks for a read receipt.
    pub fn set_receipts(&mut self, receipts: ReceiptPolicy, cx: &mut Context<Self>) {
        let (id, before) = (self.account.id, self.account.receipts);
        if receipts == before {
            return;
        }
        let core = cx.global::<AppState>().core.clone();
        match core.set_receipts(id, receipts, before) {
            Ok(account) => {
                self.account = account.clone();
                cx.emit(SettingsEvent::AccountChanged(Box::new(account)));
                let control = SharedString::from(format!("receipts-{id}"));
                announce(SettingChange::new(control, Undo::Receipts { account: id, before, after: receipts }), cx);
            }
            Err(error) => {
                withdraw(cx);
                toast::failed("error-generic", &error, cx);
                // Show what another Kastell saved meanwhile.
                let accounts = toast::stored(core.accounts(), cx).unwrap_or_default();
                if let Some(account) = accounts.into_iter().find(|account| account.id == id) {
                    self.account = account.clone();
                    cx.emit(SettingsEvent::AccountChanged(Box::new(account)));
                }
            }
        }
        cx.notify();
    }

    /// Whether to send read receipts; `None` for accounts without own mail.
    fn render_receipts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.account.features().receipts {
            return None;
        }
        let chosen = self.account.receipts;
        let options = ReceiptPolicy::ALL.map(|policy| {
            let key = format!("receipts-{}", policy.as_str());
            Button::new(SharedString::from(key.clone()))
                .label(t(cx, &key))
                .tooltip(t(cx, &format!("{key}-hint")))
                .toggled(chosen == policy)
                .when(chosen == policy, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| this.set_receipts(policy, cx)))
                .access_key(t(cx, &key))
        });
        let description = t(cx, &format!("receipts-{}-hint", chosen.as_str()));
        let content = div().flex().flex_col().gap_3().child(div().flex().flex_wrap().gap_2().children(options)).child(
            div()
                .id("receipts-description")
                .test_support()
                .role(Role::Paragraph)
                .aria_label(description.clone())
                .text_sm()
                .child(description),
        );
        let intro = Some(t(cx, "receipts-intro"));
        Some(settings_card("account-receipts", t(cx, "receipts-title"), intro, content, cx).into_any_element())
    }

    fn render_mcp(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, muted, code_bg) = (theme.border, theme.muted_foreground, theme.muted);
        let options = Access::ALL.map(|access| {
            let key = format!("mcp-access-{}", access.as_str());
            Button::new(SharedString::from(key.clone()))
                .label(t(cx, &key))
                .tooltip(t(cx, &format!("{key}-hint")))
                .toggled(self.mcp_access == access)
                .when(self.mcp_access == access, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| this.set_mcp_access(access, cx)))
                .access_key(t(cx, &key))
        });
        let description = t(cx, &format!("mcp-access-{}-hint", self.mcp_access.as_str()));
        let setup = (self.mcp_access != Access::Off).then(|| {
            let config = mcp_config();
            let copied = self.config_copied.then(|| div().text_sm().text_color(muted).child(t(cx, "mcp-copied")));
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().text_color(muted).child(t(cx, "mcp-setup-hint")))
                .child(
                    div()
                        .id("mcp-config")
                        .test_support()
                        .role(Role::Code)
                        .aria_label(SharedString::from(config.clone()))
                        .p_2()
                        .rounded_md()
                        .bg(code_bg)
                        .font_family("monospace")
                        .text_sm()
                        .child(config.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("mcp-copy-config")
                                .label(t(cx, "mcp-copy"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(config.clone()));
                                    this.config_copied = true;
                                    cx.notify();
                                }))
                                .access_key(t(cx, "mcp-copy")),
                        )
                        .children(copied),
                )
        });
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().flex().gap_2().children(options))
            .child(
                div()
                    .id("mcp-access-description")
                    .test_support()
                    .role(Role::Paragraph)
                    .aria_label(description.clone())
                    .text_sm()
                    .child(description),
            )
            .children(setup.map(|setup| div().pt_4().border_t_1().border_color(border).child(setup)));
        settings_card("mcp-settings", t(cx, "mcp-card"), Some(t(cx, "mcp-intro")), content, cx).into_any_element()
    }

    /// Signs in to Google in the browser for the account's calendars and
    /// contacts.
    pub fn connect_google(&mut self, cx: &mut Context<Self>) {
        let Some(google) = GoogleOAuth::configured() else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        self.google = GoogleSignIn::Waiting;
        cx.notify();
        let task = state.run_try(async move {
            core.connect_google_dav(&account, &google, |url| {
                if let Err(error) = open::that_detached(url.as_str()) {
                    tracing::warn!(%error, "could not open the browser");
                }
            })
            .await
        });
        self.await_google(task, cx);
    }

    /// Ends the sign-in to Google; the account's calendars and contacts
    /// leave Kastell.
    pub fn disconnect_google(&mut self, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        self.google = GoogleSignIn::Waiting;
        cx.notify();
        let task = state.run_try(async move { core.disconnect_dav(&account).await });
        self.await_google(task, cx);
    }

    fn await_google(
        &mut self,
        task: impl std::future::Future<Output = kastell_core::Result<Account>> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(account) => {
                        this.google = GoogleSignIn::Idle;
                        this.set_account(&account, cx);
                        cx.emit(SettingsEvent::AccountChanged(Box::new(account)));
                        announce(SettingChange::for_good(), cx);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Google sign-in for calendars and contacts failed");
                        let error = toast::error_text(&error, cx);
                        cx.emit(SettingsEvent::NotSaved(AccountPage::Account, error.clone()));
                        this.google = GoogleSignIn::Failed(error);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The card for Google's calendars and contacts, for accounts whose
    /// mail is at Google.
    fn render_google(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !google::is_google(&self.account) {
            return None;
        }
        let theme = cx.theme().clone();
        let connected = self.account.dav.is_some();
        let status = match (&self.google, connected) {
            (GoogleSignIn::Waiting, _) => t(cx, "google-dav-waiting"),
            (_, true) => t(cx, "google-dav-connected"),
            (_, false) if GoogleOAuth::configured().is_none() => t(cx, "google-dav-unavailable"),
            (_, false) => t(cx, "google-dav-not-connected"),
        };
        let button = if connected {
            Button::new("google-dav-disconnect")
                .outline()
                .label(t(cx, "google-dav-disconnect"))
                .disabled(self.google == GoogleSignIn::Waiting)
                .on_click(cx.listener(|this, _, _, cx| this.disconnect_google(cx)))
                .access_key(t(cx, "google-dav-disconnect"))
                .available(self.google != GoogleSignIn::Waiting)
        } else {
            Button::new("google-dav-connect")
                .primary()
                .label(t(cx, "google-dav-connect"))
                .disabled(self.google == GoogleSignIn::Waiting || GoogleOAuth::configured().is_none())
                .on_click(cx.listener(|this, _, _, cx| this.connect_google(cx)))
                .access_key(t(cx, "google-dav-connect"))
                .available(self.google != GoogleSignIn::Waiting && GoogleOAuth::configured().is_some())
        };
        let error = match &self.google {
            GoogleSignIn::Failed(text) => Some(
                div()
                    .id("google-dav-error")
                    .role(Role::Alert)
                    .test_support()
                    .aria_label(text.clone())
                    .text_sm()
                    .text_color(theme.danger)
                    .child(text.clone()),
            ),
            _ => None,
        };
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .id("google-dav-status")
                            .test_support()
                            .aria_label(status.clone())
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(status),
                    )
                    .child(button),
            )
            .children(error);
        Some(
            settings_card("google-dav", t(cx, "google-dav-title"), Some(t(cx, "google-dav-description")), content, cx)
                .into_any_element(),
        )
    }

    pub fn is_busy(&self) -> bool {
        self.adding || self.identities == Asked::Waiting || self.rows.iter().any(|r| r.busy)
    }

    /// Asks for the senders. An answer to an earlier question no longer counts.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.identities = Asked::Waiting;
        cx.notify();
        let state = cx.global::<AppState>().clone();
        let (core, account) = (state.core.clone(), self.account.clone());
        let task = state.run_try(async move { core.identities(&account).await });
        self._identities = cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.identities = Asked::Answered;
                match result {
                    // The user began to type while they were read again.
                    Ok(_) if this.rows.iter().any(|row| row.busy || row.is_unsaved(cx)) => {}
                    Ok(identities) => {
                        this.rows = identities.into_iter().map(|i| Self::row(i, window, cx)).collect();
                    }
                    Err(error) => this.identities = Asked::Failed(toast::load_failed(&error, cx)),
                }
                cx.notify();
            })
            .ok(); // other settings are shown
        });
    }

    pub fn storage_encryption(&self) -> Option<&StorageEncryption> {
        self.storage_encryption.as_ref()
    }

    fn load_storage_encryption(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.storage_asked = Asked::Waiting;
        cx.notify();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run_try(async move { core.storage_encryption(&account).await });
        self._storage = cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.storage_asked = Asked::Answered;
                match result {
                    Ok(storage) => this.storage_encryption = Some(storage),
                    // Only JMAP servers can do it.
                    Err(Error::MissingCapability(_)) => this.storage_encryption = None,
                    Err(error) => this.storage_asked = Asked::Failed(toast::load_failed(&error, cx)),
                }
                cx.notify();
            })
            .ok();
        });
    }

    /// In the security section: whether the server encrypts stored mail, with
    /// a way to the card that sets it up.
    fn render_storage_encryption_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Asked::Failed(error) = &self.storage_asked {
            let retry = Button::new("security-storage-retry")
                .on_click(cx.listener(|this, _, window, cx| this.load_storage_encryption(window, cx)));
            let content = load_failed("security-storage-error", Some(error), retry, cx);
            let card = settings_card("security-storage", t(cx, "storage-encryption-card"), None, content, cx);
            return Some(card.into_any_element());
        }
        let theme = cx.theme().clone();
        let (key, icon, color) = match self.storage_encryption.as_ref()? {
            StorageEncryption::Unsupported => return None,
            StorageEncryption::Enabled { .. } => ("security-storage-on", IconName::Lock, theme.success),
            StorageEncryption::Disabled => ("security-storage-off", IconName::LockOpen, theme.muted_foreground),
            StorageEncryption::TurnedOff => ("security-storage-turned-off", IconName::TriangleAlert, theme.danger),
        };
        let text = t(cx, key);
        let content = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(
                div()
                    .id("security-storage-status")
                    .role(Role::Status)
                    .test_support()
                    .aria_label(text.clone())
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(Icon::new(icon).text_color(color))
                    .child(text),
            )
            .child(
                Button::new("security-storage-open")
                    .label(t(cx, "security-storage-open"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_page(AccountPage::Encryption, window, cx);
                        this.focus_section(AccountPage::Encryption, window, cx);
                        cx.emit(SettingsEvent::Read(AccountPage::Encryption));
                    }))
                    .access_key(t(cx, "security-storage-open")),
            );
        Some(settings_card("security-storage", t(cx, "storage-encryption-card"), None, content, cx).into_any_element())
    }

    pub fn quotas(&self) -> Option<&[Quota]> {
        self.quotas.as_deref()
    }

    /// Asks the server how much space the account uses.
    fn load_quotas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quotas_asked = Asked::Waiting;
        cx.notify();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run_try(async move { core.quotas(&account).await });
        self._quotas = cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.quotas_asked = Asked::Answered;
                match result {
                    Ok(quotas) => this.quotas = quotas,
                    Err(error) => this.quotas_asked = Asked::Failed(toast::load_failed(&error, cx)),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn row(identity: Identity, window: &mut Window, cx: &mut Context<Self>) -> IdentityRow {
        let name = identity.name.clone();
        let index = SharedString::from(format!("identity-signature-text-{}", identity.id));
        let html = identity.html_signature.clone().filter(|h| !h.trim().is_empty());
        let text = identity.text_signature.clone().unwrap_or_default();
        let reply_to = format_addresses(identity.reply_to.as_deref().unwrap_or_default());
        let signature = cx.new(|cx| {
            let mut editor = RichTextEditor::new(index, "settings-signature", window, cx).on_page();
            match &html {
                Some(html) => editor.set_html(html, cx),
                None => editor.set_text(&text, cx),
            }
            editor
        });
        IdentityRow {
            saved: (name.clone().into(), reply_to.clone().into(), signature.read(cx).document().clone()),
            name: cx.new(|cx| InputState::new(window, cx).default_value(name)),
            reply_to: cx.new(|cx| InputState::new(window, cx).default_value(reply_to)),
            signature,
            identity,
            busy: false,
            conflict: false,
        }
    }

    /// Saves name, reply-to address and signature of the identity in row `index`.
    pub fn save(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else { return };
        let mut identity = row.identity.clone();
        identity.name = row.name.read(cx).value().trim().to_owned();
        let reply_to = row.reply_to.read(cx).value().trim().to_owned();
        identity.reply_to = if reply_to.is_empty() {
            None
        } else {
            match parse_addresses(&reply_to) {
                Ok(addresses) => Some(addresses),
                Err(_) => {
                    self.error = Some(t(cx, "error-invalid-email"));
                    cx.notify();
                    return;
                }
            }
        };
        let Some(row) = self.rows.get_mut(index) else { return };
        // An untouched signature stays as it is: the editor cannot show
        // everything an HTML signature from elsewhere may hold.
        let signature = row.signature.read(cx);
        if signature.is_dirty() {
            identity.text_signature = Some(signature.text());
            identity.html_signature = (!signature.is_plain()).then(|| signature.html());
        }
        let form = row.form(cx);
        row.busy = true;
        row.conflict = false;
        self.error = None;
        let seen = row.identity.clone();
        let before = seen.clone();
        let id = seen.id.clone();
        let account = self.account.clone();
        cx.core_task(
            move |core| async move { core.update_identity(&account, &identity, &seen).await },
            move |this, result, cx| {
                if let Some(row) = this.rows.iter_mut().find(|r| r.identity.id == id) {
                    row.busy = false;
                    row.conflict = matches!(result, Err(Error::ChangedElsewhere));
                    match result {
                        Err(Error::ChangedElsewhere) => {
                            let why = t(cx, "rules-changed-elsewhere");
                            cx.emit(SettingsEvent::NotSaved(AccountPage::Identities, why));
                        }
                        Ok(identity) => {
                            row.identity = identity.clone();
                            row.saved = form;
                            announce(SettingChange::new(None, this.undo_identity(before, identity)), cx);
                        }
                        Err(error) => toast::failed("error-generic", &error, cx),
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn undo_identity(&self, before: Identity, after: Identity) -> Undo {
        let account = self.account.clone();
        let id = account.id;
        Undo::with_core(
            move |core| {
                let (account, before, after) = (account.clone(), before.clone(), after.clone());
                async move { core.undo_identity(&account, &before, &after).await }
            },
            move |identity: Identity, window, cx| {
                with_account_settings(id, cx, |view, cx| {
                    let Some(row) = view.rows.iter_mut().find(|row| row.identity.id == identity.id) else { return };
                    if row.is_unsaved(cx) {
                        // What the user typed since stays.
                        row.identity = identity;
                        row.conflict = false;
                    } else {
                        *row = Self::row(identity, window, cx);
                    }
                    cx.notify();
                });
            },
        )
    }

    /// Shows the server's version of the identity in row `index` instead of
    /// what the user typed.
    fn load_current(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(index) else { return };
        row.busy = true;
        let id = row.identity.id.clone();
        let account = self.account.clone();
        cx.core_task_in(
            window,
            move |core| async move { core.identities(&account).await },
            move |this, result, window, cx| {
                let Some(index) = this.rows.iter().position(|r| r.identity.id == id) else { return };
                match result.map(|identities| identities.into_iter().find(|i| i.id == id)) {
                    Ok(Some(identity)) => this.rows[index] = Self::row(identity, window, cx),
                    // Deleted on the other device.
                    Ok(None) => drop(this.rows.remove(index)),
                    Err(error) => {
                        this.rows[index].busy = false;
                        toast::failed("error-generic", &error, cx);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Adds a sender address. The server decides which addresses are allowed.
    pub fn add_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.new_email.read(cx).value().trim().to_owned();
        let Ok(email) = EmailAddress::parse(&input) else {
            self.error = Some(t(cx, "error-invalid-email"));
            cx.notify();
            return;
        };
        let identity = Identity {
            id: String::new(),
            name: self.rows.first().map(|r| r.identity.name.clone()).unwrap_or_default(),
            email: email.to_string(),
            reply_to: None,
            bcc: None,
            text_signature: None,
            html_signature: None,
            may_delete: true,
        };
        self.adding = true;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run_try(async move { core.create_identity(&account, &identity).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.adding = false;
                match result {
                    Ok(identity) => {
                        this.rows.push(Self::row(identity, window, cx));
                        this.new_email.update(cx, |state, cx| state.set_value("", window, cx));
                        this.error = None;
                        announce(SettingChange::for_good(), cx);
                    }
                    Err(error) => toast::failed("error-generic", &error, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Deletes a sender at once; "Undo" creates it again.
    pub fn delete_identity(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(index) else { return };
        row.busy = true;
        row.conflict = false;
        let deleted = row.identity.clone();
        let (id, account) = (deleted.id.clone(), self.account.clone());
        let work = {
            let (deleted, account) = (deleted.clone(), account.clone());
            move |core: Arc<Kastell>| async move { core.delete_identity(&account, &deleted).await }
        };
        cx.core_task(work, move |this, result, cx| {
            match result {
                Ok(()) => {
                    this.rows.retain(|row| row.identity.id != id);
                    let change = SettingChange::new(None, Self::undo_delete(account, deleted, index));
                    announce(change.saying("settings-identity-deleted", cx), cx);
                }
                Err(error) => {
                    let conflict = matches!(error, Error::ChangedElsewhere);
                    if let Some(row) = this.rows.iter_mut().find(|row| row.identity.id == id) {
                        row.busy = false;
                        row.conflict = conflict;
                    }
                    if conflict {
                        let why = t(cx, "rules-changed-elsewhere");
                        cx.emit(SettingsEvent::NotSaved(AccountPage::Identities, why));
                    } else {
                        toast::failed("error-generic", &error, cx);
                    }
                }
            }
            cx.notify();
        });
        cx.notify();
    }

    fn undo_delete(account: Account, deleted: Identity, index: usize) -> Undo {
        let id = account.id;
        Undo::with_core(
            move |core| {
                let (account, deleted) = (account.clone(), deleted.clone());
                async move { core.undo_delete_identity(&account, &deleted).await }
            },
            move |identity: Identity, window, cx| {
                with_account_settings(id, cx, |view, cx| {
                    // The list may have been read again meanwhile.
                    if view.rows.iter().all(|row| row.identity.id != identity.id) {
                        let row = Self::row(identity, window, cx);
                        view.rows.insert(index.min(view.rows.len()), row);
                        cx.notify();
                    }
                });
            },
        )
    }

    fn render_row(&self, index: usize, row: &IdentityRow, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, row_bg, theme_radius) = (theme.muted_foreground, theme.sidebar, theme.radius_lg);
        let name_label = t(cx, "settings-name");
        let reply_to_label = t(cx, "settings-reply-to");
        // Ten senders would be slow to scroll otherwise.
        let editor = row.signature.clone();
        let has_keyboard = move |window: &Window, cx: &App| editor.read(cx).has_keyboard(window, cx);
        let signature = NearView::new(has_keyboard, row.signature.clone());
        let unsaved = row.is_unsaved(cx) && !row.busy;
        let hint = unsaved_label(SharedString::from(format!("identity-unsaved-{index}")), unsaved, cx);
        let conflict = row.conflict.then(|| {
            let load = Button::new(SharedString::from(format!("identity-load-current-{index}")))
                .disabled(row.busy)
                .on_click(cx.listener(move |this, _, window, cx| this.load_current(index, window, cx)));
            changed_elsewhere(SharedString::from(format!("identity-changed-{index}")), load, cx)
        });
        let delete = row.identity.may_delete.then(|| {
            Button::new(SharedString::from(format!("identity-delete-{index}")))
                .ghost()
                .label(t(cx, "settings-delete-identity"))
                .disabled(row.busy || self.rows.len() < 2)
                .on_click(cx.listener(move |this, _, _, cx| this.delete_identity(index, cx)))
                .access_key(t(cx, "settings-delete-identity"))
                .minor()
                .available(!row.busy && self.rows.len() > 1)
        });
        div()
            .id(SharedString::from(format!("identity-{index}")))
            .role(Role::Group)
            .test_support()
            .aria_label(SharedString::from(row.identity.email.clone()))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(theme_radius)
            .bg(row_bg)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(row.identity.email.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(sized(100.)).flex_none().text_sm().text_color(muted).child(name_label.clone()))
                    .child(
                        div().flex_1().child(
                            Input::new(&row.name)
                                .id(SharedString::from(format!("identity-name-{index}")))
                                .aria_label(name_label.clone())
                                .access_field(name_label),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(sized(100.)).flex_none().text_sm().text_color(muted).child(reply_to_label.clone()))
                    .child(
                        div().flex_1().child(
                            Input::new(&row.reply_to)
                                .id(SharedString::from(format!("identity-reply-to-{index}")))
                                .aria_label(reply_to_label.clone())
                                .access_field(reply_to_label),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div().w(sized(100.)).flex_none().text_sm().text_color(muted).child(t(cx, "settings-signature")),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("identity-signature-{index}")))
                            .test_support()
                            .role(Role::Group)
                            .flex_1()
                            .h(sized(170.))
                            .p_2()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().input)
                            .child(signature),
                    ),
            )
            .children(conflict)
            .child(
                div().flex().items_center().justify_end().gap_2().children(hint).children(delete).child(
                    Button::new(SharedString::from(format!("identity-save-{index}")))
                        .primary()
                        .label(t(cx, "settings-save"))
                        .disabled(!unsaved)
                        .on_click(cx.listener(move |this, _, _, cx| this.save(index, cx)))
                        .access_key(t(cx, "settings-save"))
                        .available(unsaved),
                ),
            )
            .into_any_element()
    }
}

/// A titled card on a settings page: a heading, a short explanation and
/// the controls, separated from the next card by space and a border.
pub fn settings_card(
    id: &'static str,
    title: SharedString,
    description: Option<SharedString>,
    content: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let card = div()
        .id(id)
        .role(Role::Group)
        .test_support()
        .aria_label(title.clone())
        .flex()
        .flex_col()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px_5()
                .py_4()
                .border_b_1()
                .border_color(theme.border)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .children(description.map(|d| div().text_sm().text_color(theme.muted_foreground).child(d))),
        )
        .child(div().flex().flex_col().gap_4().p_5().child(content));
    FocusArea::new(SharedString::from(format!("{id}-area")), card)
}

/// A part of the settings under a heading of its own.
pub fn settings_section(
    id: &'static str,
    title: SharedString,
    subtitle: Option<SharedString>,
    cards: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(id)
        .role(Role::Group)
        .test_support()
        .aria_label(title.clone())
        .w_full()
        .flex()
        .flex_col()
        .gap_6()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .id("heading")
                        .role(Role::Heading)
                        .aria_level(1)
                        .aria_label(title.clone())
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .child(title),
                )
                .children(subtitle.map(|s| div().text_color(theme.muted_foreground).child(s))),
        )
        .children(cards)
        .into_any_element()
}

/// A settings page with a single section, scrolled to where `scroll` says.
pub fn settings_page(
    scroll: &PageScroll<()>,
    id: &'static str,
    label: SharedString,
    title: SharedString,
    subtitle: Option<SharedString>,
    cards: Vec<AnyElement>,
    cx: &mut App,
) -> AnyElement {
    let section = settings_section("settings-section", title, subtitle, cards, cx);
    let section = part_sections(true, section, cx);
    scroll.render(id, label, None, vec![((), section)], |_, _, _| {}, cx)
}

impl AccountSettingsView {
    fn render_identities(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let rows: Vec<AnyElement> = (0..self.rows.len()).map(|i| self.render_row(i, &self.rows[i], cx)).collect();
        let loading = (matches!(self.identities, Asked::Not | Asked::Waiting) && self.rows.is_empty())
            .then(|| div().text_sm().text_color(theme.muted_foreground).child(t(cx, "compose-loading")));
        let add = div()
            .flex()
            .items_center()
            .gap_2()
            .pt_4()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div().flex_1().child(
                    Input::new(&self.new_email)
                        .id("new-identity-email")
                        .aria_label(t(cx, "settings-new-identity"))
                        .access_field(t(cx, "settings-new-identity")),
                ),
            )
            .child(
                Button::new("add-identity")
                    .icon(Icon::new(IconName::Plus))
                    .label(t(cx, "settings-add-identity"))
                    .disabled(self.adding)
                    .on_click(cx.listener(|this, _, window, cx| this.add_identity(window, cx)))
                    .access_key(t(cx, "settings-add-identity"))
                    .available(!self.adding),
            );
        let error = self.error.clone().map(|text| {
            div()
                .id("settings-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(theme.danger)
                .child(text)
        });
        // Without the server's senders there is nothing to add to.
        let failed = match &self.identities {
            Asked::Failed(why) => {
                let retry =
                    Button::new("identities-retry").on_click(cx.listener(|this, _, window, cx| this.load(window, cx)));
                Some(load_failed("identities-error", Some(why), retry, cx))
            }
            _ => None,
        };
        let add = failed.is_none().then_some(add);
        settings_card(
            "identities",
            t(cx, "settings-identities-card"),
            Some(t(
                cx,
                if self.account.features().server_identities {
                    "settings-identities-hint"
                } else {
                    "settings-identities-hint-local"
                },
            )),
            div()
                .flex()
                .flex_col()
                .gap_4()
                .children(failed)
                .children(loading)
                .children(rows)
                .children(error)
                .children(add),
            cx,
        )
        .into_any_element()
    }

    /// How much of the server's space the account uses, with a warning
    /// from 90 % on.
    fn render_storage(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Asked::Failed(error) = &self.quotas_asked {
            let retry =
                Button::new("storage-retry").on_click(cx.listener(|this, _, window, cx| this.load_quotas(window, cx)));
            let content = load_failed("storage-error", Some(error), retry, cx);
            return Some(settings_card("storage", t(cx, "storage-card"), None, content, cx).into_any_element());
        }
        let quotas = self.quotas.as_ref()?;
        let theme = cx.theme().clone();
        let language = cx.global::<crate::i18n::I18n>().language().to_owned();
        let content = if quotas.is_empty() {
            div().text_sm().text_color(theme.muted_foreground).child(t(cx, "storage-unlimited")).into_any_element()
        } else {
            let rows = quotas.iter().enumerate().map(|(i, quota)| {
                let used = crate::format::file_size(quota.used, &language);
                let share = quota.share();
                let text = match quota.limit() {
                    Some(limit) => t_args(
                        cx,
                        "storage-used-of",
                        &[
                            ("used", &used),
                            ("limit", &crate::format::file_size(limit, &language)),
                            ("percent", &format!("{:.0}", (share * 100.).floor())),
                        ],
                    ),
                    None => t_args(cx, "storage-used", &[("used", &used)]),
                };
                let full = quota.is_nearly_full();
                let color = if full { theme.danger } else { theme.primary };
                #[allow(clippy::cast_possible_truncation)]
                let fill = share.clamp(0., 1.) as f32;
                let warning = full.then(|| {
                    let warning = t(cx, "storage-nearly-full");
                    div()
                        .id(SharedString::from(format!("storage-warning-{i}")))
                        .role(Role::Alert)
                        .test_support()
                        .aria_label(warning.clone())
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(Icon::new(IconName::TriangleAlert))
                        .child(warning)
                });
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id(SharedString::from(format!("storage-usage-{i}")))
                            .role(Role::ProgressIndicator)
                            .test_support()
                            .aria_label(text.clone())
                            .text_sm()
                            .child(text),
                    )
                    .when(quota.limit().is_some(), |this| {
                        this.child(
                            div()
                                .h(sized(8.))
                                .w_full()
                                .rounded_full()
                                .bg(theme.muted)
                                .child(div().h_full().w(relative(fill)).rounded_full().bg(color)),
                        )
                    })
                    .when(quota.types.iter().any(|t| t == "FileNode"), |this| {
                        this.child(
                            div()
                                .text_smallest(cx)
                                .text_color(theme.muted_foreground)
                                .child(t(cx, "storage-mail-and-files")),
                        )
                    })
                    .children(warning)
            });
            div().flex().flex_col().gap_4().children(rows).into_any_element()
        };
        Some(settings_card("account-storage", t(cx, "storage-card"), None, content, cx).into_any_element())
    }

    fn render_account_details(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let row = |label: SharedString, value: String| {
            div()
                .flex()
                .gap_4()
                .text_sm()
                .child(div().w(sized(140.)).flex_none().text_color(theme.muted_foreground).child(label))
                .child(div().flex_1().min_w_0().truncate().child(value))
        };
        let sign_in = match &self.account.auth {
            AuthMethod::Password { .. } => t(cx, "settings-auth-password"),
            _ => t(cx, "settings-auth-oauth"),
        };
        let name_label = t(cx, "summary-name-label");
        let name = div()
            .flex()
            .gap_4()
            .pb_2()
            .text_sm()
            .child(div().w(sized(140.)).flex_none().pt_2().text_color(theme.muted_foreground).child(name_label.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        Input::new(&self.name)
                            .id("account-name")
                            .aria_label(name_label.clone())
                            .access_field(name_label),
                    )
                    .child(div().text_smallest(cx).text_color(theme.muted_foreground).child(t_args(
                        cx,
                        "settings-account-name-hint",
                        &[("name", &self.account.default_name())],
                    ))),
            );
        let details = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(name)
            .child(row(t(cx, "settings-address"), self.account.email.to_string()))
            .child(row(t(cx, "settings-server"), self.account.server.host().to_owned()))
            .child(row(t(cx, "settings-sign-in"), sign_in.to_string()));
        let details = match &self.account.shared {
            Some(shared) => details.child(row(t(cx, "shared-owner"), shared.owner.clone())),
            None => details,
        };
        let remove = if self.account.is_shared() {
            div().text_sm().text_color(theme.muted_foreground).child(t(cx, "shared-account-hint")).into_any_element()
        } else if self.confirm_remove {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(div().text_sm().child(t(cx, "settings-remove-confirm-text")))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("remove-account-confirm")
                                .danger()
                                .label(t(cx, "settings-remove-confirm"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| {
                                        cx.emit(SettingsEvent::RemoveAccount(this.account.id))
                                    }),
                                )
                                .access_key(t(cx, "settings-remove-confirm")),
                        )
                        .child(
                            Button::new("remove-account-cancel")
                                .ghost()
                                .label(t(cx, "add-account-cancel"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_remove = false;
                                    cx.notify();
                                }))
                                .access_key(t(cx, "add-account-cancel"))
                                .minor(),
                        ),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "settings-remove-hint")),
                )
                .child(
                    Button::new("remove-account")
                        .outline()
                        .icon(Icon::new(IconName::Trash))
                        .label(t(cx, "settings-remove-account"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_remove = true;
                            cx.notify();
                        }))
                        .access_key(t(cx, "settings-remove-account")),
                )
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(settings_card("account-details", t(cx, "settings-details"), None, details, cx))
            .children(self.render_google(cx))
            .children(self.render_storage(cx))
            .children(self.render_receipts(cx))
            .child(settings_card("account-remove", t(cx, "settings-remove-title"), None, remove, cx))
            .into_any_element()
    }
}

impl AccountSettingsView {
    fn render_section(&self, page: AccountPage, cx: &mut Context<Self>) -> AnyElement {
        let (id, title) = match page {
            AccountPage::Identities => ("identities-section", "settings-identities"),
            AccountPage::Connection => ("connection-section", "connection-title"),
            AccountPage::Security => ("security-section", "security-title"),
            AccountPage::Vacation => ("vacation-section", "vacation-title"),
            AccountPage::Filters => ("filters-section", "filters-title"),
            AccountPage::Encryption => ("encryption-section", "crypto-title"),
            AccountPage::Assistants => ("assistants-section", "mcp-title"),
            AccountPage::Account => ("account-section", "settings-account"),
        };
        let content = match page {
            AccountPage::Identities => self.render_identities(cx),
            AccountPage::Connection => shown(self.connection_view()),
            AccountPage::Security => div()
                .flex()
                .flex_col()
                .gap_6()
                .children(self.render_storage_encryption_status(cx))
                .children(self.security_view().cloned())
                .into_any_element(),
            AccountPage::Vacation => shown(self.vacation_view()),
            AccountPage::Filters => shown(self.filters_view()),
            AccountPage::Encryption => shown(self.encryption_view()),
            AccountPage::Assistants => self.render_mcp(cx),
            AccountPage::Account => self.render_account_details(cx),
        };
        // It takes the room it will need. Until it is asked for, it says so.
        let height = self.is_loading(page, cx).then(|| sized(page.usual_height()));
        let waiting = (!self.is_opened(page)).then(|| {
            let text = t(cx, "rules-loading");
            div().text_sm().text_color(cx.theme().muted_foreground).child(text)
        });
        let content = div().when_some(height, |el, height| el.min_h(height)).children(waiting).child(content);
        settings_section(id, t(cx, title), None, vec![content.into_any_element()], cx)
    }

    /// Whether the section has a view of its own that is there.
    fn is_opened(&self, page: AccountPage) -> bool {
        match page {
            AccountPage::Security => self.security.is_some(),
            AccountPage::Vacation => self.vacation.is_some(),
            AccountPage::Filters => self.filters.is_some(),
            AccountPage::Encryption => self.encryption.is_some(),
            _ => true,
        }
    }

    fn is_loading(&self, page: AccountPage, cx: &App) -> bool {
        match page {
            AccountPage::Identities => self.rows.is_empty() && matches!(self.identities, Asked::Not | Asked::Waiting),
            AccountPage::Security => {
                self.security_view().is_none_or(|view| *view.read(cx).two_factor() == TwoFactor::Loading)
            }
            AccountPage::Vacation => self.vacation_view().is_none_or(|view| *view.read(cx).status() == Status::Loading),
            AccountPage::Filters => self.filters_view().is_none_or(|view| *view.read(cx).status() == Status::Loading),
            _ => false,
        }
    }

    /// Whose settings these are. Stays while the sections scroll.
    fn render_header(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let email = self.account.email.to_string();
        // Named accounts show their name first, as in the menu.
        let name = SharedString::from(self.account.display_name.clone());
        let address = (self.account.display_name != email)
            .then(|| div().min_w_0().truncate().text_color(theme.muted_foreground).child(email));
        div()
            .id("account-heading")
            .role(Role::Heading)
            .aria_level(1)
            .test_support()
            .aria_label(name.clone())
            .w_full()
            .flex_none()
            .flex()
            .items_baseline()
            .gap_3()
            .px_10()
            .py_3()
            .border_b_1()
            .border_color(theme.border)
            .child(div().min_w_0().truncate().text_lg().font_weight(FontWeight::SEMIBOLD).child(name))
            .children(address)
            .into_any_element()
    }
}

impl Render for AccountSettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = t_args(cx, "settings-title", &[("account", &self.account.email.to_string())]);
        let mut sections = Vec::new();
        for page in AccountPage::of(&self.account) {
            let section = self.render_section(page, cx);
            sections.push((page, part_sections(sections.is_empty(), section, cx)));
        }
        let this = cx.weak_entity();
        let scrolled = move |event, window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.scrolled(event, window, cx)).ok(); // other settings are shown
        };
        let header = self.render_header(cx);
        self.scroll.render("account-settings", label, Some(header), sections, scrolled, cx)
    }
}

fn shown<V: Render>(view: Option<&Entity<V>>) -> AnyElement {
    view.map_or_else(|| div().into_any_element(), |view| view.clone().into_any_element())
}

/// Where `kastell-mcp` is: next to the running Kastell program.
pub fn mcp_program() -> std::path::PathBuf {
    let name = if cfg!(windows) { "kastell-mcp.exe" } else { "kastell-mcp" };
    std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join(name))).unwrap_or_else(|| name.into())
}

/// The entry for an assistant's MCP configuration, for example Claude
/// Desktop's `claude_desktop_config.json`.
pub fn mcp_config() -> String {
    let config = serde_json::json!({
        "mcpServers": { "kastell": { "command": mcp_program().to_string_lossy() } }
    });
    serde_json::to_string_pretty(&config).expect("JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_points_to_the_mcp_program() {
        let config: serde_json::Value = serde_json::from_str(&mcp_config()).unwrap();
        let command = config["mcpServers"]["kastell"]["command"].as_str().unwrap();
        assert!(std::path::Path::new(command).file_stem().is_some_and(|s| s == "kastell-mcp"), "{command}");
        assert_eq!(std::path::Path::new(command).parent(), std::env::current_exe().unwrap().parent());
    }
}
