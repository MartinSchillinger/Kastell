//! The main window: accounts and mailboxes on the left, content on the right.

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, Role, SharedString,
    Styled, Subscription, TestSupportExt, Window, div, prelude::*, px,
};
use kastell_core::account::{Account, AccountId};
use kastell_core::jmap::Mailbox;

use crate::add_account::{AddAccountEvent, AddAccountView};
use crate::i18n::{t, t_args};
use crate::mail_view::MailView;
use crate::state::AppState;
use crate::theme;

/// An account with its mailboxes as shown in the sidebar.
#[derive(Debug, Clone)]
pub struct AccountEntry {
    pub account: Account,
    pub mailboxes: Vec<Mailbox>,
}

pub struct MainWindow {
    accounts: Vec<AccountEntry>,
    selected: Option<(AccountId, String)>,
    mail_view: Option<Entity<MailView>>,
    add_account: Option<(Entity<AddAccountView>, Subscription)>,
    _appearance: Subscription,
}

impl MainWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = theme::follow_system(window, cx);
        let mut this =
            Self { accounts: Vec::new(), selected: None, mail_view: None, add_account: None, _appearance: appearance };
        this.load_cached(cx);
        this.sync_all(cx);
        this
    }

    pub fn accounts(&self) -> &[AccountEntry] {
        &self.accounts
    }

    pub fn mail_view(&self) -> Option<&Entity<MailView>> {
        self.mail_view.as_ref()
    }

    /// Shows a mailbox in the message list.
    pub fn select_mailbox(&mut self, account_id: AccountId, mailbox_id: String, cx: &mut Context<Self>) {
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account_id) else { return };
        let account = entry.account.clone();
        self.selected = Some((account_id, mailbox_id.clone()));
        self.mail_view = Some(cx.new(|cx| MailView::new(account, mailbox_id, cx)));
        cx.notify();
    }

    pub fn is_adding_account(&self) -> bool {
        self.add_account.is_some()
    }

    /// Shows what is in the local cache, instantly and offline.
    fn load_cached(&mut self, cx: &mut Context<Self>) {
        let core = &cx.global::<AppState>().core;
        let accounts = core.accounts().unwrap_or_else(|error| {
            tracing::error!(%error, "could not read accounts");
            Vec::new()
        });
        self.accounts = accounts
            .into_iter()
            .map(|account| {
                let mailboxes = core.cached_mailboxes(account.id).unwrap_or_default();
                AccountEntry { account, mailboxes }
            })
            .collect();
    }

    /// Refreshes the mailboxes of every account from the servers.
    fn sync_all(&mut self, cx: &mut Context<Self>) {
        for entry in &self.accounts {
            self.sync_account(entry.account.clone(), cx);
        }
    }

    fn sync_account(&self, account: Account, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let id = account.id;
        let task = state.run(async move { core.sync_mailboxes(&account).await });
        cx.spawn(async move |this, cx| match task.await {
            Ok(mailboxes) => {
                this.update(cx, |this, cx| {
                    if let Some(entry) = this.accounts.iter_mut().find(|e| e.account.id == id) {
                        entry.mailboxes = mailboxes;
                        cx.notify();
                    }
                })
                .ok();
            }
            Err(error) => tracing::warn!(%error, account = %id, "mailbox sync failed"),
        })
        .detach();
    }

    pub fn open_add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| AddAccountView::new(window, cx));
        let subscription = cx.subscribe(&view, |this, _, event: &AddAccountEvent, cx| {
            this.add_account = None;
            if let AddAccountEvent::Added(account) = event {
                this.load_cached(cx);
                let inbox = this
                    .accounts
                    .iter()
                    .find(|e| e.account.id == account.id)
                    .and_then(|e| e.mailboxes.first())
                    .map(|m| m.id.clone());
                if let Some(inbox) = inbox {
                    this.select_mailbox(account.id, inbox, cx);
                }
            }
            cx.notify();
        });
        self.add_account = Some((view, subscription));
        cx.notify();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut list = div().flex().flex_col().gap_3().flex_1();
        for entry in &self.accounts {
            let account_id = entry.account.id;
            let mut group = div().flex().flex_col().gap_0p5().child(
                div()
                    .px_2()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(entry.account.display_name.clone()),
            );
            for mailbox in &entry.mailboxes {
                let selected = self.selected.as_ref().is_some_and(|(a, m)| *a == account_id && *m == mailbox.id);
                let mailbox_id = mailbox.id.clone();
                let unread = (mailbox.unread_emails > 0).then(|| {
                    let count = mailbox.unread_emails.to_string();
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(count.clone())
                        .id(SharedString::from(format!("unread-{account_id}-{}", mailbox.id)))
                        .aria_label(t_args(cx, "sidebar-unread", &[("count", &count)]))
                });
                group = group.child(
                    div()
                        .id(SharedString::from(format!("mailbox-{account_id}-{}", mailbox.id)))
                        .role(Role::TreeItem)
                        .test_support()
                        .aria_label(SharedString::from(mailbox.name.clone()))
                        .flex()
                        .justify_between()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |el| el.bg(theme.list_active))
                        .hover(|el| el.bg(theme.secondary))
                        .child(mailbox.name.clone())
                        .children(unread)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_mailbox(account_id, mailbox_id.clone(), cx);
                        })),
                );
            }
            list = list.child(group);
        }

        div()
            .id("sidebar")
            .w(px(260.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(div().px_2().text_sm().font_weight(FontWeight::SEMIBOLD).child(t(cx, "sidebar-accounts")))
            .child(list)
            .child(
                Button::new("add-account-button")
                    .label(t(cx, "sidebar-add-account"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_add_account(window, cx))),
            )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        if self.accounts.is_empty() {
            return div()
                .id("empty-state")
                .role(Role::Group)
                .test_support()
                .aria_label(t(cx, "empty-title"))
                .size_full()
                .flex()
                .flex_col()
                .justify_center()
                .items_center()
                .gap_3()
                .child(div().text_2xl().font_weight(FontWeight::SEMIBOLD).child(t(cx, "empty-title")))
                .child(div().text_color(theme.muted_foreground).child(t(cx, "empty-body")))
                .child(
                    Button::new("add-first-account")
                        .primary()
                        .label(t(cx, "sidebar-add-account"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_add_account(window, cx))),
                )
                .into_any_element();
        }
        if let Some(view) = &self.mail_view {
            return view.clone().into_any_element();
        }
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .child(t(cx, "content-placeholder"))
            .into_any_element()
    }
}

impl Render for MainWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (background, foreground, overlay) = (theme.background, theme.foreground, theme.overlay);
        let content = self.render_content(cx);
        let dialog = self.add_account.as_ref().map(|(view, _)| {
            div().absolute().inset_0().flex().items_center().justify_center().bg(overlay).child(view.clone())
        });
        div()
            .size_full()
            .relative()
            .flex()
            .bg(background)
            .text_color(foreground)
            .child(self.render_sidebar(cx))
            .child(div().flex_1().h_full().min_w_0().child(content))
            .children(dialog)
    }
}
