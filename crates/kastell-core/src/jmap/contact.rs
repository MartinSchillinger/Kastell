//! Address books and contact cards (JMAP for Contacts, RFC 9610).
//!
//! Cards are JSContact objects (RFC 9553). Kastell edits only a few of
//! their properties, so a [`Contact`] keeps the whole card and changes only
//! what the user edited. Everything else a card holds survives a save.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::client::{GetResponse, response_args};
use super::{JmapClient, MethodCall, ShareRights, capability};
use crate::{Error, Result};

const USING: &[&str] = &[capability::CORE, capability::CONTACTS];

/// An address book.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressBook {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub sort_order: u32,
    #[serde(default)]
    pub my_rights: Option<AddressBookRights>,
    /// Whom the address book is shared with: principal id to rights.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_with: Option<BTreeMap<String, Value>>,
    /// The shared account the address book belongs to; empty for the
    /// user's own. Set by Kastell, not by the server.
    #[serde(rename = "kastellOwner", default, skip_serializing_if = "String::is_empty")]
    pub owner: String,
    /// The name of that account, usually the owner's address.
    #[serde(rename = "kastellOwnerName", default, skip_serializing_if = "String::is_empty")]
    pub owner_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressBookRights {
    #[serde(default)]
    pub may_write: bool,
}

impl AddressBook {
    pub fn may_write(&self) -> bool {
        self.my_rights.as_ref().is_none_or(|rights| rights.may_write)
    }
}

/// The address book new contacts go to: the default one if it may be
/// written, else the first writable one.
pub fn default_address_book(books: &[AddressBook]) -> Option<&AddressBook> {
    books.iter().find(|b| b.is_default && b.may_write()).or_else(|| books.iter().find(|b| b.may_write()))
}

/// A contact card as the server has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub id: String,
    #[serde(default)]
    pub address_book_ids: BTreeMap<String, bool>,
    /// The shared account the card belongs to; empty for the user's own.
    /// Set by Kastell, not by the server.
    #[serde(rename = "kastellOwner", default, skip_serializing_if = "String::is_empty")]
    pub owner: String,
    /// All other JSContact properties, unchanged.
    #[serde(flatten)]
    pub card: Map<String, Value>,
}

/// What an address or phone number is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Label {
    #[default]
    Other,
    Home,
    Work,
    Mobile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactEmail {
    pub address: String,
    pub label: Label,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactPhone {
    pub number: String,
    pub label: Label,
}

/// Entries of a JSContact map (`emails`, `phones`, ...), most preferred
/// first, then by key.
fn entries<'a>(card: &'a Map<String, Value>, property: &str) -> Vec<&'a Map<String, Value>> {
    let mut list: Vec<(&String, &Map<String, Value>)> = card
        .get(property)
        .and_then(Value::as_object)
        .map(|map| map.iter().filter_map(|(key, value)| value.as_object().map(|v| (key, v))).collect())
        .unwrap_or_default();
    let pref = |entry: &Map<String, Value>| entry.get("pref").and_then(Value::as_u64).unwrap_or(101);
    list.sort_by(|a, b| pref(a.1).cmp(&pref(b.1)).then(a.0.cmp(b.0)));
    list.into_iter().map(|(_, value)| value).collect()
}

fn has_flag(entry: &Map<String, Value>, property: &str, flag: &str) -> bool {
    entry.get(property).and_then(|v| v.get(flag)).and_then(Value::as_bool).unwrap_or(false)
}

fn context_label(entry: &Map<String, Value>) -> Label {
    if has_flag(entry, "contexts", "work") {
        Label::Work
    } else if has_flag(entry, "contexts", "private") {
        Label::Home
    } else {
        Label::Other
    }
}

fn str_of(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or_default().trim()
}

impl Contact {
    /// The given name and surname, from the name components.
    pub fn name_parts(&self) -> (String, String) {
        let mut given = Vec::new();
        let mut surname = Vec::new();
        let components = self.card.get("name").and_then(|n| n.get("components")).and_then(Value::as_array);
        for component in components.into_iter().flatten() {
            let value = str_of(component.get("value"));
            match str_of(component.get("kind")) {
                "given" | "given2" => given.push(value),
                "surname" | "surname2" => surname.push(value),
                _ => {}
            }
        }
        (given.join(" "), surname.join(" "))
    }

