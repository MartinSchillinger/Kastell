//! Acting on one message in the inbox that the user only knows from a
//! notification.
//!
//! The mail list acts on whole conversations. Here the user saw a single
//! message, possibly a while ago, so only that message is touched, and only
//! where it was announced: other messages of the conversation may be ones
//! nobody has seen yet.

use super::*;

/// What can be done with an announced message without opening it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageAction {
    Read,
    Flag,
    Pin,
    Archive,
    Junk,
    /// Moves to the trash, never further.
    Delete,
}

impl MessageAction {
    pub const ALL: [MessageAction; 6] = [Self::Read, Self::Flag, Self::Pin, Self::Archive, Self::Junk, Self::Delete];

    /// The keyword the action sets, if it does not move the message.
    fn keyword(self) -> Option<&'static str> {
        match self {
            Self::Read => Some(keyword::SEEN),
            Self::Flag => Some(keyword::FLAGGED),
            Self::Pin => Some(keyword::PINNED),
            Self::Archive | Self::Junk | Self::Delete => None,
        }
    }

    /// The folder the action moves to, if it moves the message.
    fn target(self) -> Option<MailboxRole> {
        match self {
            Self::Read | Self::Flag | Self::Pin => None,
            Self::Archive => Some(MailboxRole::Archive),
            Self::Junk => Some(MailboxRole::Junk),
            Self::Delete => Some(MailboxRole::Trash),
        }
    }

    /// Whether an account with these folders can do this in its inbox: the
    /// target folder exists, and the user has the rights (shared folders).
    pub fn is_available(self, mailboxes: &[Mailbox]) -> bool {
        let Some(inbox) = mailboxes.iter().find(|m| m.role == Some(MailboxRole::Inbox)) else { return false };
        match self.target() {
            Some(role) => inbox.may("mayRemoveItems") && mailboxes.iter().any(|m| m.role.as_ref() == Some(&role)),
            None if self == Self::Read => inbox.may("maySetSeen"),
            None => inbox.may("maySetKeywords"),
        }
    }
}

impl Kastell {
    /// What the cache knows about a message, for example its subject.
    pub fn cached_email(&self, account: AccountId, email_id: &str) -> Result<Option<Email>> {
        self.reads().email(account, email_id)
    }

