//! Read receipts: which messages ask for one, and answering them.
//!
//! JMAP and IMAP servers leave that to the mail program. Exchange, behind
//! Microsoft Graph, sends a receipt by itself as soon as a message that asks
//! for one is marked as read. So such a message stays unread there until the
//! user has answered, and every other way of marking it as read takes the
//! request back first (see [`GraphBackend`]).

use super::*;
use crate::backend::OutgoingReceipt;
use crate::receipt::{self, ReceiptAnswer, ReceiptPolicy, ReceiptRequest};
use crate::store::ReceiptState;

/// How long sending may take before Kastell assumes that it was interrupted.
const INTERRUPTED_AFTER_MS: i64 = 180_000;

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// What Kastell remembers a message by. The id of its copy on the server
/// changes when it is moved.
fn key(email: &Email) -> &str {
    email.message_id.iter().flatten().next().map_or(&email.id, String::as_str)
}

/// Whether the receipt is being sent right now, here or by another Kastell.
fn is_on_its_way(state: Option<ReceiptState>) -> bool {
    matches!(state, Some(ReceiptState::Sending(since)) if now_ms() - since < INTERRUPTED_AFTER_MS)
}

/// The identity whose address the message was sent to, or else that of the
/// account.
fn reached_at<'a>(email: &Email, account: &Account, identities: &'a [Identity]) -> Option<&'a Identity> {
    let with = |address: &str| identities.iter().find(|identity| identity.email.eq_ignore_ascii_case(address));
    let mut recipients = email.to.iter().chain(&email.cc).flatten();
    recipients
        .find_map(|address| with(&address.email))
        .or_else(|| with(&account.email.to_string()))
        .or(identities.first())
}

impl Kastell {
    /// The messages among `emails`, which have their bodies, whose request
    /// for a read receipt is still to be answered, by their ids.
    pub fn receipt_requests(&self, account: &Account, emails: &[Email]) -> Result<Vec<(String, ReceiptRequest)>> {
        let asking = |email: &&Email| !receipt::requested_by(email).is_empty();
        if !account.features().receipts || !emails.iter().any(|email| asking(&email)) {
            return Ok(Vec::new());
        }
        let store = self.reads();
        // The setting may have changed since the caller got the account.
        let policy = store.account(account.id)?.map_or(ReceiptPolicy::Never, |account| account.receipts);
        if policy == ReceiptPolicy::Never {
            return Ok(Vec::new());
        }
        let mut own = store.server_identities(account.id)?;
        own.extend(store.local_identities(account.id)?);
        let own: Vec<String> = own.into_iter().map(|i| i.email).chain([account.email.to_string()]).collect();
        let is_own = |email: &Email| {
            email.from.iter().flatten().any(|from| own.iter().any(|own| own.eq_ignore_ascii_case(&from.email)))
        };
        // A receipt tells a spammer that the address is in use.
        let elsewhere: Vec<String> = store
            .mailboxes(account.id)?
            .into_iter()
            .filter(|m| matches!(m.role, Some(MailboxRole::Junk | MailboxRole::Sent | MailboxRole::Drafts)))
            .map(|m| m.id)
            .collect();
        let mut requests = Vec::new();
        for email in emails.iter().filter(asking) {
            if [keyword::RECEIPT_ANSWERED, keyword::DRAFT, keyword::JUNK].iter().any(|k| email.has_keyword(k))
                || is_own(email)
                || elsewhere.iter().any(|mailbox| email.is_in(mailbox))
            {
                continue;
            }
            let state = store.receipt(account.id, key(email))?;
            if matches!(state, Some(ReceiptState::Sent | ReceiptState::Declined)) || is_on_its_way(state) {
                continue;
            }
            let to = receipt::requested_by(email);
            // What failed or was cut off may have gone out: only the user
            // tries again.
            let automatic = policy == ReceiptPolicy::Send && state.is_none() && receipt::may_be_automatic(email, &to);
            requests.push((email.id.clone(), ReceiptRequest { to, automatic }));
        }
        Ok(requests)
    }