    /// The name to show: the full name, else the name components, else the
    /// organization, else the first email address.
    pub fn display_name(&self) -> String {
        let full = str_of(self.card.get("name").and_then(|n| n.get("full")));
        if !full.is_empty() {
            return full.to_owned();
        }
        let (given, surname) = self.name_parts();
        let joined = format!("{given} {surname}").trim().to_owned();
        if !joined.is_empty() {
            return joined;
        }
        if let Some(org) = self.organization() {
            return org;
        }
        self.emails().into_iter().next().map(|e| e.address).unwrap_or_default()
    }

    pub fn organization(&self) -> Option<String> {
        entries(&self.card, "organizations")
            .into_iter()
            .map(|o| str_of(o.get("name")).to_owned())
            .find(|name| !name.is_empty())
    }

    pub fn emails(&self) -> Vec<ContactEmail> {
        entries(&self.card, "emails")
            .into_iter()
            .map(|e| ContactEmail { address: str_of(e.get("address")).to_owned(), label: context_label(e) })
            .filter(|e| !e.address.is_empty())
            .collect()
    }

    /// OpenPGP keys stored in the card (JSContact `cryptoKeys`) as `data:`
    /// URIs. Keys behind web links are not fetched.
    pub fn crypto_keys(&self) -> Vec<Vec<u8>> {
        use base64::Engine;
        entries(&self.card, "cryptoKeys")
            .into_iter()
            .filter_map(|key| {
                let uri = key.get("uri")?.as_str()?;
                let (meta, data) = uri.strip_prefix("data:")?.split_once(',')?;
                if meta.ends_with(";base64") {
                    base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()
                } else {
                    Some(percent_encoding::percent_decode_str(data).collect())
                }
            })
            .collect()
    }

    pub fn phones(&self) -> Vec<ContactPhone> {
        entries(&self.card, "phones")
            .into_iter()
            .map(|p| {
                let label = if has_flag(p, "features", "mobile") { Label::Mobile } else { context_label(p) };
                ContactPhone { number: str_of(p.get("number")).to_owned(), label }
            })
            .filter(|p| !p.number.is_empty())
            .collect()
    }

    pub fn note(&self) -> String {
        entries(&self.card, "notes")
            .into_iter()
            .map(|n| str_of(n.get("note")).to_owned())
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Sorts by surname, then given name; contacts without one by the name shown.
    pub fn sort_key(&self) -> String {
        let (given, surname) = self.name_parts();
        let key = if surname.is_empty() && given.is_empty() {
            self.display_name()
        } else {
            format!("{surname} {given}").trim().to_owned()
        };
        key.to_lowercase()
    }

    /// Whether the name, organization or an email address contains the text,
    /// ignoring case. Empty text matches everything.
    pub fn matches(&self, text: &str) -> bool {
        let text = text.trim().to_lowercase();
        if text.is_empty() {
            return true;
        }
        self.display_name().to_lowercase().contains(&text)
            || self.organization().is_some_and(|o| o.to_lowercase().contains(&text))
            || self.emails().iter().any(|e| e.address.to_lowercase().contains(&text))
    }
}

/// A contact as the edit form holds it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContactDraft {
    pub given: String,
    pub surname: String,
    pub organization: String,
    pub emails: Vec<ContactEmail>,
    pub phones: Vec<ContactPhone>,
    pub note: String,
}

impl ContactDraft {
    pub fn from_contact(contact: &Contact) -> Self {
        let (given, surname) = contact.name_parts();
        let (given, surname) = if given.is_empty() && surname.is_empty() {
            // A card with only a full name: put it all in the given name.
            (str_of(contact.card.get("name").and_then(|n| n.get("full"))).to_owned(), surname)
        } else {
            (given, surname)
        };
        Self {
            given,
            surname,
            organization: contact.organization().unwrap_or_default(),
            emails: contact.emails(),
            phones: contact.phones(),
            note: contact.note(),
        }
    }

    /// Whether there is anything to save.
    pub fn is_empty(&self) -> bool {
        self.given.trim().is_empty()
            && self.surname.trim().is_empty()
            && self.organization.trim().is_empty()
            && self.emails.iter().all(|e| e.address.trim().is_empty())
            && self.phones.iter().all(|p| p.number.trim().is_empty())
            && self.note.trim().is_empty()
    }

