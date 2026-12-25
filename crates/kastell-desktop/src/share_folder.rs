//! The dialog that shares a mail folder with other users on the same
//! server (JMAP Sharing, RFC 9670): whom it is shared with, what they may
//! do, and a field to share it with someone else.

use crate::access_keys::AccessKeys;
use std::collections::BTreeMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    AppContext, Context, Entity, EventEmitter, Focusable, FontWeight, IntoElement, ParentElement, Render, Role,
    SharedString, Styled, Subscription, TestSupportExt, Window, div, prelude::*,
};
use kastell_core::account::Account;
use kastell_core::model::{Mailbox, MailboxShare};

use crate::i18n::{t, t_args};
use crate::state::AppState;
use crate::text_size::sized;
use crate::toast;

pub enum ShareFolderEvent {
    /// The folders as they are after a change.
    Changed(Vec<Mailbox>),
    Closed,
}

pub struct ShareFolderView {
    account: Account,
    mailbox: Mailbox,
    name: SharedString,
    email: Entity<InputState>,
    /// Names of the people it is shared with, by principal id.
    names: BTreeMap<String, String>,
    busy: bool,
    error: Option<SharedString>,
    _enter: Subscription,
}

impl EventEmitter<ShareFolderEvent> for ShareFolderView {}

impl ShareFolderView {
    /// `name` is what the folder is called in the interface.
    pub fn new(
        account: Account,
        mailbox: Mailbox,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "calendar-share-placeholder");
        let email = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        window.focus(&email.focus_handle(cx), cx);
        let enter = cx.subscribe_in(&email, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.share(MailboxShare::Read, window, cx);
            }
        });
        let mut this =
            Self { account, mailbox, name, email, names: BTreeMap::new(), busy: false, error: None, _enter: enter };
        this.load_names(cx);
        this
    }

    pub fn mailbox(&self) -> &Mailbox {
        &self.mailbox
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Looks up the names of the people the folder is shared with.
    fn load_names(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> =
            self.mailbox.shares().into_iter().map(|(id, _)| id).filter(|id| !self.names.contains_key(id)).collect();
        if ids.is_empty() {
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run_try(async move { core.principal_names(&account, &ids).await });
        cx.spawn(async move |this, cx| {
            // Without names the list shows the ids; nothing else to report.
            let Ok(names) = task.await else { return };
            this.update(cx, |this, cx| {
                this.names.extend(names);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shares the folder with the address typed.
    pub fn share(&mut self, rights: MailboxShare, window: &mut Window, cx: &mut Context<Self>) {
        let email = self.email.read(cx).value().trim().to_owned();
        if email.is_empty() || !email.contains('@') {
            self.error = Some(t(cx, "calendar-error-share-address"));
            cx.notify();
            return;
        }
        self.email.update(cx, |input, cx| input.set_value("", window, cx));
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let (account, id) = (self.account.clone(), self.mailbox.id.clone());
        self.run(state.run_try(async move { core.share_mailbox(&account, &id, &email, Some(rights)).await }), cx);
    }

    /// Changes what someone may do, or stops sharing with them (`None`).
    pub fn change(&mut self, principal: &str, rights: Option<MailboxShare>, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let (account, id, principal) = (self.account.clone(), self.mailbox.id.clone(), principal.to_owned());
        self.run(state.run_try(async move { core.set_mailbox_share(&account, &id, &principal, rights).await }), cx);
    }

    fn run(
        &mut self,
        task: impl Future<Output = kastell_core::Result<Vec<Mailbox>>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(mailboxes) => {
                        if let Some(mailbox) = mailboxes.iter().find(|m| m.id == this.mailbox.id) {
                            this.mailbox = mailbox.clone();
                        }
                        this.load_names(cx);
                        cx.emit(ShareFolderEvent::Changed(mailboxes));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not change whom a folder is shared with");
                        this.error = Some(match &error {
                            kastell_core::Error::Jmap { kind, .. } if kind == "notFound" => {
                                t(cx, "calendar-error-share-unknown")
                            }
                            kastell_core::Error::Jmap { kind, .. } if kind == "forbidden" => {
                                t(cx, "calendar-error-share-forbidden")
                            }
                            _ => toast::load_failed(&error, cx),
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for ShareFolderView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let title = t_args(cx, "folder-share-title", &[("name", &self.name)]);
        let shares = self.mailbox.shares();
        let mut list = div()
            .id("folder-shares")
            .role(Role::List)
            .test_support()
            .aria_label(t(cx, "calendar-share"))
            .flex()
            .flex_col()
            .gap_1();
        if shares.is_empty() {
            list = list.child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, "folder-share-none")));
        }
        for (index, (principal, rights)) in shares.into_iter().enumerate() {
            let name = self.names.get(&principal).cloned().unwrap_or_else(|| principal.clone());
            let (rights_key, other) = match rights {
                MailboxShare::Read => ("folder-share-read", MailboxShare::Write),
                MailboxShare::Write => ("folder-share-write", MailboxShare::Read),
            };
            let change = principal.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("folder-share-{index}")))
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(SharedString::from(name.clone()))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(name.clone()))
                    .child(
                        Button::new(SharedString::from(format!("folder-share-rights-{index}")))
                            .ghost()
                            .small()
                            .label(t(cx, rights_key))
                            .tooltip(t_args(cx, "calendar-share-change", &[("name", &name)]))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.change(&change, Some(other), cx)))
                            .access_key(t(cx, rights_key))
                            .available(!self.busy),
                    )
                    .child(
                        Button::new(SharedString::from(format!("folder-share-remove-{index}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Close))
                            .tooltip(t_args(cx, "calendar-share-remove", &[("name", &name)]))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.change(&principal, None, cx)))
                            .access_key(t_args(cx, "calendar-share-remove", &[("name", &name)]))
                            .available(!self.busy),
                    ),
            );
        }
        let error = self.error.clone().map(|error| {
            div()
                .id("folder-share-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(error.clone())
                .text_sm()
                .text_color(theme.danger)
                .child(error)
        });
        div()
            .id("folder-share-dialog")
            .role(Role::Dialog)
            .test_support()
            .aria_label(title.clone())
            .w(sized(440.))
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
            .child(div().text_sm().text_color(theme.muted_foreground).child(t(cx, "folder-share-hint")))
            .child(list)
            .child(
                Input::new(&self.email)
                    .id("folder-share-email")
                    .aria_label(t(cx, "calendar-share"))
                    .access_field(t(cx, "calendar-share")),
            )
            .children(error)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("folder-share-close")
                            .ghost()
                            .label(t(cx, "folder-share-done"))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ShareFolderEvent::Closed)))
                            .access_key(t(cx, "folder-share-done")),
                    )
                    .child(
                        Button::new("folder-share-add-read")
                            .outline()
                            .label(t(cx, "folder-share-add-read"))
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.share(MailboxShare::Read, window, cx)))
                            .access_key(t(cx, "folder-share-add-read")),
                    )
                    .child(
                        Button::new("folder-share-add-write")
                            .primary()
                            .label(t(cx, "folder-share-add-write"))
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.share(MailboxShare::Write, window, cx)))
                            .access_key(t(cx, "folder-share-add-write")),
                    ),
            )
    }
}
