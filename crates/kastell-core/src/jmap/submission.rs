//! Identities, drafts, uploads and sending (RFC 8621, sections 6 and 7).

use crate::jmap::client::send_with_retry;
use serde_json::{Value, json};

use super::client::{Change, MethodCall, as_stored, check_set_errors, response_args, retry_when_outdated};
use super::{JmapClient, capability, keyword};
use crate::backend::OutgoingReceipt;
use crate::compose::Draft;
use crate::model::submission::*;
use crate::{Error, Result};

const MAIL: &[&str] = &[capability::CORE, capability::MAIL];
const SUBMISSION: &[&str] = &[capability::CORE, capability::MAIL, capability::SUBMISSION];

impl JmapClient {
    /// The sender identities of the primary mail account.
    pub async fn identities(&self) -> Result<Vec<Identity>> {
        Ok(self.identities_and_state().await?.0)
    }

    async fn identities_and_state(&self) -> Result<(Vec<Identity>, Value)> {
        let account = self.mail_account_id()?;
        let calls = [MethodCall("Identity/get".into(), json!({"accountId": account, "ids": null}), "i".into())];
        let responses = self.call(SUBMISSION, &calls).await?;
        let answer = response_args(&responses, "i")?;
        Ok((serde_json::from_value(answer["list"].clone())?, answer["state"].clone()))
    }

    /// Creates an identity. Returns it as the server has it, with its id.
    pub async fn create_identity(&self, identity: &Identity) -> Result<Identity> {
        let account = self.mail_account_id()?;
        let mut create = identity_fields(identity);
        create["email"] = json!(identity.email);
        let args = json!({"accountId": account, "create": {"i": create}});
        let responses = self.call(SUBMISSION, &[MethodCall("Identity/set".into(), args, "s".into())]).await?;
        let result = response_args(&responses, "s")?;
        check_set_errors(result, "notCreated")?;
        let saved = Identity { id: created_id(result, "i")?, may_delete: true, ..identity.clone() };
        Ok(self.stored_identity(saved, &result["newState"]).await)
    }

    /// Updates name, signature, reply-to and bcc of an identity, unless the
    /// server's version is no longer `seen`. Returns the server's version
    /// afterwards.
    pub async fn update_identity(&self, identity: &Identity, seen: &Identity) -> Result<Identity> {
        let account = self.mail_account_id()?;
        let new_state = retry_when_outdated(|| async {
            let (identities, state) = self.identities_and_state().await?;
            if identities.iter().find(|i| i.id == identity.id) != Some(seen) {
                return Err(Error::ChangedElsewhere);
            }
            let update = json!({&identity.id: identity_fields(identity)});
            let args = json!({"accountId": account, "ifInState": state, "update": update});
            let responses = self.call(SUBMISSION, &[MethodCall("Identity/set".into(), args, "s".into())]).await?;
            let result = response_args(&responses, "s")?;
            check_set_errors(result, "notUpdated")?;
            Ok(result["newState"].clone())
        })
        .await?;
        Ok(self.stored_identity(identity.clone(), &new_state).await)
    }

    /// The identity `sent` as the server has it since the change that led to
    /// `new_state`.
    async fn stored_identity(&self, sent: Identity, new_state: &Value) -> Identity {
        let stored = as_stored(self.identities_and_state().await, new_state);
        stored.and_then(|list| list.into_iter().find(|i| i.id == sent.id)).unwrap_or(sent)
    }

    /// Deletes an identity, unless the server's version is no longer `seen`.
    pub async fn delete_identity(&self, seen: &Identity) -> Result<()> {
        let account = self.mail_account_id()?;
        retry_when_outdated(|| async {
            let (identities, state) = self.identities_and_state().await?;
            if !identities.contains(seen) {
                return Err(Error::ChangedElsewhere);
            }
            let args = json!({"accountId": account, "ifInState": state, "destroy": [seen.id]});
            let responses = self.call(SUBMISSION, &[MethodCall("Identity/set".into(), args, "s".into())]).await?;
            check_set_errors(response_args(&responses, "s")?, "notDestroyed")
        })
        .await
    }

    /// Uploads a file for use as an attachment.
    pub async fn upload(&self, data: Vec<u8>, media_type: &str) -> Result<UploadedBlob> {
        let account = self.mail_account_id()?;
        self.upload_to(&account, data, media_type).await
    }

