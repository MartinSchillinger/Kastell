//! Sign-in security of a Stalwart account, managed by the user: app
//! passwords and two-factor sign-in with one-time codes (TOTP).
//!
//! Both are Stalwart extensions (`urn:stalwart:jmap`, Stalwart 1.0+):
//! `x:AppPassword` objects, and the `x:AccountPassword` singleton whose
//! `otpAuth` holds the `otpauth://` link. Every change there needs the
//! account's real password as `currentSecret`; turning two-factor off also
//! needs a current code. The server shows the secret of an app password
//! once, in the answer that creates it.
//!
//! With two-factor on, Stalwart refuses the password over IMAP, SMTP and
//! HTTP Basic (HTTP 402 for JMAP); app passwords keep working.

use serde::Deserialize;
use serde_json::{Value, json};

use super::client::{check_set_errors, response_args};
use super::{JmapClient, MethodCall, capability};
use crate::{Error, Result};

const SINGLETON: &str = "singleton";
const USING: [&str; 2] = [capability::CORE, capability::STALWART];

/// An app password as the server lists it; the secret is not shown again.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppPassword {
    pub id: String,
    #[serde(default)]
    pub description: String,
    /// RFC 3339.
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

/// A newly created app password with its secret, shown this one time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAppPassword {
    pub password: AppPassword,
    pub secret: String,
}

impl JmapClient {
    fn security_account(&self) -> Result<String> {
        self.session()
            .primary_account(capability::STALWART)
            .map(str::to_owned)
            .ok_or_else(|| Error::MissingCapability(capability::STALWART.into()))
    }

    /// Whether the server lets the user manage app passwords and two-factor.
    pub fn supports_account_security(&self) -> bool {
        self.security_account().is_ok()
    }

    /// The account's app passwords, oldest first.
    pub async fn app_passwords(&self) -> Result<Vec<AppPassword>> {
        let account = self.security_account()?;
        let call = MethodCall("x:AppPassword/get".into(), json!({"accountId": account}), "g".into());
        let responses = self.call(&USING, &[call]).await?;
        let mut list: Vec<AppPassword> = serde_json::from_value(response_args(&responses, "g")?["list"].clone())?;
        list.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        Ok(list)
    }

    /// Creates an app password; `expires_at` (RFC 3339) ends it by itself.
    pub async fn create_app_password(&self, description: &str, expires_at: Option<&str>) -> Result<NewAppPassword> {
        let account = self.security_account()?;
        let mut create = json!({"description": description});
        if let Some(expires) = expires_at {
            create["expiresAt"] = json!(expires);
        }
        let call =
            MethodCall("x:AppPassword/set".into(), json!({"accountId": account, "create": {"p": create}}), "s".into());
        let responses = self.call(&USING, &[call]).await?;
        let args = response_args(&responses, "s")?;
        check_set_errors(args, "notCreated")?;
        let created = &args["created"]["p"];
        let missing = || Error::Jmap { kind: "serverFail".into(), description: "no app password returned".into() };
        let id = created["id"].as_str().ok_or_else(missing)?.to_owned();
        let secret = created["secret"].as_str().ok_or_else(missing)?.to_owned();
        let password = self.app_passwords().await?.into_iter().find(|p| p.id == id).unwrap_or(AppPassword {
            id,
            description: description.to_owned(),
            created_at: None,
            expires_at: expires_at.map(str::to_owned),
        });
        Ok(NewAppPassword { password, secret })
    }

    /// Revokes an app password: programs that use it are signed out.
    pub async fn delete_app_password(&self, id: &str) -> Result<()> {
        let account = self.security_account()?;
        let call = MethodCall("x:AppPassword/set".into(), json!({"accountId": account, "destroy": [id]}), "d".into());
        let responses = self.call(&USING, &[call]).await?;
        check_set_errors(response_args(&responses, "d")?, "notDestroyed")
    }

    /// Whether sign-in needs a one-time code.
    pub async fn two_factor_enabled(&self) -> Result<bool> {
        let account = self.security_account()?;
        let call =
            MethodCall("x:AccountPassword/get".into(), json!({"accountId": account, "ids": [SINGLETON]}), "g".into());
        let responses = self.call(&USING, &[call]).await?;
        let list = &response_args(&responses, "g")?["list"];
        Ok(list[0]["otpAuth"]["otpUrl"].as_str().is_some_and(|url| !url.is_empty()))
    }

    /// Turns two-factor sign-in on with `otp_url`. The caller checks a code
    /// for it first: the server takes the link as it is.
    pub async fn enable_two_factor(&self, password: &str, otp_url: &str) -> Result<()> {
        self.set_otp(password, json!({"otpUrl": otp_url})).await
    }

    /// Turns two-factor sign-in off; needs a current code.
    pub async fn disable_two_factor(&self, password: &str, code: &str) -> Result<()> {
        self.set_otp(password, json!({"otpUrl": null, "otpCode": code})).await
    }

    async fn set_otp(&self, password: &str, otp_auth: Value) -> Result<()> {
        let account = self.security_account()?;
        let update = json!({SINGLETON: {"currentSecret": password, "otpAuth": otp_auth}});
        let call =
            MethodCall("x:AccountPassword/set".into(), json!({"accountId": account, "update": update}), "s".into());
        let responses = self.call(&USING, &[call]).await?;
        check_set_errors(response_args(&responses, "s")?, "notUpdated")
    }
}
