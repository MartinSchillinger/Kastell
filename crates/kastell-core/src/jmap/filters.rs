//! Server-side mail rules: the vacation response (RFC 8621, section 8) and
//! Sieve filters (JMAP for Sieve Scripts, RFC 9661).
//!
//! Kastell does not ask people to write Sieve. It keeps simple rules
//! ("mail from … goes to folder …") in a script of its own, named
//! [`SCRIPT_NAME`], and stores the rules as JSON in a comment of that
//! script, so it can show them again. Scripts written by other programs are
//! left alone until the user saves rules in Kastell, which then makes its
//! own script the active one.

use serde::Deserialize;
use serde_json::{Value, json};

use super::client::response_args;
use super::{JmapClient, MethodCall, capability};
use crate::model::filters::*;
use crate::{Error, Result};

impl JmapClient {
    fn account_for(&self, capability: &str) -> Result<String> {
        self.session()
            .primary_account(capability)
            .map(str::to_owned)
            .ok_or_else(|| Error::MissingCapability(capability.into()))
    }

    pub async fn vacation(&self) -> Result<Vacation> {
        let account = self.account_for(capability::VACATION)?;
        let using = [capability::CORE, capability::VACATION];
        let call =
            MethodCall("VacationResponse/get".into(), json!({"accountId": account, "ids": ["singleton"]}), "g".into());
        let responses = self.call(&using, &[call]).await?;
        let list = &response_args(&responses, "g")?["list"];
        Ok(list.get(0).cloned().map(serde_json::from_value).transpose()?.unwrap_or_default())
    }

    pub async fn set_vacation(&self, vacation: &Vacation) -> Result<()> {
        let account = self.account_for(capability::VACATION)?;
        let using = [capability::CORE, capability::VACATION];
        let patch = json!({
            "isEnabled": vacation.is_enabled,
            "fromDate": vacation.from_date,
            "toDate": vacation.to_date,
            "subject": vacation.subject,
            "textBody": vacation.text_body,
            "htmlBody": vacation.html_body,
        });
        let call = MethodCall(
            "VacationResponse/set".into(),
            json!({"accountId": account, "update": {"singleton": patch}}),
            "s".into(),
        );
        let responses = self.call(&using, &[call]).await?;
        match response_args(&responses, "s")?["notUpdated"].get("singleton") {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    async fn sieve_scripts(&self, account: &str) -> Result<Vec<SieveScript>> {
        self.get_all(&[capability::CORE, capability::SIEVE], "SieveScript/get", account).await
    }

    /// Downloads a blob as text.
    async fn download_text(&self, account: &str, blob_id: &str) -> Result<String> {
        let template = &self.session().download_url;
        let url = template
            .replace("{accountId}", account)
            .replace("{blobId}", blob_id)
            .replace("{name}", "script.sieve")
            .replace("{type}", "application%2Fsieve");
        let url = self.resolve(&url)?;
        let response = self.credentials().apply(self.http().get(url.clone())).send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(Error::from_status(status.as_u16(), url.to_string()));
        }
        Ok(response.text().await?)
    }

    pub async fn filters(&self) -> Result<Filters> {
        let account = self.account_for(capability::SIEVE)?;
        let scripts = self.sieve_scripts(&account).await?;
        let own = scripts.iter().find(|s| s.name.as_deref() == Some(SCRIPT_NAME));
        let rules = match own {
            Some(script) => parse_script(&self.download_text(&account, &script.blob_id).await?),
            None => Vec::new(),
        };
        let other_active = scripts
            .iter()
            .find(|s| s.is_active && s.name.as_deref() != Some(SCRIPT_NAME))
            .map(|s| s.name.clone().unwrap_or_default());
        Ok(Filters { rules, active: own.is_some_and(|s| s.is_active), other_active })
    }

    /// Writes the rules into Kastell's script and makes it the active one.
    /// Without rules the script is kept but switched off.
    pub async fn save_filters(&self, rules: &[Rule]) -> Result<()> {
        let account = self.account_for(capability::SIEVE)?;
        let using = [capability::CORE, capability::SIEVE];
        let blob = self.upload_to(&account, script(rules).into_bytes(), "application/sieve").await?;
        let scripts = self.sieve_scripts(&account).await?;
        let existing = scripts.iter().find(|s| s.name.as_deref() == Some(SCRIPT_NAME)).map(|s| s.id.clone());
        let any = rules.iter().any(Rule::is_complete);
        let mut args = json!({"accountId": account});
        match &existing {
            Some(id) => args["update"] = json!({ id: {"blobId": blob.blob_id} }),
            None => args["create"] = json!({"k": {"name": SCRIPT_NAME, "blobId": blob.blob_id}}),
        }
        if any {
            args["onSuccessActivateScript"] = json!(existing.clone().unwrap_or_else(|| "#k".into()));
        } else if scripts.iter().any(|s| s.is_active && s.name.as_deref() == Some(SCRIPT_NAME)) {
            args["onSuccessDeactivateScript"] = json!(true);
        }
        let responses = self.call(&using, &[MethodCall("SieveScript/set".into(), args, "s".into())]).await?;
        let result = response_args(&responses, "s")?;
        for field in ["notCreated", "notUpdated"] {
            if let Some(error) = result[field].as_object().and_then(|m| m.values().next()) {
                return Err(set_error(error));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SieveScript {
    id: String,
    #[serde(default)]
    name: Option<String>,
    blob_id: String,
    #[serde(default)]
    is_active: bool,
}

fn set_error(error: &Value) -> Error {
    Error::Jmap {
        kind: error["type"].as_str().unwrap_or("serverFail").to_owned(),
        description: error["description"].as_str().unwrap_or_default().to_owned(),
    }
}