    /// Downloads a blob of the mail account, such as an attachment.
    pub async fn download(&self, blob_id: &str, media_type: &str, name: &str) -> Result<Vec<u8>> {
        let account = self.mail_account_id()?;
        let url = self.download_url(&account, blob_id, media_type, name)?;
        let response = send_with_retry(|| self.credentials().apply(self.http().get(url.clone()))).await?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(Error::from_status(status.as_u16(), url.to_string()));
        }
        Ok(response.bytes().await?.to_vec())
    }

    /// Uploads a blob into the given account, for example a Sieve script.
    pub async fn upload_to(&self, account: &str, data: Vec<u8>, media_type: &str) -> Result<UploadedBlob> {
        let url = self.upload_url(account)?;
        let request = |http: &reqwest::Client| {
            self.credentials().apply(http.post(url.clone()).header("Content-Type", media_type))
        };
        let answer = self.http().upload(data, request).await?;
        let status = answer.status;
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(Error::from_status(status.as_u16(), url.to_string()));
        }
        Ok(serde_json::from_slice(&answer.body)?)
    }

    /// Saves a draft in the drafts mailbox and returns its new id. The
    /// previously saved version is replaced, since emails are immutable.
    pub async fn save_draft(&self, draft: &Draft, drafts_mailbox: &str) -> Result<String> {
        let account = self.mail_account_id()?;
        let mut args = json!({"accountId": account, "create": {"d": draft.to_email_object(drafts_mailbox, true)}});
        if let Some(old) = &draft.saved_as {
            args["destroy"] = json!([old]);
        }
        let responses = self.call(MAIL, &[MethodCall("Email/set".into(), args, "s".into())]).await?;
        let result = response_args(&responses, "s")?;
        check_set_errors(result, "notCreated")?;
        created_id(result, "d")
    }

    /// Saves a draft that is already a complete message, such as an
    /// encrypted one, in place of the saved one and returns its new id.
    pub async fn save_raw_draft(&self, raw: Vec<u8>, draft: &Draft, drafts_mailbox: &str) -> Result<String> {
        let import = self.import_draft(raw, drafts_mailbox).await?;
        let responses = self.call(MAIL, &[MethodCall("Email/import".into(), import, "e".into())]).await?;
        let result = response_args(&responses, "e")?;
        check_set_errors(result, "notCreated")?;
        let id = created_id(result, "m")?;
        // Email/import cannot destroy, so the old draft goes afterwards.
        if let Some(old) = &draft.saved_as
            && *old != id
            && let Err(error) = self.destroy_emails(std::slice::from_ref(old)).await
        {
            // The text is safe in the new draft; at worst there are two.
            tracing::warn!(%error, "the previous version of a draft stayed on the server");
        }
        Ok(id)
    }

    /// Uploads a complete message and returns the arguments that import it
    /// into drafts as `m`.
    async fn import_draft(&self, raw: Vec<u8>, drafts: &str) -> Result<Value> {
        let account = self.mail_account_id()?;
        let blob = self.upload(raw, "message/rfc822").await?;
        Ok(json!({
            "accountId": account,
            "emails": {"m": {
                "blobId": blob.blob_id,
                "mailboxIds": {drafts: true},
                "keywords": {keyword::SEEN: true, keyword::DRAFT: true}
            }}
        }))
    }

    /// Deletes emails permanently, for example a discarded draft.
    pub async fn destroy_emails(&self, email_ids: &[String]) -> Result<()> {
        let args = json!({"accountId": self.mail_account_id()?});
        self.set_in_blocks(MAIL, "Email/set", &args, Change::Destroy(email_ids.to_vec())).await
    }

    /// Sends a message. The server holds it for `hold_secs` seconds so that
    /// sending can be undone with [`JmapClient::cancel_send`]. On success the
    /// email moves from drafts to sent; the saved draft is replaced.
    pub async fn send(&self, draft: &Draft, drafts: &str, sent: &str, hold_secs: u32) -> Result<SentMessage> {
        let account = self.mail_account_id()?;
        let mut create = json!({"m": draft.to_email_object(drafts, true)});
        create["m"]["keywords"][keyword::SEEN] = json!(true);
        let mut email_args = json!({"accountId": account, "create": create});
        if let Some(old) = &draft.saved_as {
            email_args["destroy"] = json!([old]);
        }
        let email_call = MethodCall("Email/set".into(), email_args, "e".into());
        self.submit(email_call, draft, drafts, sent, hold_secs).await
    }

    /// Sends a message that is already complete, such as a signed or
    /// encrypted one: it is uploaded, imported into drafts and submitted
    /// like [`JmapClient::send`]. `draft` gives the identity, the envelope
    /// and the saved draft to replace.
    pub async fn send_raw(
        &self,
        raw: Vec<u8>,
        draft: &Draft,
        drafts: &str,
        sent: &str,
        hold_secs: u32,
    ) -> Result<SentMessage> {
        let import = self.import_draft(raw, drafts).await?;
        let email_call = MethodCall("Email/import".into(), import, "e".into());
        let sent_message = self.submit(email_call, draft, drafts, sent, hold_secs).await;
        // Email/import cannot destroy, so the old draft goes afterwards.
        if sent_message.is_ok()
            && let Some(old) = &draft.saved_as
        {
            self.destroy_emails(std::slice::from_ref(old)).await.ok();
        }
        sent_message
    }

    /// Sends a read receipt. The server needs it as an email to submit it;
    /// that is deleted again.
    pub async fn send_receipt(&self, receipt: &OutgoingReceipt, drafts: &str) -> Result<()> {
        let account = self.mail_account_id()?;
        let import = self.import_draft(receipt.raw.clone(), drafts).await?;
        let rcpt_to: Vec<Value> = receipt.to.iter().map(|email| json!({"email": email})).collect();
        let submit = json!({
            "accountId": account,
            "create": {"s": {
                "identityId": receipt.identity_id,
                "emailId": "#m",
                "envelope": {"mailFrom": {"email": receipt.from}, "rcptTo": rcpt_to}
            }},
            "onSuccessDestroyEmail": ["#s"]
        });
        let calls = [
            MethodCall("Email/import".into(), import, "e".into()),
            MethodCall("EmailSubmission/set".into(), submit, "s".into()),
        ];
        let responses = self.call(SUBMISSION, &calls).await?;
        let email = response_args(&responses, "e")?;
        check_set_errors(email, "notCreated")?;
        let id = created_id(email, "m")?;
        let sent = response_args(&responses, "s").and_then(|sent| check_set_errors(sent, "notCreated"));
        if sent.is_err()
            && let Err(error) = self.destroy_emails(&[id]).await
        {
            tracing::warn!(%error, "a receipt that was not sent stayed in drafts");
        }
        sent
    }

    /// Runs `email_call` (which creates the email `m`) together with the
    /// submission of that email.
    async fn submit(
        &self,
        email_call: MethodCall,
        draft: &Draft,
        drafts: &str,
        sent: &str,
        hold_secs: u32,
    ) -> Result<SentMessage> {
        let account = self.mail_account_id()?;
        let from = draft.from.as_ref().ok_or_else(|| Error::Jmap {
            kind: "invalidProperties".into(),
            description: "a message needs a sender".into(),
        })?;
        let mut mail_from = json!({"email": from.email});
        if hold_secs > 0 {
            mail_from["parameters"] = json!({"HOLDFOR": hold_secs.to_string()});
        }
        let rcpt_to: Vec<Value> = draft.recipients().map(|a| json!({"email": a.email})).collect();
        let calls = [
            email_call,
            MethodCall(
                "EmailSubmission/set".into(),
                json!({
                    "accountId": account,
                    "create": {"s": {
                        "identityId": draft.identity_id,
                        "emailId": "#m",
                        "envelope": {"mailFrom": mail_from, "rcptTo": rcpt_to}
                    }},
                    "onSuccessUpdateEmail": {"#s": {
                        format!("mailboxIds/{drafts}"): null,
                        format!("mailboxIds/{sent}"): true,
                        format!("keywords/{}", keyword::DRAFT): null
                    }}
                }),
                "s".into(),
            ),
        ];
        let responses = self.call(SUBMISSION, &calls).await?;
        let email = response_args(&responses, "e")?;
        check_set_errors(email, "notCreated")?;
        let email_id = created_id(email, "m")?;
        let submission = response_args(&responses, "s")?;
        if let Err(error) = check_set_errors(submission, "notCreated") {
            // The message stays in drafts; tell the caller its new id.
            return Err(Error::NotSent { draft_id: email_id, source: Box::new(error) });
        }
        Ok(SentMessage {
            email_id,
            submission_id: created_id(submission, "s")?,
            send_at: submission["created"]["s"]["sendAt"].as_str().map(str::to_owned),
        })
    }

    /// Cancels a held message and moves it back to drafts. Fails with
    /// `cannotUnsend` once the server has sent it.
    pub async fn cancel_send(&self, sent: &SentMessage, drafts: &str, sent_mailbox: &str) -> Result<()> {
        let account = self.mail_account_id()?;
        // Two requests: the email may only move back if the cancel worked.
        let cancel = MethodCall(
            "EmailSubmission/set".into(),
            json!({"accountId": account, "update": {&sent.submission_id: {"undoStatus": "canceled"}}}),
            "u".into(),
        );
        let responses = self.call(SUBMISSION, &[cancel]).await?;
        check_set_errors(response_args(&responses, "u")?, "notUpdated")?;
        let move_back = MethodCall(
            "Email/set".into(),
            json!({"accountId": account, "update": {&sent.email_id: {
                format!("mailboxIds/{sent_mailbox}"): null,
                format!("mailboxIds/{drafts}"): true,
                format!("keywords/{}", keyword::DRAFT): true
            }}}),
            "e".into(),
        );
        let responses = self.call(MAIL, &[move_back]).await?;
        check_set_errors(response_args(&responses, "e")?, "notUpdated")
    }
}