    /// Does `action` with one message of the inbox. Fails with
    /// [`Error::NotInInbox`], and changes nothing, if the message is gone or
    /// was moved away in the meantime.
    pub async fn act_on_message(
        &self,
        account: &Account,
        thread_id: &str,
        email_id: &str,
        action: MessageAction,
    ) -> Result<()> {
        let inbox = self.mailbox_with_role(account, MailboxRole::Inbox).await?;
        let mail = self.mail(account).await?;
        // Looked up through its conversation, so that an id the server gave
        // to another message meanwhile does not count.
        let members = self.or_reload(account, mail.thread_members(&[thread_id.to_owned()]).await).await?;
        let in_inbox: Vec<Email> = members.into_iter().filter(|e| e.is_in(&inbox)).collect();
        let Some(email) = in_inbox.iter().find(|e| e.id == email_id) else { return Err(Error::NotInInbox) };
        if let Some(keyword) = action.keyword() {
            if !email.has_keyword(keyword) {
                let changed = mail.set_keyword(std::slice::from_ref(&email.id), keyword, true).await;
                self.or_reload(account, changed).await?;
            }
            return self.store().update_email(account.id, email_id, |email| {
                email.keywords.insert(keyword.to_owned(), true);
            });
        }
        let Some(role) = action.target() else { return Ok(()) };
        let to = self.mailbox_with_role(account, role).await?;
        let moved = std::slice::from_ref(email);
        let done = match action {
            MessageAction::Junk => mail.mark_junk(moved, &inbox, &to, true).await,
            _ => mail.move_emails(moved, &inbox, &to).await,
        };
        self.or_reload(account, done).await?;
        // The cached list shows conversations: this one stays in it while
        // the inbox holds more of it.
        if in_inbox.len() == 1 {
            self.store().remove_from_listing(account.id, &inbox, &[thread_id.to_owned()])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::secrets::MemoryStore;

    fn mailbox(id: &str, role: MailboxRole) -> Mailbox {
        serde_json::from_value(json!({"id": id, "name": id, "role": role})).unwrap()
    }

    fn folders() -> Vec<Mailbox> {
        vec![
            mailbox("in", MailboxRole::Inbox),
            mailbox("ar", MailboxRole::Archive),
            mailbox("ju", MailboxRole::Junk),
            mailbox("tr", MailboxRole::Trash),
        ]
    }

    fn member(id: &str, mailbox: &str) -> Value {
        json!({"id": id, "threadId": "t1", "mailboxIds": {mailbox: true}, "keywords": {}, "receivedAt": "2026-12-22T10:00:00Z"})
    }

    /// A server whose conversation `t1` has these messages. It answers
    /// every change with `set`.
    async fn server(members: Value, set: Value) -> (MockServer, Kastell, Account) {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/jmap/session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "capabilities": {"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {}},
                "accounts": {"b": {"name": "martin@example.org", "isPersonal": true}},
                "primaryAccounts": {"urn:ietf:params:jmap:mail": "b"},
                "username": "martin", "apiUrl": "/jmap/", "state": "1"
            })))
            .mount(&server)
            .await;
        let answer = |responses: Value| {
            ResponseTemplate::new(200).set_body_json(json!({"methodResponses": responses, "sessionState": "1"}))
        };
        Mock::given(method("POST"))
            .and(body_string_contains("Thread/get"))
            .respond_with(answer(json!([
                ["Thread/get", {"accountId": "b", "state": "s", "notFound": [], "list": []}, "t"],
                ["Email/get", {"accountId": "b", "state": "s", "notFound": [], "list": members}, "g"]
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(body_string_contains("Email/set"))
            .respond_with(answer(json!([["Email/set", set, "s"]])))
            .mount(&server)
            .await;
        let secrets = Arc::new(MemoryStore::default());
        let kastell = Kastell::new(reqwest::Client::new(), Store::open_in_memory().unwrap(), secrets.clone());
        let account = Account::jmap(
            EmailAddress::parse("martin@example.org").unwrap(),
            Url::parse(&format!("{}/jmap/session", server.uri())).unwrap(),
            AuthMethod::Password { username: "martin".into() },
        );
        secrets.set(account.id, SecretKind::Password, &uuid::Uuid::new_v4().to_string()).unwrap();
        kastell.store().save_account(&account).unwrap();
        kastell.store().replace_mailboxes(account.id, &folders()).unwrap();
        (server, kastell, account)
    }

    /// The `update` objects of every change the server got.
    async fn updates(server: &MockServer) -> Vec<Value> {
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter_map(|r| r.body_json::<Value>().ok())
            .filter(|body| body["methodCalls"][0][0] == "Email/set")
            .map(|body| body["methodCalls"][0][1]["update"].clone())
            .collect()
    }

    #[tokio::test]
    async fn touches_only_the_announced_message() {
        let members = json!([member("old", "in"), member("new", "in"), member("unseen", "in")]);
        let (server, kastell, account) = server(members, json!({})).await;
        for action in MessageAction::ALL {
            kastell.act_on_message(&account, "t1", "new", action).await.unwrap();
        }
        let expected = json!([
            {"new": {"keywords/$seen": true}},
            {"new": {"keywords/$flagged": true}},
            {"new": {"keywords/$pinned": true}},
            {"new": {"mailboxIds/in": null, "mailboxIds/ar": true}},
            {"new": {
                "mailboxIds/in": null, "mailboxIds/ju": true, "keywords/$junk": true, "keywords/$notjunk": null
            }},
            {"new": {"mailboxIds/in": null, "mailboxIds/tr": true}},
        ]);
        assert_eq!(Value::Array(updates(&server).await), expected);
    }

    #[tokio::test]
    async fn leaves_messages_alone_that_are_not_in_the_inbox_any_more() {
        // Deleted elsewhere: deleting again must not remove it for good.
        let (server, kastell, account) = server(json!([member("new", "tr"), member("other", "in")]), json!({})).await;
        for action in MessageAction::ALL {
            for id in ["new", "never-there"] {
                let result = kastell.act_on_message(&account, "t1", id, action).await;
                assert!(matches!(result, Err(Error::NotInInbox)), "{action:?} on {id}: {result:?}");
            }
        }
        assert!(updates(&server).await.is_empty());
    }

    #[tokio::test]
    async fn a_refused_change_is_an_error_and_keeps_the_cache() {
        let refused = json!({"notUpdated": {"new": {"type": "forbidden", "description": "read only"}}});
        let (_server, kastell, account) = server(json!([member("new", "in")]), refused).await;
        let email: Email = serde_json::from_value(member("new", "in")).unwrap();
        kastell.store().save_emails(account.id, &[email], false).unwrap();
        for action in MessageAction::ALL {
            let result = kastell.act_on_message(&account, "t1", "new", action).await;
            assert!(matches!(result, Err(Error::Jmap { ref kind, .. }) if kind == "forbidden"), "{action:?}");
        }
        assert!(kastell.cached_email(account.id, "new").unwrap().unwrap().is_unread());
    }

    #[test]
    fn offers_only_what_the_account_can_do() {
        let available = |mailboxes: &[Mailbox]| -> Vec<MessageAction> {
            MessageAction::ALL.into_iter().filter(|a| a.is_available(mailboxes)).collect()
        };
        assert_eq!(available(&folders()), MessageAction::ALL);
        assert!(available(&[]).is_empty());
        let without_archive: Vec<Mailbox> =
            folders().into_iter().filter(|m| m.role != Some(MailboxRole::Archive)).collect();
        assert!(!available(&without_archive).contains(&MessageAction::Archive));
        // An inbox shared for reading.
        let mut shared = folders();
        shared[0].my_rights =
            Some(json!({"mayReadItems": true, "maySetSeen": true, "maySetKeywords": false, "mayRemoveItems": false}));
        assert_eq!(available(&shared), [MessageAction::Read]);
    }
}
