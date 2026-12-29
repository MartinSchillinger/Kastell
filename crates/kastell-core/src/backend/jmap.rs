//! JMAP as a [`MailBackend`]: mostly a thin layer over [`JmapClient`], which
//! documents the requests. What the trait asks for and JMAP has no single
//! request for is put together here.
//!
//! JMAP ids stay the same when a folder is renamed or moved, so the lists of
//! renamed folders this returns are empty.

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::json;

use super::{Capabilities, MailBackend, MailboxMove, OutgoingReceipt};
use crate::compose::Draft;
use crate::jmap::{EmailChanges, JmapClient, capability};
use crate::list_view::ListOptions;
use crate::model::{Email, EmailPage, Mailbox, Quota, RenamedMailboxes, SentMessage, UploadedBlob, keyword};
use crate::service::{junk_patches, move_patches};
use crate::{Error, Result};

impl MailBackend for JmapClient {
    fn capabilities(&self) -> Capabilities {
        let session = self.session();
        if self.shared_owner.is_some() {
            // Another user's folders: reading and filing only.
            return Capabilities { push: true, ..Capabilities::default() };
        }
        Capabilities {
            push: true,
            server_undo_send: session.has_capability(capability::SUBMISSION),
            filters: session.has_capability(capability::SIEVE),
            vacation: session.has_capability(capability::VACATION),
            calendars: session.has_capability(capability::CALENDARS),
            contacts: session.has_capability(capability::CONTACTS),
            files: session.has_capability(capability::FILENODE),
            folder_order: true,
        }
    }

