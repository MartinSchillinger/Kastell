//! Identities, drafts, uploads and sending (RFC 8621, sections 6 and 7).

use crate::jmap::client::send_with_retry;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::client::{MethodCall, check_set_errors, response_args};
use super::{Address, JmapClient, capability, keyword};
use crate::compose::Draft;
use crate::{Error, Result};

/// A sender identity (RFC 8621, section 6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub reply_to: Option<Vec<Address>>,
    #[serde(default)]
    pub bcc: Option<Vec<Address>>,
    #[serde(default)]
    pub text_signature: Option<String>,
    #[serde(default)]
    pub html_signature: Option<String>,
    #[serde(default)]
    pub may_delete: bool,
}

impl Identity {
    /// The `From` address for messages sent with this identity.
    pub fn address(&self) -> Address {
        let name = Some(self.name.trim()).filter(|n| !n.is_empty()).map(str::to_owned);
        Address { name, email: self.email.clone() }
    }
}

/// A blob stored on the server by an upload (RFC 8620, section 6.1).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedBlob {
    pub blob_id: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub size: u64,
}

/// A message handed to the server for sending, still in its undo window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentMessage {
    pub email_id: String,
    pub submission_id: String,
    /// When the server will actually send it (RFC 3339), if it said.
    pub send_at: Option<String>,
}

const MAIL: &[&str] = &[capability::CORE, capability::MAIL];
const SUBMISSION: &[&str] = &[capability::CORE, capability::MAIL, capability::SUBMISSION];

impl JmapClient {
    /// The sender identities of the primary mail account.
    pub async fn identities(&self) -> Result<Vec<Identity>> {
        let account = self.mail_account_id()?;
        let calls = [MethodCall("Identity/get".into(), json!({"accountId": account, "ids": null}), "i".into())];
        let responses = self.call(SUBMISSION, &calls).await?;
        Ok(serde_json::from_value(response_args(&responses, "i")?["list"].clone())?)
    }

    /// Creates an identity (empty id) or updates name, signature, reply-to
    /// and bcc of an existing one. Returns the identity with its id.
    pub async fn save_identity(&self, identity: &Identity) -> Result<Identity> {
        let account = self.mail_account_id()?;
        let fields = json!({
            "name": identity.name,
            "textSignature": identity.text_signature.clone().unwrap_or_default(),
            "replyTo": identity.reply_to,
            "bcc": identity.bcc,
        });
        let creating = identity.id.is_empty();
        let args = if creating {
            let mut create = fields;
            create["email"] = json!(identity.email);
            json!({"accountId": account, "create": {"i": create}})
        } else {
            json!({"accountId": account, "update": {&identity.id: fields}})
        };
        let responses = self.call(SUBMISSION, &[MethodCall("Identity/set".into(), args, "s".into())]).await?;
        let result = response_args(&responses, "s")?;
        check_set_errors(result, if creating { "notCreated" } else { "notUpdated" })?;
        let mut saved = identity.clone();
        if creating {
            saved.id = created_id(result, "i")?;
            saved.may_delete = true;
        }
        Ok(saved)
    }

    pub async fn delete_identity(&self, identity_id: &str) -> Result<()> {
        let account = self.mail_account_id()?;
        let args = json!({"accountId": account, "destroy": [identity_id]});
        let responses = self.call(SUBMISSION, &[MethodCall("Identity/set".into(), args, "s".into())]).await?;
        check_set_errors(response_args(&responses, "s")?, "notDestroyed")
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
            return Err(Error::HttpStatus { status: status.as_u16(), url: url.to_string() });
        }
        Ok(response.bytes().await?.to_vec())
    }

    /// Uploads a blob into the given account, for example a Sieve script.
    pub async fn upload_to(&self, account: &str, data: Vec<u8>, media_type: &str) -> Result<UploadedBlob> {
        let url = self.upload_url(account)?;
        let request = self.http().post(url.clone()).header("Content-Type", media_type).body(data);
        let response = self.credentials().apply(request).send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(Error::HttpStatus { status: status.as_u16(), url: url.to_string() });
        }
        Ok(response.json().await?)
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

    /// Deletes emails permanently, for example a discarded draft.
    pub async fn destroy_emails(&self, email_ids: &[String]) -> Result<()> {
        let account = self.mail_account_id()?;
        let args = json!({"accountId": account, "destroy": email_ids});
        let responses = self.call(MAIL, &[MethodCall("Email/set".into(), args, "s".into())]).await?;
        check_set_errors(response_args(&responses, "s")?, "notDestroyed")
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
        let account = self.mail_account_id()?;
        let blob = self.upload(raw, "message/rfc822").await?;
        let import = json!({
            "accountId": account,
            "emails": {"m": {
                "blobId": blob.blob_id,
                "mailboxIds": {drafts: true},
                "keywords": {keyword::SEEN: true, keyword::DRAFT: true}
            }}
        });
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

pub(super) fn created_id(result: &Value, creation_id: &str) -> Result<String> {
    result["created"][creation_id]["id"].as_str().map(str::to_owned).ok_or_else(|| Error::Jmap {
        kind: "serverFail".into(),
        description: format!("no id for created object {creation_id}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_address_skips_empty_name() {
        let identity: Identity = serde_json::from_value(json!({"id": "b", "name": "", "email": "m@x.org"})).unwrap();
        assert_eq!(identity.address(), Address { name: None, email: "m@x.org".into() });
        let named: Identity = serde_json::from_value(json!({"id": "b", "name": "Martin", "email": "m@x.org"})).unwrap();
        assert_eq!(named.address().name.as_deref(), Some("Martin"));
    }

    #[test]
    fn reads_created_ids() {
        let result = json!({"created": {"d": {"id": "e42"}}});
        assert_eq!(created_id(&result, "d").unwrap(), "e42");
        assert!(created_id(&result, "x").is_err());
    }
}