    /// Marks the messages of a conversation the user opened as read, and
    /// returns the ids of those that were not. `requests` are those of
    /// [`Self::receipt_requests`]: on a Microsoft account these messages stay
    /// unread until [`Self::answer_receipt`].
    pub async fn mark_opened(
        &self,
        account: &Account,
        emails: &[Email],
        requests: &[(String, ReceiptRequest)],
    ) -> Result<Vec<String>> {
        let waits = |email: &Email| account.graph_api().is_some() && requests.iter().any(|(id, _)| *id == email.id);
        let unread: Vec<String> =
            emails.iter().filter(|email| email.is_unread() && !waits(email)).map(|email| email.id.clone()).collect();
        if !unread.is_empty() {
            self.set_read(account, &unread, true).await?;
        }
        Ok(unread)
    }

    /// Sends the read receipt a message asks for, or notes that the user
    /// does not want to. Does nothing if that was answered meanwhile. The
    /// message is read afterwards.
    pub async fn answer_receipt(
        &self,
        account: &Account,
        email: &Email,
        request: &ReceiptRequest,
        answer: ReceiptAnswer,
    ) -> Result<()> {
        let _busy = self.outbox.begin_sending();
        let note = |state| self.store().set_receipt(account.id, key(email), state, now_ms());
        match answer {
            ReceiptAnswer::Decline => {
                if account.graph_api().is_some() {
                    self.set_read(account, std::slice::from_ref(&email.id), true).await?;
                }
                note(ReceiptState::Declined)?;
            }
            ReceiptAnswer::Send(texts) => {
                let claimed = self.store().claim_receipt(account.id, key(email), now_ms(), |state| {
                    let answered = matches!(state, Some(ReceiptState::Sent | ReceiptState::Declined));
                    !answered && !is_on_its_way(state) && (state.is_none() || !request.automatic)
                })?;
                if !claimed {
                    return Ok(());
                }
                if let Err(error) = self.send_receipt(account, email, request, &texts).await {
                    if let Err(unnoted) = note(ReceiptState::Failed) {
                        // It counts as interrupted, so the user is asked.
                        tracing::warn!(error = %unnoted, "could not note that a receipt was not sent");
                    }
                    return Err(error);
                }
                note(ReceiptState::Sent)?;
            }
        }
        if account.graph_api().is_none() {
            // For other devices. This one has its own note, so the user
            // misses nothing if the server takes no such mark.
            let ids = std::slice::from_ref(&email.id);
            let marked = match self.mail(account).await {
                Ok(mail) => mail.set_keyword(ids, keyword::RECEIPT_ANSWERED, true).await,
                Err(error) => Err(error),
            };
            if let Err(error) = marked {
                tracing::warn!(%error, "could not mark a receipt as answered on the server");
            }
        }
        Ok(())
    }

    async fn send_receipt(
        &self,
        account: &Account,
        email: &Email,
        request: &ReceiptRequest,
        texts: &receipt::ReceiptTexts,
    ) -> Result<()> {
        let identities = self.sender_identities(account).await?;
        let identity =
            reached_at(email, account, &identities).ok_or_else(|| Error::MissingCapability("sending mail".into()))?;
        let from = identity.address();
        let outgoing = OutgoingReceipt {
            email_id: email.id.clone(),
            identity_id: identity.id.clone(),
            raw: receipt::build(email, request, &from, texts)?,
            from: from.email,
            to: request.to.iter().map(|address| address.email.clone()).collect(),
        };
        // Only a JMAP server needs a place for it, and others may have none.
        let drafts = match account.is_jmap() {
            true => self.mailbox_with_role(account, MailboxRole::Drafts).await?,
            false => String::new(),
        };
        self.mail(account).await?.send_receipt(&outgoing, &drafts).await?;
        if account.graph_api().is_some() {
            self.store().update_email(account.id, &email.id, |email| {
                email.keywords.insert(keyword::SEEN.into(), true);
            })?;
        }
        Ok(())
    }

