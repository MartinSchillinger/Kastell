//! The account's storage on the server: how much space it may use (JMAP
//! Quotas, RFC 9425) and whether the server encrypts stored mail with the
//! user's own public key (Stalwart's encryption at rest).
//!
//! Encryption at rest is a Stalwart extension (`urn:stalwart:jmap`): the
//! user uploads an OpenPGP key or S/MIME certificate as an `x:PublicKey`,
//! and `x:AccountSettings` names it. From then on Stalwart encrypts every
//! message it stores for the account, so only the holder of the secret key
//! can read them. Kastell decrypts them like any other encrypted mail.

use serde::Deserialize;
use serde_json::{Value, json};

use super::client::{check_set_errors, response_args};
use super::{JmapClient, MethodCall, capability};
use crate::model::Quota;
use crate::{Error, Result};

/// Whether the server stores the account's mail encrypted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageEncryption {
    /// The server cannot do it (not Stalwart, or too old).
    Unsupported,
    Disabled,
    /// Kastell had turned it on, but the server stores mail unencrypted
    /// again, for example after Stalwart 1.0.2 reset it on the upgrade.
    TurnedOff,
    /// Mail is encrypted to this key: its fingerprints (upper-case hex) and
    /// the server's description of the key type, for example
    /// "OpenPGP v4: X25519".
    Enabled {
        fingerprints: Vec<String>,
        key_type: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublicKey {
    id: String,
    #[serde(default)]
    fingerprints: Vec<String>,
    #[serde(default)]
    key_type: String,
}

const SETTINGS: &str = "singleton";

impl JmapClient {
    fn stalwart_account(&self) -> Option<String> {
        self.session().primary_account(capability::STALWART).map(str::to_owned)
    }

    /// The storage limits of the mail account. Empty if the server has none.
    pub async fn quotas(&self) -> Result<Vec<Quota>> {
        let Some(account) = self.session().primary_account(capability::QUOTA).map(str::to_owned) else {
            return Ok(Vec::new());
        };
        // Stalwart only lists quotas for the data types named in `using`.
        let mut using = vec![capability::CORE, capability::QUOTA, capability::MAIL];
        if self.session().has_capability(capability::FILENODE) {
            using.push(capability::FILENODE);
        }
        let call = MethodCall("Quota/get".into(), json!({"accountId": account}), "q".into());
        let responses = self.call(&using, &[call]).await?;
        let list = response_args(&responses, "q")?["list"].clone();
        let quotas: Vec<Quota> = serde_json::from_value(list)?;
        // Only byte quotas: Stalwart also knows counts of messages.
        Ok(quotas.into_iter().filter(|q| q.resource_type == "octets").collect())
    }

    /// Whether, and with which key, the server encrypts stored mail.
    pub async fn storage_encryption(&self) -> Result<StorageEncryption> {
        let Some(account) = self.stalwart_account() else {
            return Ok(StorageEncryption::Unsupported);
        };
        let using = [capability::CORE, capability::STALWART];
        let call = MethodCall(
            "x:AccountSettings/get".into(),
            json!({"accountId": account, "ids": [SETTINGS], "properties": ["encryptionAtRest"]}),
            "g".into(),
        );
        let responses = match self.call(&using, &[call]).await {
            Err(Error::Jmap { kind, .. }) if kind == "unknownMethod" || kind == "forbidden" => {
                return Ok(StorageEncryption::Unsupported);
            }
            other => other?,
        };
        let args = response_args(&responses, "g")?;
        let Some(setting) = args["list"].get(0).map(|s| &s["encryptionAtRest"]) else {
            return Ok(StorageEncryption::Unsupported);
        };
        if setting["@type"] != "Enabled" {
            return Ok(StorageEncryption::Disabled);
        }
        let key_id = setting["publicKey"].as_str().unwrap_or_default();
        let key = self.public_keys(&account).await?.into_iter().find(|key| key.id == key_id);
        Ok(StorageEncryption::Enabled {
            fingerprints: key.as_ref().map(|k| k.fingerprints.clone()).unwrap_or_default(),
            key_type: key.map(|k| k.key_type).unwrap_or_default(),
        })
    }

    async fn public_keys(&self, account: &str) -> Result<Vec<PublicKey>> {
        let using = [capability::CORE, capability::STALWART];
        let call = MethodCall(
            "x:PublicKey/get".into(),
            json!({"accountId": account, "properties": ["fingerprints", "keyType"]}),
            "k".into(),
        );
        let responses = self.call(&using, &[call]).await?;
        Ok(serde_json::from_value(response_args(&responses, "k")?["list"].clone())?)
    }

    /// Lets the server encrypt all mail it stores from now on to `key`: an
    /// armored OpenPGP public key or a PEM S/MIME certificate whose
    /// fingerprint is `fingerprint`. A key the server already has is reused.
    pub async fn enable_storage_encryption(&self, key: &str, fingerprint: &str, description: &str) -> Result<()> {
        let account = self.stalwart_account().ok_or_else(|| Error::MissingCapability(capability::STALWART.into()))?;
        let using = [capability::CORE, capability::STALWART];
        let known = self
            .public_keys(&account)
            .await?
            .into_iter()
            .find(|k| k.fingerprints.iter().any(|f| f.eq_ignore_ascii_case(fingerprint)));
        let key_id = match known {
            Some(known) => known.id,
            None => {
                let call = MethodCall(
                    "x:PublicKey/set".into(),
                    json!({"accountId": account, "create": {"k": {"key": key, "description": description}}}),
                    "c".into(),
                );
                let responses = self.call(&using, &[call]).await?;
                let args = response_args(&responses, "c")?;
                check_set_errors(args, "notCreated").map_err(|error| validation_details(error, args))?;
                args["created"]["k"]["id"]
                    .as_str()
                    .ok_or_else(|| Error::Jmap { kind: "serverFail".into(), description: "no key id".into() })?
                    .to_owned()
            }
        };
        self.set_encryption_at_rest(&account, json!({"@type": "Enabled", "publicKey": key_id})).await
    }

    /// Stops encrypting newly stored mail. Mail that is already encrypted
    /// stays encrypted.
    pub async fn disable_storage_encryption(&self) -> Result<()> {
        let account = self.stalwart_account().ok_or_else(|| Error::MissingCapability(capability::STALWART.into()))?;
        self.set_encryption_at_rest(&account, json!({"@type": "Disabled"})).await
    }

    async fn set_encryption_at_rest(&self, account: &str, setting: Value) -> Result<()> {
        let using = [capability::CORE, capability::STALWART];
        let call = MethodCall(
            "x:AccountSettings/set".into(),
            json!({"accountId": account, "update": {SETTINGS: {"encryptionAtRest": setting}}}),
            "s".into(),
        );
        let responses = self.call(&using, &[call]).await?;
        check_set_errors(response_args(&responses, "s")?, "notUpdated")
    }
}

/// Stalwart reports missing or wrong fields as `validationErrors` without a
/// description; name them in the error.
fn validation_details(error: Error, args: &Value) -> Error {
    match error {
        Error::Jmap { kind, description } if description.is_empty() => {
            let details = args["notCreated"]
                .as_object()
                .and_then(|m| m.values().next())
                .map(|e| e["validationErrors"].to_string())
                .unwrap_or_default();
            Error::Jmap { kind, description: details }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quota(used: u64, hard: Option<u64>, warn: Option<u64>) -> Quota {
        Quota {
            id: "a".into(),
            resource_type: "octets".into(),
            used,
            hard_limit: hard,
            soft_limit: None,
            warn_limit: warn,
            name: None,
            types: Vec::new(),
        }
    }

    #[test]
    fn warns_from_ninety_percent_or_the_servers_mark() {
        assert!(!quota(89, Some(100), None).is_nearly_full());
        assert!(quota(90, Some(100), None).is_nearly_full());
        assert!(quota(120, Some(100), None).is_nearly_full());
        assert!(quota(50, Some(100), Some(50)).is_nearly_full());
        assert!(!quota(500, None, None).is_nearly_full());
        assert_eq!(quota(500, None, None).share(), 0.0);
        assert_eq!(quota(25, Some(100), None).share(), 0.25);
    }

    #[test]
    fn reads_stalwarts_quota() {
        let quota: Quota = serde_json::from_value(json!({"id":"a","resourceType":"octets","used":10,
            "warnLimit":null,"softLimit":null,"hardLimit":100,"scope":"account","name":"martin@kastell.test",
            "description":null,"types":["Email"]}))
        .unwrap();
        assert_eq!(quota.limit(), Some(100));
        assert_eq!(quota.used, 10);
    }
}