/// What Kastell sets of an identity.
fn identity_fields(identity: &Identity) -> Value {
    json!({
        "name": identity.name,
        "textSignature": identity.text_signature.clone().unwrap_or_default(),
        // Empty for a signature without formatting, so that no earlier
        // version stays on the server.
        "htmlSignature": identity.html_signature.clone().unwrap_or_default(),
        "replyTo": identity.reply_to,
        "bcc": identity.bcc,
    })
}

pub(super) fn created_id(result: &Value, creation_id: &str) -> Result<String> {
    result["created"][creation_id]["id"].as_str().map(str::to_owned).ok_or_else(|| Error::Jmap {
        kind: "serverFail".into(),
        description: format!("no id for created object {creation_id}"),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    use super::*;
    use crate::jmap::Credentials;
    use crate::model::Address;

    #[test]
    fn identity_address_skips_empty_name() {
        let identity: Identity = serde_json::from_value(json!({"id": "b", "name": "", "email": "m@x.org"})).unwrap();
        assert_eq!(identity.address(), Address { name: None, email: "m@x.org".into() });
        let named: Identity = serde_json::from_value(json!({"id": "b", "name": "Martin", "email": "m@x.org"})).unwrap();
        assert_eq!(named.address().name.as_deref(), Some("Martin"));
    }

    /// A server that holds the identities `list` and writes down what is
    /// changed.
    async fn identity_server(list: Value) -> (MockServer, JmapClient, Arc<Mutex<Vec<Value>>>) {
        let server = MockServer::start().await;
        let session = json!({
            "capabilities": {}, "primaryAccounts": {capability::MAIL: "m"}, "username": "a",
            "accounts": {"m": {"name": "a", "isPersonal": true, "isReadOnly": false, "accountCapabilities": {}}},
            "apiUrl": format!("{}/api", server.uri()), "downloadUrl": "", "uploadUrl": "", "eventSourceUrl": "",
            "state": "1"
        });
        Mock::given(path("/session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(session))
            .mount(&server)
            .await;
        let changes = Arc::new(Mutex::new(Vec::new()));
        let sent = changes.clone();
        Mock::given(path("/api"))
            .respond_with(move |request: &Request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let call = &body["methodCalls"][0];
                let args = if call[0] == "Identity/get" {
                    json!({"accountId": "m", "state": "7", "list": list})
                } else {
                    sent.lock().unwrap().push(call[1].clone());
                    json!({"accountId": "m", "created": {"i": {"id": "new"}}})
                };
                let answer = json!({"methodResponses": [[call[0], args, call[2]]], "sessionState": "1"});
                ResponseTemplate::new(200).set_body_json(answer)
            })
            .mount(&server)
            .await;
        let url = format!("{}/session", server.uri()).parse().unwrap();
        let credentials = Credentials::Bearer(uuid::Uuid::new_v4().to_string());
        let client = JmapClient::connect(reqwest::Client::new(), &url, credentials).await.unwrap();
        (server, client, changes)
    }

    /// The copy the server needed for sending goes, whatever happened.
    #[tokio::test]
    async fn a_refused_receipt_leaves_nothing_in_drafts() {
        for refused in [false, true] {
            let server = MockServer::start().await;
            let session = json!({
                "capabilities": {}, "primaryAccounts": {capability::MAIL: "m"}, "username": "a",
                "accounts": {"m": {"name": "a", "isPersonal": true, "isReadOnly": false, "accountCapabilities": {}}},
                "apiUrl": format!("{}/api", server.uri()), "downloadUrl": "", "eventSourceUrl": "", "state": "1",
                "uploadUrl": format!("{}/upload", server.uri())
            });
            Mock::given(path("/session"))
                .respond_with(ResponseTemplate::new(200).set_body_json(session))
                .mount(&server)
                .await;
            Mock::given(path("/upload"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"blobId": "b", "type": "message/rfc822", "size": 1})),
                )
                .mount(&server)
                .await;
            let calls = Arc::new(Mutex::new(Vec::new()));
            let log = calls.clone();
            Mock::given(path("/api"))
                .respond_with(move |request: &Request| {
                    let body: Value = serde_json::from_slice(&request.body).unwrap();
                    let answer = |call: &Value| {
                        log.lock().unwrap().push((call[0].as_str().unwrap().to_owned(), call[1].clone()));
                        let args = match call[0].as_str().unwrap() {
                            "Email/import" => json!({"created": {"m": {"id": "copy"}}}),
                            "EmailSubmission/set" if refused => {
                                json!({"notCreated": {"s": {"type": "forbiddenToSend"}}})
                            }
                            "EmailSubmission/set" => json!({"created": {"s": {"id": "sent"}}}),
                            _ => json!({"destroyed": ["copy"]}),
                        };
                        json!([call[0], args, call[2]])
                    };
                    let answers: Vec<Value> = body["methodCalls"].as_array().unwrap().iter().map(answer).collect();
                    ResponseTemplate::new(200).set_body_json(json!({"methodResponses": answers, "sessionState": "1"}))
                })
                .mount(&server)
                .await;
            let url = format!("{}/session", server.uri()).parse().unwrap();
            let credentials = Credentials::Bearer(uuid::Uuid::new_v4().to_string());
            let client = JmapClient::connect(reqwest::Client::new(), &url, credentials).await.unwrap();
            let receipt = OutgoingReceipt {
                email_id: "e".into(),
                identity_id: "i".into(),
                from: "ada@example.org".into(),
                to: vec!["bea@example.org".into()],
                raw: b"Subject: Gelesen\r\n\r\n".to_vec(),
            };
            assert_eq!(client.send_receipt(&receipt, "drafts").await.is_err(), refused);
            let calls = calls.lock().unwrap();
            assert_eq!(calls[1].1["onSuccessDestroyEmail"], json!(["#s"]));
            assert_eq!(calls[1].1["create"]["s"]["envelope"]["rcptTo"], json!([{"email": "bea@example.org"}]));
            match refused {
                true => assert_eq!((calls[2].0.as_str(), &calls[2].1["destroy"]), ("Email/set", &json!(["copy"]))),
                false => assert_eq!(calls.len(), 2),
            }
        }
    }

    #[tokio::test]
    async fn formatted_signatures_reach_the_server() {
        let old = json!({"id": "b", "name": "Ada", "email": "a@x.org", "htmlSignature": "<i>Ada</i>"});
        let (_server, client, changes) = identity_server(json!([old])).await;
        let seen = client.identities().await.unwrap().remove(0);
        let mut identity = seen.clone();
        identity.text_signature = Some("Ada".into());
        identity.html_signature = Some("<b>Ada</b>".into());
        client.update_identity(&identity, &seen).await.unwrap();
        client.create_identity(&Identity { id: String::new(), ..identity.clone() }).await.unwrap();
        // Plain text now: the formatted one must not stay behind.
        identity.html_signature = None;
        client.update_identity(&identity, &seen).await.unwrap();
        let changes = changes.lock().unwrap();
        assert_eq!(changes[0]["update"]["b"]["htmlSignature"], "<b>Ada</b>");
        assert_eq!(changes[1]["create"]["i"]["htmlSignature"], "<b>Ada</b>");
        assert_eq!(changes[2]["update"]["b"]["htmlSignature"], "");
    }

    #[test]
    fn reads_created_ids() {
        let result = json!({"created": {"d": {"id": "e42"}}});
        assert_eq!(created_id(&result, "d").unwrap(), "e42");
        assert!(created_id(&result, "x").is_err());
    }
}