    /// The JSContact properties the form edits. `null` removes a property.
    /// Used both to create a card and as the patch that updates one.
    pub fn properties(&self) -> Map<String, Value> {
        let given = self.given.trim();
        let surname = self.surname.trim();
        let mut components = Vec::new();
        if !given.is_empty() {
            components.push(json!({"kind": "given", "value": given}));
        }
        if !surname.is_empty() {
            components.push(json!({"kind": "surname", "value": surname}));
        }
        let full = format!("{given} {surname}").trim().to_owned();
        let name = if full.is_empty() {
            Value::Null
        } else {
            json!({"components": components, "isOrdered": true, "full": full})
        };
        let contexts = |label: Label| match label {
            Label::Work => Some(json!({"work": true})),
            Label::Home => Some(json!({"private": true})),
            Label::Other | Label::Mobile => None,
        };
        let map_or_null = |map: Map<String, Value>| if map.is_empty() { Value::Null } else { Value::Object(map) };

        let mut emails = Map::new();
        for email in self.emails.iter().filter(|e| !e.address.trim().is_empty()) {
            let mut entry = json!({"address": email.address.trim()});
            if let Some(contexts) = contexts(email.label) {
                entry["contexts"] = contexts;
            }
            emails.insert(format!("e{}", emails.len() + 1), entry);
        }
        let mut phones = Map::new();
        for phone in self.phones.iter().filter(|p| !p.number.trim().is_empty()) {
            let mut entry = json!({"number": phone.number.trim()});
            if phone.label == Label::Mobile {
                entry["features"] = json!({"mobile": true});
            } else if let Some(contexts) = contexts(phone.label) {
                entry["contexts"] = contexts;
            }
            phones.insert(format!("p{}", phones.len() + 1), entry);
        }
        let organization = self.organization.trim();
        let organizations = if organization.is_empty() { Value::Null } else { json!({"o1": {"name": organization}}) };
        let note = self.note.trim();
        let notes = if note.is_empty() { Value::Null } else { json!({"n1": {"note": note}}) };

        let mut properties = Map::new();
        properties.insert("name".into(), name);
        properties.insert("emails".into(), map_or_null(emails));
        properties.insert("phones".into(), map_or_null(phones));
        properties.insert("organizations".into(), organizations);
        properties.insert("notes".into(), notes);
        properties
    }

    /// A new card in an address book.
    pub fn new_card(&self, address_book_id: &str) -> Value {
        let mut card = Map::new();
        card.insert("@type".into(), json!("Card"));
        card.insert("version".into(), json!("1.0"));
        card.insert("addressBookIds".into(), json!({ address_book_id: true }));
        for (key, value) in self.properties() {
            if !value.is_null() {
                card.insert(key, value);
            }
        }
        Value::Object(card)
    }
}

/// Changes to contacts since a known state.
#[derive(Debug, Clone, PartialEq)]
pub struct ContactChanges {
    pub new_state: String,
    pub has_more: bool,
    pub changed: Vec<Contact>,
    pub destroyed: Vec<String>,
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_crypto_keys_from_data_uris() {
        let contact: Contact = serde_json::from_value(serde_json::json!({
            "id": "c",
            "cryptoKeys": {
                "k1": {"@type": "CryptoKey", "uri": "data:application/pgp-keys;base64,AAEC"},
                "k2": {"@type": "CryptoKey", "uri": "https://example.org/key.asc"},
                "k3": {"@type": "CryptoKey", "uri": "data:application/pgp-keys,%41B"}
            }
        }))
        .unwrap();
        let mut keys = contact.crypto_keys();
        keys.sort();
        assert_eq!(keys, [vec![0, 1, 2], b"AB".to_vec()]);
    }

    fn card(json: Value) -> Contact {
        serde_json::from_value(json).unwrap()
    }

    fn erika() -> Contact {
        card(json!({
            "id": "c1",
            "addressBookIds": {"b": true},
            "@type": "Card",
            "uid": "urn:uuid:1",
            "name": {"components": [{"kind": "given", "value": "Erika"}, {"kind": "surname", "value": "Muster"}]},
            "emails": {
                "b": {"address": "erika@home.example", "contexts": {"private": true}},
                "a": {"address": "erika@work.example", "contexts": {"work": true}, "pref": 1}
            },
            "phones": {"p": {"number": "+49 170 1", "features": {"mobile": true}}},
            "organizations": {"o": {"name": "Beispiel GmbH"}},
            "notes": {"n": {"note": "Kennt sich mit JMAP aus"}},
            "anniversaries": {"k": {"kind": "birth", "date": {"year": 1980, "month": 5, "day": 1}}}
        }))
    }

