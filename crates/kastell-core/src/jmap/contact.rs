//! Address books and contact cards over JMAP for Contacts (RFC 9610). The
//! types are in [`crate::model`].

use serde_json::{Value, json};

use super::client::{GetResponse, response_args};
use super::{JmapClient, MethodCall, ShareRights, capability};
use crate::model::contact::*;
use crate::{Error, Result};

const USING: &[&str] = &[capability::CORE, capability::CONTACTS];

impl JmapClient {
    /// The id of the primary contacts account, if the server has contacts.
    pub fn contacts_account_id(&self) -> Result<String> {
        if let Some(owner) = &self.shared_owner {
            return Ok(owner.clone());
        }
        self.session()
            .primary_account(capability::CONTACTS)
            .map(str::to_owned)
            .ok_or_else(|| Error::MissingCapability(capability::CONTACTS.into()))
    }

    pub async fn address_books(&self) -> Result<Vec<AddressBook>> {
        let account = self.contacts_account_id()?;
        let mut books: Vec<AddressBook> = self.get_all(USING, "AddressBook/get", &account).await?;
        books.sort_by(|a, b| {
            b.is_default.cmp(&a.is_default).then(a.sort_order.cmp(&b.sort_order)).then(a.name.cmp(&b.name))
        });
        Ok(books)
    }

    /// Every contact card and the state to sync on from.
    pub async fn all_contacts(&self) -> Result<(String, Vec<Contact>)> {
        let account = self.contacts_account_id()?;
        let calls = [MethodCall("ContactCard/get".into(), json!({"accountId": account, "ids": null}), "g".into())];
        let responses = self.call(USING, &calls).await?;
        let args = response_args(&responses, "g")?;
        let state = args["state"].as_str().unwrap_or_default().to_owned();
        let cards: GetResponse<Contact> = serde_json::from_value(args.clone())?;
        Ok((state, cards.list))
    }

    /// Cards some ids name, as far as they still exist.
    pub async fn contacts(&self, ids: &[String]) -> Result<Vec<Contact>> {
        let account = self.contacts_account_id()?;
        let calls = [MethodCall("ContactCard/get".into(), json!({"accountId": account, "ids": ids}), "g".into())];
        let responses = self.call(USING, &calls).await?;
        let cards: GetResponse<Contact> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
        Ok(cards.list)
    }

    /// What changed since a state, with the created and updated cards.
    pub async fn contact_changes(&self, since_state: &str, max_changes: u64) -> Result<ContactChanges> {
        let account = self.contacts_account_id()?;
        let get = |path: &str, id: &str| {
            MethodCall(
                "ContactCard/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "c", "name": "ContactCard/changes", "path": path}
                }),
                id.into(),
            )
        };
        let calls = [
            MethodCall(
                "ContactCard/changes".into(),
                json!({"accountId": account, "sinceState": since_state, "maxChanges": max_changes}),
                "c".into(),
            ),
            get("/created", "n"),
            get("/updated", "u"),
        ];
        let responses = self.call(USING, &calls).await?;
        let changes = response_args(&responses, "c")?;
        let created: GetResponse<Contact> = serde_json::from_value(response_args(&responses, "n")?.clone())?;
        let updated: GetResponse<Contact> = serde_json::from_value(response_args(&responses, "u")?.clone())?;
        Ok(ContactChanges {
            new_state: changes["newState"].as_str().unwrap_or_default().to_owned(),
            has_more: changes["hasMoreChanges"].as_bool().unwrap_or(false),
            changed: created.list.into_iter().chain(updated.list).collect(),
            destroyed: serde_json::from_value(changes["destroyed"].clone()).unwrap_or_default(),
        })
    }

    /// Creates a card and returns its id.
    pub async fn create_contact(&self, address_book_id: &str, draft: &ContactDraft) -> Result<String> {
        let account = self.contacts_account_id()?;
        let call = MethodCall(
            "ContactCard/set".into(),
            json!({"accountId": account, "create": {"new": draft.new_card(address_book_id)}}),
            "s".into(),
        );
        let responses = self.call(USING, &[call]).await?;
        let args = response_args(&responses, "s")?;
        if let Some(error) = args["notCreated"].get("new") {
            return Err(set_error(error));
        }
        args["created"]["new"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Jmap { kind: "serverFail".into(), description: "no id for new contact".into() })
    }

    /// Replaces the properties the form edits; the rest of the card stays.
    pub async fn update_contact(&self, id: &str, draft: &ContactDraft) -> Result<()> {
        let account = self.contacts_account_id()?;
        let call = MethodCall(
            "ContactCard/set".into(),
            json!({"accountId": account, "update": { id: draft.properties() }}),
            "s".into(),
        );
        let responses = self.call(USING, &[call]).await?;
        match response_args(&responses, "s")?["notUpdated"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    pub async fn destroy_contact(&self, id: &str) -> Result<()> {
        let account = self.contacts_account_id()?;
        let call = MethodCall("ContactCard/set".into(), json!({"accountId": account, "destroy": [id]}), "s".into());
        let responses = self.call(USING, &[call]).await?;
        match response_args(&responses, "s")?["notDestroyed"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    /// Shares an address book with a principal, or changes or ends
    /// (`None`) sharing it with them.
    pub async fn share_address_book(&self, id: &str, principal: &str, rights: Option<ShareRights>) -> Result<()> {
        let account = self.contacts_account_id()?;
        let value = rights.map_or(Value::Null, address_book_rights);
        let path = format!("shareWith/{}", principal.replace('~', "~0").replace('/', "~1"));
        let call = MethodCall(
            "AddressBook/set".into(),
            json!({"accountId": account, "update": { id: { path: value } }}),
            "s".into(),
        );
        let responses = self.call(USING, &[call]).await?;
        match response_args(&responses, "s")?["notUpdated"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }
}

/// The JMAP `AddressBookRights` object for `shareWith`.
pub fn address_book_rights(rights: ShareRights) -> Value {
    let write = rights == ShareRights::Write;
    json!({"mayRead": true, "mayWrite": write, "mayShare": false, "mayDelete": false})
}

/// Reads rights from an address book's `shareWith`.
pub fn read_address_book_rights(value: &Value) -> ShareRights {
    if value["mayWrite"].as_bool() == Some(true) { ShareRights::Write } else { ShareRights::Read }
}

fn set_error(error: &Value) -> Error {
    Error::Jmap {
        kind: error["type"].as_str().unwrap_or("serverFail").to_owned(),
        description: error["description"].as_str().unwrap_or_default().to_owned(),
    }
}
