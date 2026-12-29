//! Messages that ask for a read receipt: the question above the message,
//! and answering it. When Kastell asks at all is up to
//! [`kastell_core::service`].

use kastell_core::receipt::{ReceiptAnswer, ReceiptRequest, ReceiptTexts};

use super::*;
use crate::state::CoreTask;

/// The read receipt a message of the open conversation asks for.
#[derive(Debug, Clone)]
pub struct Receipt {
    pub(super) request: ReceiptRequest,
    pub state: ReceiptState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptState {
    /// The user has not answered yet.
    Asked,
    Sending,
    Sent,
    /// The answer did not work. The user may try again.
    Failed,
}

/// The texts of the receipt for a message, in the user's language.
fn texts(email: &Email, cx: &App) -> ReceiptTexts {
    let subject = email.subject.clone().unwrap_or_default();
    let language = cx.global::<I18n>().language();
    let date = email.sent_at.as_ref().unwrap_or(&email.received_at);
    let date = format::long_date(date, language, &TimeZone::system());
    ReceiptTexts {
        subject: t_args(cx, "receipt-subject", &[("subject", &subject)]).to_string(),
        body: format!(
            "{}\r\n\r\n{}\r\n",
            t_args(cx, "receipt-text", &[("subject", &subject), ("date", &date)]),
            t(cx, "receipt-text-meaning")
        ),
    }
}

impl MailView {
    /// Shows which messages of the open conversation ask for a receipt, and
    /// sends those that go out without a question.
    pub(super) fn show_receipts(&mut self, requests: Vec<(String, ReceiptRequest)>, cx: &mut Context<Self>) {
        let Some(thread) = &mut self.thread else { return };
        // What was answered or did not work stays on screen.
        thread.receipts.retain(|_, receipt| receipt.state != ReceiptState::Asked);
        let mut automatic = Vec::new();
        for (id, request) in requests {
            if request.automatic && !thread.receipts.contains_key(&id) {
                automatic.push(id.clone());
            }
            thread.receipts.entry(id).or_insert(Receipt { request, state: ReceiptState::Asked });
        }
        for id in automatic {
            self.answer_receipt(&id, true, cx);
        }
    }

    /// The read receipt a message of the open conversation asks for.
    pub fn receipt(&self, message: usize) -> Option<&Receipt> {
        let thread = self.thread.as_ref()?;
        thread.receipts.get(&thread.emails.get(message)?.id)
    }

    /// Sends the read receipt a message asks for, or never.
    pub fn answer_receipt(&mut self, email_id: &str, send: bool, cx: &mut Context<Self>) {
        let Some(thread) = &mut self.thread else { return };
        let Some(email) = thread.emails.iter().find(|email| email.id == email_id).cloned() else { return };
        let Some(receipt) = thread.receipts.get_mut(email_id) else { return };
        if matches!(receipt.state, ReceiptState::Sending | ReceiptState::Sent) {
            return;
        }
        receipt.state = ReceiptState::Sending;
        let (account, key, request) = (thread.account.clone(), thread.key.clone(), receipt.request.clone());
        let answer = if send { ReceiptAnswer::Send(texts(&email, cx)) } else { ReceiptAnswer::Decline };
        let id = email_id.to_owned();
        let of = account.clone();
        cx.core_task(
            move |core| async move { core.answer_receipt(&of, &email, &request, answer).await },
            move |this, result, cx| {
                let mut thread = this.thread.as_mut().filter(|t| t.key == key);
                let state = match &result {
                    Ok(()) => send.then_some(ReceiptState::Sent),
                    Err(kastell_core::Error::ChangedElsewhere) => None,
                    Err(_) => Some(ReceiptState::Failed),
                };
                if let Some(thread) = &mut thread {
                    match (state, thread.receipts.get_mut(&id)) {
                        (Some(state), Some(receipt)) => receipt.state = state,
                        _ => drop(thread.receipts.remove(&id)),
                    }
                }
                match result {
                    // Until now such a message was unread.
                    Ok(()) if account.graph_api().is_some() => {
                        this.mark_seen(account.id, std::slice::from_ref(&id));
                        cx.emit(MailViewEvent::Changed(account.id));
                    }
                    Ok(()) => {}
                    Err(kastell_core::Error::ChangedElsewhere) => toast::notice(t(cx, "receipt-read-elsewhere"), cx),
                    Err(error) => toast::core_error("answer a request for a read receipt", &error, cx),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Shows messages of the list and of the open conversation as read.
    pub(super) fn mark_seen(&mut self, account: AccountId, ids: &[String]) {
        let seen = |email: &mut Email| {
            if ids.contains(&email.id) {
                email.keywords.insert(keyword::SEEN.into(), true);
            }
        };
        if let Some(thread) = self.thread.as_mut().filter(|thread| thread.account.id == account) {
            thread.emails.iter_mut().for_each(seen);
        }
        if let Some(folder) = self.folder_mut(account) {
            folder.emails_mut().for_each(seen);
        }
    }

    pub(super) fn render_receipt(
        receipt: &Receipt,
        email: &Email,
        waits_unread: bool,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let sender = email.sender();
        let mut text = match receipt.state {
            ReceiptState::Asked => {
                let name = sender.map(|address| address.display().to_owned()).unwrap_or_default();
                t_args(cx, "receipt-question", &[("name", &name)]).to_string()
            }
            ReceiptState::Sending => t(cx, "receipt-sending").to_string(),
            ReceiptState::Sent => t(cx, "receipt-sent").to_string(),
            ReceiptState::Failed => t(cx, "receipt-failed").to_string(),
        };
        let open = matches!(receipt.state, ReceiptState::Asked | ReceiptState::Failed);
        if open {
            let to = &receipt.request.to;
            let to_sender = |address: &Address| sender.is_some_and(|s| s.email.eq_ignore_ascii_case(&address.email));
            if !to.iter().all(to_sender) {
                let addresses = to.iter().map(|address| address.email.as_str()).collect::<Vec<_>>().join(", ");
                text = format!("{text} {}", t_args(cx, "receipt-elsewhere", &[("addresses", &addresses)]));
            }
            if waits_unread {
                text = format!("{text} {}", t(cx, "receipt-waits"));
            }
        }
        let text = SharedString::from(text);
        let answer = |name: &str, key: &str, icon: IconName, send: bool, cx: &mut Context<Self>| {
            let id = email.id.clone();
            Button::new(SharedString::from(format!("receipt-{name}-{index}")))
                .small()
                .outline()
                .icon(icon)
                .label(t(cx, key))
                .on_click(cx.listener(move |this, _, _, cx| this.answer_receipt(&id, send, cx)))
                .access_key(t(cx, key))
        };
        let buttons = open.then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(answer("send", "receipt-send", IconName::MailCheck, true, cx))
                .child(answer("decline", "receipt-decline", IconName::Close, false, cx))
        });
        div()
            .id(SharedString::from(format!("receipt-{index}")))
            .role(Role::Status)
            .test_support()
            .aria_label(text.clone())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .text_sm()
            .child(div().min_w_0().child(text))
            .children(buttons)
            .into_any_element()
    }
}