    /// Changes what Kastell does when a message asks for a read receipt,
    /// unless the saved setting is no longer the `seen` one.
    pub fn set_receipts(&self, id: AccountId, receipts: ReceiptPolicy, seen: ReceiptPolicy) -> Result<Account> {
        self.change_account(id, |account| {
            if account.receipts != seen {
                return Err(Error::ChangedElsewhere);
            }
            account.receipts = receipts;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::matchers::{method, path, path_regex};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    use super::super::mail::tests::imap_kastell;
    use super::*;
    use crate::backend::imap::test_server::TestServer;
    use crate::receipt::ReceiptTexts;

    fn send() -> ReceiptAnswer {
        ReceiptAnswer::Send(ReceiptTexts { subject: "Gelesen: Frage".into(), body: "Angezeigt.".into() })
    }

    /// A message that asks for a receipt, to the address it came from.
    fn asking(id: &str, from: &str) -> String {
        format!(
            "Return-Path: <{from}>\r\nFrom: {from}\r\nTo: ada@example.org\r\nSubject: {id}\r\n\
             Message-ID: <{id}@example.org>\r\nDisposition-Notification-To: <{from}>\r\n\r\nHello\r\n"
        )
    }

    /// Kastell with one account and these messages in the inbox.
    async fn inbox(mails: &[(&str, &str, &[&str])]) -> (TestServer, Kastell, Account, Vec<Email>) {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("INBOX", |inbox| {
            for (id, from, flags) in mails {
                inbox.push(asking(id, from), flags.iter().map(|f| (*f).to_owned()).collect());
            }
        });
        let (kastell, account) = imap_kastell(&server).await;
        let emails = opened(&kastell, &account).await;
        (server, kastell, account, emails)
    }

    async fn opened(kastell: &Kastell, account: &Account) -> Vec<Email> {
        let mut emails = Vec::new();
        for entry in kastell.sync_listing(account, "INBOX", 50).await.unwrap() {
            emails.extend(kastell.open_thread(account, &entry.email.thread_id).await.unwrap());
        }
        emails
    }

    fn asked(kastell: &Kastell, account: &Account, emails: &[Email]) -> Vec<(String, bool)> {
        let requests = kastell.receipt_requests(account, emails).unwrap();
        let subject = |id: &str| emails.iter().find(|e| e.id == id).unwrap().subject.clone().unwrap();
        let mut asked: Vec<_> = requests.iter().map(|(id, request)| (subject(id), request.automatic)).collect();
        asked.sort();
        asked
    }

    #[tokio::test]
    async fn the_accounts_setting_decides() {
        let mails: &[(&str, &str, &[&str])] = &[
            ("frage", "bea@example.org", &[]),
            ("beantwortet", "bea@example.org", &["$MDNSent"]),
            ("werbung", "bea@example.org", &["$Junk"]),
            ("eigene", "Ada@example.org", &[]),
        ];
        let (_server, kastell, account, emails) = inbox(mails).await;
        assert_eq!(asked(&kastell, &account, &emails), [("frage".to_owned(), false)], "the user is asked by default");

        // Someone else may have changed it: `account` is an old copy.
        kastell.set_receipts(account.id, ReceiptPolicy::Send, ReceiptPolicy::Ask).unwrap();
        assert_eq!(asked(&kastell, &account, &emails), [("frage".to_owned(), true)]);
        let late = kastell.set_receipts(account.id, ReceiptPolicy::Never, ReceiptPolicy::Ask);
        assert!(matches!(late, Err(Error::ChangedElsewhere)));
        kastell.set_receipts(account.id, ReceiptPolicy::Never, ReceiptPolicy::Send).unwrap();
        assert_eq!(asked(&kastell, &account, &emails), []);
    }

    #[tokio::test]
    async fn junk_and_sent_mail_asks_for_nothing() {
        let (_server, kastell, account, emails) = inbox(&[("frage", "bea@example.org", &[])]).await;
        for folder in ["Junk", "Sent", "Drafts"] {
            let moved = Email { mailbox_ids: [(folder.to_owned(), true)].into(), ..emails[0].clone() };
            assert_eq!(asked(&kastell, &account, &[moved]), [], "{folder}");
        }
    }

    #[tokio::test]
    async fn a_declined_request_does_not_come_back() {
        let (server, kastell, account, emails) = inbox(&[("frage", "bea@example.org", &[])]).await;
        let request = kastell.receipt_requests(&account, &emails).unwrap().remove(0).1;
        kastell.answer_receipt(&account, &emails[0], &request, ReceiptAnswer::Decline).await.unwrap();
        assert_eq!(asked(&kastell, &account, &emails), [], "this device remembers");
        server.change("INBOX", |inbox| assert!(inbox.mails[0].flags.contains("$MDNSent"), "other devices know"));
        // Too late: nothing is sent, or this would fail without a server.
        kastell.answer_receipt(&account, &emails[0], &request, send()).await.unwrap();
    }

    /// The test server speaks no SMTP, so sending fails.
    #[tokio::test]
    async fn a_receipt_that_failed_is_only_sent_again_by_the_user() {
        let (server, kastell, account, emails) = inbox(&[("frage", "bea@example.org", &[])]).await;
        kastell.set_receipts(account.id, ReceiptPolicy::Send, ReceiptPolicy::Ask).unwrap();
        let request = kastell.receipt_requests(&account, &emails).unwrap().remove(0).1;
        assert!(request.automatic);
        kastell.answer_receipt(&account, &emails[0], &request, send()).await.unwrap_err();
        server.change("INBOX", |inbox| assert!(!inbox.mails[0].flags.contains("$MDNSent")));
        assert_eq!(asked(&kastell, &account, &emails), [("frage".to_owned(), false)], "the user is asked");

        // Quitting halfway: while it may still be on its way nobody is
        // asked, later the user is.
        let started = |ago| {
            let state = ReceiptState::Sending(now_ms() - ago);
            kastell.store().set_receipt(account.id, "frage@example.org", state, now_ms() - ago).unwrap();
        };
        started(1000);
        assert_eq!(asked(&kastell, &account, &emails), []);
        kastell.answer_receipt(&account, &emails[0], &request, send()).await.unwrap();
        started(INTERRUPTED_AFTER_MS + 1000);
        assert_eq!(asked(&kastell, &account, &emails), [("frage".to_owned(), false)]);
    }

    #[tokio::test]
    async fn opened_messages_are_read_with_the_question_open() {
        let (server, kastell, account, emails) = inbox(&[("frage", "bea@example.org", &[])]).await;
        let requests = kastell.receipt_requests(&account, &emails).unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(kastell.mark_opened(&account, &emails, &requests).await.unwrap(), [emails[0].id.clone()]);
        server.change("INBOX", |inbox| assert!(inbox.mails[0].flags.contains("\\Seen")));
    }

    /// Microsoft Graph with one unread message that wants a receipt. Like
    /// Exchange it counts a receipt as sent once the message is read while
    /// the request is still there. Clearing the request is refused if so.
    struct Exchange {
        server: MockServer,
        message: Arc<Mutex<Value>>,
        receipts: Arc<Mutex<u32>>,
    }

    impl Exchange {
        async fn start(refuses: bool) -> Self {
            let server = MockServer::start().await;
            let message = Arc::new(Mutex::new(json!({
                "id": "m1", "conversationId": "c1", "parentFolderId": "inbox-id", "subject": "Frage",
                "receivedDateTime": "2026-12-20T12:00:00Z", "isRead": false, "isReadReceiptRequested": true,
                "from": {"emailAddress": {"name": "Bea", "address": "bea@example.org"}}
            })));
            let receipts = Arc::new(Mutex::new(0));
            let (current, sent) = (message.clone(), receipts.clone());
            let patch = move |body: &Value| {
                let mut message = current.lock().unwrap();
                if refuses && body.get("isReadReceiptRequested").is_some() {
                    return (400, json!({"error": {"code": "ErrorInvalidPropertySet", "message": "no"}}));
                }
                if body["isRead"] == true && message["isRead"] == false && message["isReadReceiptRequested"] == true {
                    *sent.lock().unwrap() += 1;
                }
                message.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
                (200, message.clone())
            };
            let patch = Arc::new(patch);
            let (current, single) = (message.clone(), patch.clone());
            Mock::given(method("POST"))
                .and(path("/v1.0/$batch"))
                .respond_with(move |request: &Request| {
                    let body: Value = serde_json::from_slice(&request.body).unwrap();
                    let answer = |r: &Value| {
                        let url = r["url"].as_str().unwrap();
                        let (status, body) = match r["method"].as_str().unwrap() {
                            _ if !url.starts_with("/me/messages/m1") => {
                                (404, json!({"error": {"code": "ErrorItemNotFound"}}))
                            }
                            "GET" => (200, current.lock().unwrap().clone()),
                            _ => patch(&r["body"]),
                        };
                        json!({"id": r["id"], "status": status, "body": body})
                    };
                    let responses: Vec<Value> = body["requests"].as_array().unwrap().iter().map(answer).collect();
                    ResponseTemplate::new(200).set_body_json(json!({"responses": responses}))
                })
                .mount(&server)
                .await;
            Mock::given(method("PATCH"))
                .and(path("/v1.0/me/messages/m1"))
                .respond_with(move |request: &Request| {
                    let (status, body) = single(&serde_json::from_slice(&request.body).unwrap());
                    ResponseTemplate::new(status).set_body_json(body)
                })
                .mount(&server)
                .await;
            let current = message.clone();
            Mock::given(method("GET"))
                .and(path("/v1.0/me/messages/m1"))
                .respond_with(move |_: &Request| ResponseTemplate::new(200).set_body_json(&*current.lock().unwrap()))
                .mount(&server)
                .await;
            let current = message.clone();
            Mock::given(method("GET"))
                .and(path("/v1.0/me/messages"))
                .respond_with(move |_: &Request| {
                    ResponseTemplate::new(200).set_body_json(json!({"value": [*current.lock().unwrap()]}))
                })
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex(r"/me/messages/m1/\$value$"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(asking("frage", "bea@example.org")))
                .mount(&server)
                .await;
            Self { server, message, receipts }
        }

        async fn open(&self) -> (Arc<Kastell>, Account, Vec<Email>, Vec<(String, ReceiptRequest)>) {
            let account = outbox::tests::account(&self.server.uri());
            let kastell = outbox::tests::kastell(Store::open_in_memory().unwrap(), &account);
            let emails = kastell.open_thread(&account, "c1").await.unwrap();
            let requests = kastell.receipt_requests(&account, &emails).unwrap();
            (kastell, account, emails, requests)
        }

        /// Whether the message is read, and how many receipts went out.
        fn state(&self) -> (bool, u32) {
            (self.message.lock().unwrap()["isRead"] == true, *self.receipts.lock().unwrap())
        }
    }

    #[tokio::test]
    async fn exchange_sends_no_receipt_before_the_user_agrees() {
        let exchange = Exchange::start(false).await;
        let (kastell, account, emails, requests) = exchange.open().await;
        assert_eq!(requests.len(), 1);
        assert!(kastell.mark_opened(&account, &emails, &requests).await.unwrap().is_empty());
        assert_eq!(exchange.state(), (false, 0), "it waits for the answer");
        kastell.answer_receipt(&account, &emails[0], &requests[0].1, send()).await.unwrap();
        assert_eq!(exchange.state(), (true, 1));
        assert!(!kastell.cached_email(account.id, "m1").unwrap().unwrap().is_unread());
        // Exchange still says that the message asks for a receipt.
        let emails = kastell.open_thread(&account, "c1").await.unwrap();
        assert!(kastell.receipt_requests(&account, &emails).unwrap().is_empty());
    }

    #[tokio::test]
    async fn exchange_sends_no_receipt_the_user_does_not_want() {
        let exchange = Exchange::start(false).await;
        let (kastell, account, emails, requests) = exchange.open().await;
        kastell.answer_receipt(&account, &emails[0], &requests[0].1, ReceiptAnswer::Decline).await.unwrap();
        assert_eq!(exchange.state(), (true, 0));

        // The same if the account never sends any, or the message is marked
        // as read without opening it.
        let exchange = Exchange::start(false).await;
        let (kastell, account, emails, _) = exchange.open().await;
        kastell.set_receipts(account.id, ReceiptPolicy::Never, ReceiptPolicy::Ask).unwrap();
        let requests = kastell.receipt_requests(&account, &emails).unwrap();
        assert!(requests.is_empty());
        assert_eq!(kastell.mark_opened(&account, &emails, &requests).await.unwrap(), ["m1"]);
        assert_eq!(exchange.state(), (true, 0));
    }

    /// Kastell must not say that it sent a receipt if Exchange has not.
    #[tokio::test]
    async fn a_message_read_elsewhere_sends_no_receipt_anymore() {
        let exchange = Exchange::start(false).await;
        let (kastell, account, emails, requests) = exchange.open().await;
        exchange.message.lock().unwrap()["isRead"] = json!(true);
        let sent = kastell.answer_receipt(&account, &emails[0], &requests[0].1, send()).await;
        assert!(matches!(sent, Err(Error::ChangedElsewhere)));
        assert_eq!(exchange.state(), (true, 0));
        let emails = kastell.open_thread(&account, "c1").await.unwrap();
        assert!(kastell.receipt_requests(&account, &emails).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_message_stays_unread_if_exchange_would_send_the_receipt() {
        let exchange = Exchange::start(true).await;
        let (kastell, account, emails, requests) = exchange.open().await;
        let refused = kastell.answer_receipt(&account, &emails[0], &requests[0].1, ReceiptAnswer::Decline).await;
        assert!(refused.is_err(), "the user has to know");
        assert_eq!(exchange.state(), (false, 0));
        assert_eq!(kastell.receipt_requests(&account, &emails).unwrap().len(), 1, "and may answer again");
    }
}
