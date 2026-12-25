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

use super::client::{as_stored, check_set_errors, response_args, retry_when_outdated};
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
        Ok(self.vacation_and_state().await?.0)
    }

    async fn vacation_and_state(&self) -> Result<(Vacation, Value)> {
        let account = self.account_for(capability::VACATION)?;
        let using = [capability::CORE, capability::VACATION];
        let call =
            MethodCall("VacationResponse/get".into(), json!({"accountId": account, "ids": ["singleton"]}), "g".into());
        let responses = self.call(&using, &[call]).await?;
        let answer = response_args(&responses, "g")?;
        let vacation = answer["list"].get(0).cloned().map(serde_json::from_value).transpose()?.unwrap_or_default();
        Ok((vacation, answer["state"].clone()))
    }

    /// Saves the vacation reply unless the server's is no longer `seen`.
    /// Returns the server's version afterwards.
    pub async fn set_vacation(&self, vacation: &Vacation, seen: &Vacation) -> Result<Vacation> {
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
        let new_state = retry_when_outdated(|| async {
            let (now, state) = self.vacation_and_state().await?;
            if now != *seen {
                return Err(Error::ChangedElsewhere);
            }
            let args = json!({"accountId": account, "ifInState": state, "update": {"singleton": patch}});
            let call = MethodCall("VacationResponse/set".into(), args, "s".into());
            let responses = self.call(&using, &[call]).await?;
            let result = response_args(&responses, "s")?;
            check_set_errors(result, "notUpdated")?;
            Ok(result["newState"].clone())
        })
        .await?;
        Ok(as_stored(self.vacation_and_state().await, &new_state).unwrap_or_else(|| vacation.clone()))
    }

    /// All Sieve scripts and their state.
    async fn sieve_scripts(&self, account: &str) -> Result<(Vec<SieveScript>, Value)> {
        let using = [capability::CORE, capability::SIEVE];
        let call = MethodCall("SieveScript/get".into(), json!({"accountId": account, "ids": null}), "g".into());
        let responses = self.call(&using, &[call]).await?;
        let answer = response_args(&responses, "g")?;
        Ok((serde_json::from_value(answer["list"].clone())?, answer["state"].clone()))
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
        let (scripts, _) = self.sieve_scripts(&account).await?;
        self.filters_in(&account, &scripts).await
    }

    async fn filters_in(&self, account: &str, scripts: &[SieveScript]) -> Result<Filters> {
        let own = scripts.iter().find(|s| s.is_kastells());
        let rules = match own {
            Some(script) => parse_script(&self.download_text(account, &script.blob_id).await?)?,
            None => Vec::new(),
        };
        let other_active =
            scripts.iter().find(|s| s.is_active && !s.is_kastells()).map(|s| s.name.clone().unwrap_or_default());
        Ok(Filters { rules, active: own.is_some_and(|s| s.is_active), other_active })
    }

    /// Writes the rules into Kastell's script and makes it the active one,
    /// unless the server's rules are no longer the `seen` ones. Without
    /// rules the script is kept but switched off. Returns the server's
    /// version afterwards.
    pub async fn save_filters(&self, rules: &[Rule], seen: &Filters) -> Result<Filters> {
        let account = self.account_for(capability::SIEVE)?;
        let using = [capability::CORE, capability::SIEVE];
        let blob = self.upload_to(&account, script(rules).into_bytes(), "application/sieve").await?;
        let any = rules.iter().any(Rule::is_complete);
        retry_when_outdated(|| async {
            let (scripts, state) = self.sieve_scripts(&account).await?;
            let now = self.filters_in(&account, &scripts).await?;
            now.check_seen(seen)?;
            let existing = scripts.iter().find(|s| s.is_kastells()).map(|s| s.id.clone());
            let mut args = json!({"accountId": account, "ifInState": state});
            match &existing {
                Some(id) => args["update"] = json!({ id: {"blobId": blob.blob_id} }),
                None => args["create"] = json!({"k": {"name": SCRIPT_NAME, "blobId": blob.blob_id}}),
            }
            if any {
                args["onSuccessActivateScript"] = json!(existing.unwrap_or_else(|| "#k".into()));
            } else if now.active {
                args["onSuccessDeactivateScript"] = json!(true);
            }
            let responses = self.call(&using, &[MethodCall("SieveScript/set".into(), args, "s".into())]).await?;
            let result = response_args(&responses, "s")?;
            check_set_errors(result, "notCreated")?;
            check_set_errors(result, "notUpdated")?;
            Ok(now.after_saving(rules, any))
        })
        .await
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

impl SieveScript {
    fn is_kastells(&self) -> bool {
        self.name.as_deref() == Some(SCRIPT_NAME)
    }
}
