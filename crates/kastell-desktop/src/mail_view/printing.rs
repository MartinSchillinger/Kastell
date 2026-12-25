//! Printing the open conversation or one of its messages.
//!
//! What is printed is what the reader shows: remote images only when the
//! user has allowed them, those of a decrypted message never. Only the
//! layout is the one of the sender, as in the page for the browser.

use std::sync::Arc;

use kastell_core::html::RemoteCopies;
use kastell_core::html::images::ImageFetcher;
use kastell_core::print::{self, Entry};

use super::thread::protection_text;
use super::*;
use crate::printing;

/// The text of a message before its images are there.
enum Text {
    Html { html: String, remote: Vec<url::Url> },
    Plain(String),
}

impl MailView {
    /// Prints every message of the open conversation.
    pub fn print(&mut self, cx: &mut Context<Self>) {
        match &self.thread {
            Some(thread) if self.checked.is_empty() && self.opening.is_none() => {
                let all: Vec<usize> = (0..thread.emails.len()).collect();
                self.print_messages(&all, cx);
            }
            // The list shows something, but no conversation is open.
            _ => toast::info(t(cx, "print-mail-none"), cx),
        }
    }

    /// Prints one message of the open conversation.
    pub fn print_message(&mut self, message: usize, cx: &mut Context<Self>) {
        self.print_messages(&[message], cx);
    }

    fn print_messages(&mut self, messages: &[usize], cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        if messages.iter().any(|&message| matches!(self.protection(message), Some(Protected::Opening))) {
            toast::info(t(cx, "print-still-opening"), cx);
            return;
        }
        let emails: Vec<Email> = messages.iter().filter_map(|&message| self.shown_at(message)).collect();
        let subject = match emails.as_slice() {
            [] => return,
            [email] => email.subject.clone().unwrap_or_default(),
            _ => reader::thread_subject(&thread.shown()),
        };
        let subject = if subject.trim().is_empty() { t(cx, "list-no-subject").to_string() } else { subject };
        let mut frame = printing::frame(subject, false, cx);
        // Browsers remember the title; what was encrypted is not for them.
        if emails.iter().any(|email| email.has_keyword(reader::DECRYPTED)) {
            frame.title = t(cx, "print-title-protected").to_string();
        }
        let entries: Vec<(Entry, Text)> = messages
            .iter()
            .zip(&emails)
            .map(|(&message, email)| {
                (self.printed_header(message, email, cx), printed_text(email, thread.remote_images))
            })
            .collect();

        let missing = super::inline_images::missing(thread, &emails);
        let remote: Vec<url::Url> = entries
            .iter()
            .flat_map(|(_, text)| match text {
                Text::Html { remote, .. } => remote.clone(),
                Text::Plain(_) => Vec::new(),
            })
            .collect();
        if !missing.is_empty() || !remote.is_empty() {
            toast::info(t(cx, "print-preparing"), cx);
        }
        let mut inline = thread.inline_images.clone();
        let core = cx.global::<AppState>().core.clone();
        let account = thread.account.clone();
        let page = async move {
            let embedded = async {
                let mut images = Vec::new();
                let load = super::inline_images::load(&core, &account, missing, &mut images);
                if tokio::time::timeout(printing::IMAGES_WITHIN, load).await.is_err() {
                    tracing::warn!("printing without embedded images that did not load in time");
                }
                images
            };
            let (images, copies) = tokio::join!(embedded, copies(&remote));
            Arc::make_mut(&mut inline).extend(images);
            let entries: Vec<Entry> = entries
                .into_iter()
                .map(|(entry, text)| {
                    let body = match text {
                        Text::Plain(text) => print::Body::text(&text),
                        // Each message only gets the images it may show.
                        Text::Html { html, remote } => {
                            let own = remote.iter().filter_map(|url| Some((url.clone(), copies.get(url)?.clone())));
                            print::Body::html(&html, &inline, own.collect())
                        }
                    };
                    Entry { body: Some(body), ..entry }
                })
                .collect();
            print::entries(&frame, &entries)
        };
        printing::print_later(page, cx);
    }

    /// Who wrote a message to whom and when, what is attached, and how it
    /// is protected.
    fn printed_header(&self, message: usize, email: &Email, cx: &App) -> Entry {
        let language = cx.global::<I18n>().language();
        let zone = TimeZone::system();
        let view = message_view(email, RemoteImages::Block);
        let attachments: Vec<String> = view
            .attachments
            .iter()
            .map(|file| match file.size {
                0 => file.name.clone(),
                size => format!("{} ({})", file.name, format::file_size(size, language)),
            })
            .collect();
        let mut rows = vec![
            ("reader-from", view.from),
            ("reader-to", view.to),
            ("reader-cc", view.cc),
            ("details-bcc", format::address_list(email.bcc.as_ref())),
            ("print-date", format::long_date(&view.received_at, language, &zone)),
            ("reader-attachments", attachments.join(", ")),
        ];
        let mut notes: Vec<String> =
            self.protection(message).map(|protected| protection_text(protected, cx).to_string()).into_iter().collect();
        if let Some(invitation) = self.invitation(message) {
            let event = invitation.existing.as_ref().unwrap_or(&invitation.event);
            rows.push(("invitation-title", event.title()));
            rows.push(("invitation-when", reader::meeting_time(event, language, &zone)));
            rows.push(("invitation-where", event.location()));
            notes.push(t(cx, reader::invitation_status_key(invitation)).to_string());
        }
        rows.retain(|(_, value)| !value.is_empty());
        let rows = rows.into_iter().map(|(key, value)| (t(cx, key).to_string(), value)).collect();
        Entry { rows, notes, ..Entry::default() }
    }
}

fn printed_text(email: &Email, wanted: RemoteImages) -> Text {
    match (email.html(), email.text()) {
        (Some(html), _) => Text::Html { html, remote: message_view(email, wanted).remote_images().to_vec() },
        (None, Some(text)) => Text::Plain(text),
        (None, None) => Text::Plain(email.preview.clone()),
    }
}

/// The remote images the user allowed, loaded by Kastell as the reader does
/// it: without cookies, so the sender learns no more than from the reader.
async fn copies(remote: &[url::Url]) -> RemoteCopies {
    if remote.is_empty() {
        return RemoteCopies::new();
    }
    match ImageFetcher::new() {
        Ok(fetcher) => fetcher.copies(remote, printing::IMAGES_WITHIN).await,
        Err(error) => {
            tracing::warn!(%error, "printing without remote images");
            RemoteCopies::new()
        }
    }
}