    fn quotas(&self) -> BoxFuture<'_, Result<Option<Vec<Quota>>>> {
        Box::pin(async move {
            if self.shared_owner.is_some() || !self.session().has_capability(capability::QUOTA) {
                return Ok(None);
            }
            JmapClient::quotas(self).await.map(Some)
        })
    }

    fn mailboxes(&self) -> BoxFuture<'_, Result<Vec<Mailbox>>> {
        JmapClient::mailboxes(self).boxed()
    }

    fn create_mailbox<'a>(&'a self, name: &'a str, parent_id: Option<&'a str>) -> BoxFuture<'a, Result<String>> {
        JmapClient::create_mailbox(self, name, parent_id).boxed()
    }

    fn rename_mailbox<'a>(&'a self, id: &'a str, name: &'a str) -> BoxFuture<'a, Result<RenamedMailboxes>> {
        async move { JmapClient::rename_mailbox(self, id, name).await.map(|()| RenamedMailboxes::new()) }.boxed()
    }

    fn move_mailbox<'a>(&'a self, change: MailboxMove<'a>) -> BoxFuture<'a, Result<RenamedMailboxes>> {
        async move { JmapClient::move_mailbox(self, change).await.map(|()| RenamedMailboxes::new()) }.boxed()
    }

    /// Moves the messages to the trash first. Those that are in another
    /// folder, too, stay there.
    fn delete_mailbox<'a>(&'a self, id: &'a str, trash: &'a str) -> BoxFuture<'a, Result<()>> {
        async move {
            let ids = self.email_ids(json!({"inMailbox": id})).await?;
            let patches: serde_json::Map<String, serde_json::Value> = ids
                .iter()
                .map(|email| {
                    (email.clone(), json!({format!("mailboxIds/{id}"): null, format!("mailboxIds/{trash}"): true}))
                })
                .collect();
            self.update_emails(patches).await?;
            self.destroy_mailbox(id).await
        }
        .boxed()
    }

    fn mark_mailbox_read<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Vec<String>>> {
        async move {
            let ids = self.email_ids(json!({"inMailbox": id, "notKeyword": keyword::SEEN})).await?;
            if !ids.is_empty() {
                JmapClient::set_keyword(self, &ids, keyword::SEEN, true).await?;
            }
            Ok(ids)
        }
        .boxed()
    }

    fn list<'a>(
        &'a self,
        mailbox_id: &'a str,
        options: &'a ListOptions,
        limit: usize,
    ) -> BoxFuture<'a, Result<EmailPage>> {
        self.query_page_with(options.query_filter(mailbox_id), 0, limit as u64, options.grouped).boxed()
    }

    fn list_from<'a>(
        &'a self,
        mailbox_id: &'a str,
        options: &'a ListOptions,
        position: usize,
        limit: usize,
    ) -> BoxFuture<'a, Result<EmailPage>> {
        self.query_page_with(options.query_filter(mailbox_id), position as u64, limit as u64, options.grouped).boxed()
    }

    fn search<'a>(&'a self, text: &'a str, limit: usize) -> BoxFuture<'a, Result<EmailPage>> {
        self.search_page(text, None, limit as u64).boxed()
    }

    fn thread<'a>(&'a self, thread_id: &'a str) -> BoxFuture<'a, Result<Vec<Email>>> {
        self.thread_emails(thread_id).boxed()
    }

    fn emails_with_bodies<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>> {
        JmapClient::emails_with_bodies(self, ids).boxed()
    }

    fn thread_members<'a>(&'a self, thread_ids: &'a [String]) -> BoxFuture<'a, Result<Vec<Email>>> {
        JmapClient::thread_members(self, thread_ids).boxed()
    }

    fn set_keyword<'a>(&'a self, ids: &'a [String], keyword: &'a str, value: bool) -> BoxFuture<'a, Result<()>> {
        JmapClient::set_keyword(self, ids, keyword, value).boxed()
    }

    fn move_emails<'a>(&'a self, emails: &'a [Email], from: &'a str, to: &'a str) -> BoxFuture<'a, Result<()>> {
        self.update_emails(move_patches(emails, from, to)).boxed()
    }

    fn mark_junk<'a>(
        &'a self,
        emails: &'a [Email],
        from: &'a str,
        to: &'a str,
        junk: bool,
    ) -> BoxFuture<'a, Result<()>> {
        self.update_emails(junk_patches(emails, from, to, junk)).boxed()
    }

    fn destroy_emails<'a>(&'a self, ids: &'a [String]) -> BoxFuture<'a, Result<()>> {
        JmapClient::destroy_emails(self, ids).boxed()
    }

    fn mail_state(&self) -> BoxFuture<'_, Result<String>> {
        self.email_state().boxed()
    }

    /// `None` when the server no longer knows the state: then everything has
    /// to be read again.
    fn mail_changes<'a>(&'a self, state: &'a str, max: u64) -> BoxFuture<'a, Result<Option<EmailChanges>>> {
        async move {
            match self.email_changes(state, max).await {
                Err(Error::Jmap { kind, .. }) if kind == "cannotCalculateChanges" => Ok(None),
                other => other.map(Some),
            }
        }
        .boxed()
    }

    fn upload<'a>(&'a self, data: Vec<u8>, media_type: &'a str) -> BoxFuture<'a, Result<UploadedBlob>> {
        JmapClient::upload(self, data, media_type).boxed()
    }

    fn download<'a>(&'a self, blob_id: &'a str, media_type: &'a str, name: &'a str) -> BoxFuture<'a, Result<Vec<u8>>> {
        JmapClient::download(self, blob_id, media_type, name).boxed()
    }

    fn save_draft<'a>(&'a self, draft: &'a Draft, drafts: &'a str) -> BoxFuture<'a, Result<String>> {
        JmapClient::save_draft(self, draft, drafts).boxed()
    }

    fn save_raw_draft<'a>(&'a self, raw: Vec<u8>, draft: &'a Draft, drafts: &'a str) -> BoxFuture<'a, Result<String>> {
        JmapClient::save_raw_draft(self, raw, draft, drafts).boxed()
    }

    fn send<'a>(
        &'a self,
        draft: &'a Draft,
        drafts: &'a str,
        sent: &'a str,
        hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        JmapClient::send(self, draft, drafts, sent, hold_secs).boxed()
    }

    fn send_raw<'a>(
        &'a self,
        raw: Vec<u8>,
        draft: &'a Draft,
        drafts: &'a str,
        sent: &'a str,
        hold_secs: u32,
    ) -> BoxFuture<'a, Result<SentMessage>> {
        JmapClient::send_raw(self, raw, draft, drafts, sent, hold_secs).boxed()
    }

    fn send_receipt<'a>(&'a self, receipt: &'a OutgoingReceipt, drafts: &'a str) -> BoxFuture<'a, Result<()>> {
        JmapClient::send_receipt(self, receipt, drafts).boxed()
    }

    fn cancel_send<'a>(
        &'a self,
        sent: &'a SentMessage,
        drafts: &'a str,
        sent_mailbox: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        JmapClient::cancel_send(self, sent, drafts, sent_mailbox).boxed()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::jmap::Credentials;

    async fn server(capabilities: serde_json::Value) -> (MockServer, JmapClient) {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/jmap/session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "capabilities": capabilities,
                "accounts": {"b": {"name": "martin@example.org", "isPersonal": true}},
                "primaryAccounts": {"urn:ietf:params:jmap:mail": "b"},
                "username": "martin@example.org",
                "apiUrl": "/jmap/",
                "state": "1"
            })))
            .mount(&server)
            .await;
        let url = url::Url::parse(&format!("{}/jmap/session", server.uri())).unwrap();
        let credentials = Credentials::Basic { username: "martin".into(), password: "secret".into() };
        let client = JmapClient::connect(reqwest::Client::new(), &url, credentials).await.unwrap();
        (server, client)
    }

    #[tokio::test]
    async fn capabilities_follow_the_session() {
        let (_server, client) = server(json!({
            "urn:ietf:params:jmap:core": {},
            "urn:ietf:params:jmap:mail": {},
            "urn:ietf:params:jmap:submission": {},
            "urn:ietf:params:jmap:sieve": {},
            "urn:ietf:params:jmap:calendars": {}
        }))
        .await;
        let backend: &dyn MailBackend = &client;
        assert_eq!(
            backend.capabilities(),
            Capabilities {
                push: true,
                server_undo_send: true,
                filters: true,
                vacation: false,
                calendars: true,
                contacts: false,
                files: false,
                folder_order: true,
            }
        );
    }

    #[tokio::test]
    async fn changes_the_server_cannot_calculate_mean_start_over() {
        let (server, client) = server(json!({"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {}})).await;
        Mock::given(method("POST"))
            .and(path("/jmap/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "methodResponses": [["error", {"type": "cannotCalculateChanges"}, "c"]],
                "sessionState": "1"
            })))
            .mount(&server)
            .await;
        let backend: &dyn MailBackend = &client;
        assert_eq!(backend.mail_changes("old", 500).await.unwrap(), None);
    }
}
