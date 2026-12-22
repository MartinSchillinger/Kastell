//! Contact tools beyond searching: adding, changing and deleting.

use kastell_core::model::{ContactDraft, ContactEmail, ContactPhone, Label};

use super::*;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateContactArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Given (first) name.
    #[serde(default)]
    pub given: Option<String>,
    #[serde(default)]
    pub surname: Option<String>,
    #[serde(default)]
    pub organization: Option<String>,
    /// Email addresses, most important first.
    #[serde(default)]
    pub emails: Vec<String>,
    /// Phone numbers, most important first.
    #[serde(default)]
    pub phones: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateContactArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The id of a contact from search_contacts.
    pub contact_id: String,
    #[serde(default)]
    pub given: Option<String>,
    #[serde(default)]
    pub surname: Option<String>,
    #[serde(default)]
    pub organization: Option<String>,
    /// Replaces all email addresses when given.
    #[serde(default)]
    pub emails: Option<Vec<String>>,
    /// Replaces all phone numbers when given.
    #[serde(default)]
    pub phones: Option<Vec<String>>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ContactArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The id of a contact from search_contacts.
    pub contact_id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ContactSaved {
    pub contact: ContactInfo,
}

#[tool_router(router = contact_router, vis = "pub(crate)")]
impl KastellMcp {
    #[tool(description = "Add a contact to the user's own address book. Needs draft access.")]
    async fn create_contact(
        &self,
        Parameters(args): Parameters<CreateContactArgs>,
    ) -> Result<Json<ContactSaved>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let draft = ContactDraft {
            given: text(args.given),
            surname: text(args.surname),
            organization: text(args.organization),
            emails: emails(&args.emails)?,
            phones: phones(&args.phones),
            note: text(args.note),
            etag: None,
        };
        if draft.given.is_empty() && draft.surname.is_empty() && draft.organization.is_empty() {
            return Err("The contact needs a name or an organization.".into());
        }
        let contact = self.core.save_contact(&account, None, &draft).await.map_err(error)?;
        let books = self.core.cached_address_books(account.id).map_err(error)?;
        Ok(Json(ContactSaved { contact: contact_info(&contact, &books) }))
    }

    #[tool(description = "Change a contact. Only the fields given change; emails and phones replace the \
        old lists. Needs draft access.")]
    async fn update_contact(
        &self,
        Parameters(args): Parameters<UpdateContactArgs>,
    ) -> Result<Json<ContactSaved>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let contact = self.contact(&account, &args.contact_id).await?;
        let mut draft = ContactDraft::from_contact(&contact);
        if let Some(given) = args.given {
            draft.given = given.trim().to_owned();
        }
        if let Some(surname) = args.surname {
            draft.surname = surname.trim().to_owned();
        }
        if let Some(organization) = args.organization {
            draft.organization = organization.trim().to_owned();
        }
        if let Some(list) = &args.emails {
            draft.emails = emails(list)?;
        }
        if let Some(list) = &args.phones {
            draft.phones = phones(list);
        }
        if let Some(note) = args.note {
            draft.note = note.trim().to_owned();
        }
        if draft.given.is_empty() && draft.surname.is_empty() && draft.organization.is_empty() {
            return Err("The contact needs a name or an organization.".into());
        }
        let saved =
            self.core.save_contact_in(&account, &contact.owner, Some(&contact.id), &draft).await.map_err(error)?;
        let books = self.core.cached_address_books(account.id).map_err(error)?;
        Ok(Json(ContactSaved { contact: contact_info(&saved, &books) }))
    }

    #[tool(description = "Ask to delete a contact. Needs draft access. The user must confirm in the Kastell \
        window; this waits up to five minutes.")]
    async fn delete_contact(&self, Parameters(args): Parameters<ContactArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let contact = self.contact(&account, &args.contact_id).await?;
        let name = contact.display_name();
        self.confirmed(&account, Action::DeleteContact { contact_id: args.contact_id.clone(), name: name.clone() })
            .await?;
        self.core.delete_contact_in(&account, &contact.owner, &contact.id).await.map_err(error)?;
        Ok(Json(Done { result: format!("Deleted the contact \"{name}\".") }))
    }
}

impl KastellMcp {
    /// A contact by its key from search_contacts, brought up to date first.
    async fn contact(&self, account: &Account, key: &str) -> Result<Contact, String> {
        self.core.sync_contacts(account).await.map_err(error)?;
        let (owner, id) = split_key(key.trim());
        self.core
            .cached_contacts(account.id)
            .map_err(error)?
            .into_iter()
            .find(|c| c.owner == owner && c.id == id)
            .ok_or_else(|| format!("There is no contact {key}. Use search_contacts."))
    }
}

fn text(value: Option<String>) -> String {
    value.unwrap_or_default().trim().to_owned()
}

fn emails(list: &[String]) -> Result<Vec<ContactEmail>, String> {
    list.iter()
        .map(|e| e.trim())
        .filter(|e| !e.is_empty())
        .map(|e| {
            let parsed = addresses(e)?;
            match parsed.as_slice() {
                [one] => Ok(ContactEmail { address: one.email.clone(), label: Label::default() }),
                _ => Err(format!("Invalid email address: {e}")),
            }
        })
        .collect()
}

fn phones(list: &[String]) -> Vec<ContactPhone> {
    list.iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| ContactPhone { number: p.to_owned(), label: Label::default() })
        .collect()
}