    #[test]
    fn reads_the_fields_kastell_shows() {
        let c = erika();
        assert_eq!(c.display_name(), "Erika Muster");
        assert_eq!(c.name_parts(), ("Erika".into(), "Muster".into()));
        assert_eq!(c.organization().as_deref(), Some("Beispiel GmbH"));
        // The preferred address comes first.
        assert_eq!(
            c.emails(),
            [
                ContactEmail { address: "erika@work.example".into(), label: Label::Work },
                ContactEmail { address: "erika@home.example".into(), label: Label::Home },
            ]
        );
        assert_eq!(c.phones(), [ContactPhone { number: "+49 170 1".into(), label: Label::Mobile }]);
        assert_eq!(c.note(), "Kennt sich mit JMAP aus");
        assert_eq!(c.sort_key(), "muster erika");
    }

    #[test]
    fn falls_back_for_the_name() {
        let full = card(json!({"id": "1", "name": {"full": "Dr. Max Mustermann"}}));
        assert_eq!(full.display_name(), "Dr. Max Mustermann");
        assert_eq!(ContactDraft::from_contact(&full).given, "Dr. Max Mustermann");
        let org = card(json!({"id": "2", "organizations": {"o": {"name": "ACME"}}}));
        assert_eq!(org.display_name(), "ACME");
        assert_eq!(org.sort_key(), "acme");
        let mail = card(json!({"id": "3", "emails": {"e": {"address": "x@y.example"}}}));
        assert_eq!(mail.display_name(), "x@y.example");
        assert_eq!(card(json!({"id": "4"})).display_name(), "");
    }

    #[test]
    fn matches_name_organization_and_address() {
        let c = erika();
        assert!(c.matches(""));
        assert!(c.matches("MUST"));
        assert!(c.matches("beispiel"));
        assert!(c.matches("home.example"));
        assert!(!c.matches("nobody"));
    }

    #[test]
    fn a_draft_round_trips_and_keeps_other_properties_out_of_the_patch() {
        let c = erika();
        let draft = ContactDraft::from_contact(&c);
        let patch = draft.properties();
        let mut keys: Vec<&str> = patch.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["emails", "name", "notes", "organizations", "phones"]);
        assert_eq!(patch["name"]["full"], "Erika Muster");
        assert_eq!(patch["emails"]["e1"], json!({"address": "erika@work.example", "contexts": {"work": true}}));
        assert_eq!(patch["phones"]["p1"], json!({"number": "+49 170 1", "features": {"mobile": true}}));

        // Applying the patch to the card gives the same fields back.
        let mut updated = c.clone();
        for (key, value) in patch {
            updated.card.insert(key, value);
        }
        assert_eq!(ContactDraft::from_contact(&updated), draft);
        assert!(updated.card.contains_key("anniversaries"));
    }

    #[test]
    fn empty_fields_remove_properties() {
        let draft = ContactDraft {
            given: "Max".into(),
            emails: vec![ContactEmail { address: "  ".into(), label: Label::Work }],
            ..Default::default()
        };
        let patch = draft.properties();
        assert_eq!(patch["emails"], Value::Null);
        assert_eq!(patch["organizations"], Value::Null);
        assert_eq!(patch["name"]["components"], json!([{"kind": "given", "value": "Max"}]));
        let card = draft.new_card("book");
        assert_eq!(card["addressBookIds"], json!({"book": true}));
        assert_eq!(card["@type"], "Card");
        assert!(card.get("emails").is_none());
        assert!(!draft.is_empty());
        assert!(ContactDraft::default().is_empty());
    }

    #[test]
    fn picks_a_writable_default_address_book() {
        let book = |id: &str, default: bool, write: bool| AddressBook {
            id: id.into(),
            name: id.into(),
            is_default: default,
            sort_order: 0,
            my_rights: Some(AddressBookRights { may_write: write }),
            share_with: None,
            owner: String::new(),
            owner_name: String::new(),
        };
        assert_eq!(default_address_book(&[book("a", false, true), book("b", true, true)]).unwrap().id, "b");
        assert_eq!(default_address_book(&[book("a", true, false), book("b", false, true)]).unwrap().id, "b");
        assert!(default_address_book(&[book("a", true, false)]).is_none());
    }
}
