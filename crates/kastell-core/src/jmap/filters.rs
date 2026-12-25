//! Server-side mail rules: the vacation response (RFC 8621, section 8) and
//! Sieve filters (JMAP for Sieve Scripts, RFC 9661).
//!
//! Kastell does not ask people to write Sieve. It keeps simple rules
//! ("mail from … goes to folder …") in a script of its own, named
//! [`SCRIPT_NAME`], and stores the rules as JSON in a comment of that
//! script, so it can show them again. Scripts written by other programs are
//! left alone until the user saves rules in Kastell, which then makes its
//! own script the active one.
//!
//! A server runs only one script, and Stalwart keeps the vacation reply in
//! one of its own: switching the reply on would switch the filters off, and
//! the other way round. Where both are wanted, Kastell's script therefore
//! includes the one with the reply (RFC 6609).

use serde::Deserialize;
use serde_json::{Value, json};

use super::client::{as_stored, check_set_errors, response_args, retry_when_outdated};
use super::{JmapClient, MethodCall, capability};
use crate::http::{LARGE, read_within};
use crate::model::filters::*;
use crate::{Error, Result};

/// Where Stalwart keeps the vacation reply since version 1.2. The server
/// counts a reply that runs because another script includes this one.
const REPLY_SCRIPT: &str = "managed";
/// Where it did before. There the server calls the reply off while another
/// script is the active one, even if that includes this one.
const OLD_REPLY_SCRIPT: &str = "vacation";

impl JmapClient {
    fn account_for(&self, capability: &str) -> Result<String> {
        self.session()
            .primary_account(capability)
            .map(str::to_owned)
            .ok_or_else(|| Error::MissingCapability(capability.into()))
    }

    /// The account with the scripts, if one of them can run others.
    fn account_with_includes(&self) -> Option<&str> {
        let account = self.session().primary_account(capability::SIEVE)?;
        let capability = self.session().accounts.get(account)?.account_capabilities.get(capability::SIEVE)?;
        capability["sieveExtensions"].as_array()?.iter().any(|name| name == "include").then_some(account)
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
        let mut vacation: Vacation =
            answer["list"].get(0).cloned().map(serde_json::from_value).transpose()?.unwrap_or_default();
        if !vacation.is_enabled {
            vacation.is_enabled = self.runs_old_reply().await?;
        }
        Ok((vacation, answer["state"].clone()))
    }

    /// Whether Kastell's script runs a vacation reply that the server calls
    /// off, see [`OLD_REPLY_SCRIPT`].
    async fn runs_old_reply(&self) -> Result<bool> {
        let Some(account) = self.account_with_includes() else { return Ok(false) };
        let (list, _) = self.sieve_scripts(account).await?;
        let Some(own) = list.iter().find(|s| s.is_kastells() && s.is_active) else { return Ok(false) };
        if !list.iter().any(|s| s.is_named(OLD_REPLY_SCRIPT)) {
            return Ok(false);
        }
        let includes = parse_includes(&self.download_text(account, &own.blob_id).await?)?;
        Ok(includes.reply.is_some_and(|name| name.eq_ignore_ascii_case(OLD_REPLY_SCRIPT)))
    }

    /// Saves the vacation reply unless the server's is no longer `seen`.
    /// Returns the server's version afterwards.
    async fn set_vacation(&self, vacation: &Vacation, seen: &Vacation) -> Result<Vacation> {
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
            // The same text can only be what an earlier try left behind.
            let same_text = Vacation { is_enabled: vacation.is_enabled, ..now.clone() } == *vacation;
            if now != *seen && !same_text {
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

    /// Saves the vacation reply unless the server's is no longer `seen`, and
    /// keeps the filters running next to it. Returns the server's version
    /// afterwards, and the name of another program's script the server
    /// switched off because it cannot run together with the reply.
    pub async fn change_vacation(&self, vacation: &Vacation, seen: &Vacation) -> Result<(Vacation, Option<String>)> {
        if let Some(account) = self.account_with_includes() {
            let runs = self.scripts(account).await?.runs(true)?;
            let beside = match &runs.other {
                Some(_) if runs.own => true,
                Some(name) => self.can_include(account, name).await?,
                None => runs.own || runs.rules,
            };
            if beside && let Some(saved) = self.change_vacation_beside(account, &runs, vacation, seen).await? {
                return Ok((saved, None));
            }
        }
        let before = self.active_script().await?;
        let saved = self.set_vacation(vacation, seen).await?;
        let switched_off = match before {
            // It is saved; at worst "Undo" does not switch the script on.
            // Without the reply its own script has nothing to do.
            Some(before) if [REPLY_SCRIPT, OLD_REPLY_SCRIPT].iter().any(|own| before.eq_ignore_ascii_case(own)) => None,
            Some(before) => match self.active_script().await {
                Ok(now) => Some(before).filter(|before| now.as_ref() != Some(before)),
                Err(error) => {
                    tracing::warn!(%error, "could not see which script is active");
                    Some(before)
                }
            },
            None => None,
        };
        Ok((saved, switched_off))
    }

    /// Changes the reply while the server `runs` something else that is to
    /// go on. `None` if the server has the reply outside of its scripts.
    ///
    /// The steps are in an order in which a lost connection leaves the
    /// filters on and the reply as it was, or without effect.
    async fn change_vacation_beside(
        &self,
        account: &str,
        runs: &Runs,
        vacation: &Vacation,
        seen: &Vacation,
    ) -> Result<Option<Vacation>> {
        let off = Vacation { is_enabled: false, ..vacation.clone() };
        // An included old reply is on because of the include alone.
        // Switching it on would make its script the active one. And one that
        // does not run yet may have been left on: the include would send it.
        let counts = runs.reply.as_deref().is_some_and(|name| !(runs.own && name == OLD_REPLY_SCRIPT));
        let first = if counts { vacation } else { &off };
        let saved = self.set_vacation(first, seen).await?;

        let reply = self.scripts(account).await?.reply();
        let Some(reply) = reply else { return Ok(None) };
        let wanted = match (vacation.is_enabled, reply) {
            (true, _) => Some(reply),
            // It may hold more than the reply, such as rules from Outlook.
            (false, REPLY_SCRIPT) => runs.reply.as_deref().filter(|_| runs.own && runs.other.is_none()),
            (false, _) => None,
        };
        let wanted = Runs { reply: wanted.map(str::to_owned), ..runs.clone() };
        retry_when_outdated(|| async {
            let scripts = self.scripts(account).await?;
            let now = scripts.runs(true)?;
            if now.other != runs.other && (now.other.is_some() || now.own) {
                return Err(Error::ChangedElsewhere);
            }
            let mut wanted = wanted.clone();
            if now.reply.as_deref() == Some(REPLY_SCRIPT) && !now.own {
                // Still the active one: it has more to do.
                wanted.reply = now.reply;
            }
            self.arrange(account, &scripts, &scripts.rules()?, &wanted).await
        })
        .await?;
        if vacation.is_enabled && !counts && reply == REPLY_SCRIPT {
            return Ok(Some(self.set_vacation(vacation, &saved).await?));
        }
        Ok(Some(Vacation { is_enabled: vacation.is_enabled, ..saved }))
    }

    /// Whether another program's script can run together with the reply.
    async fn can_include(&self, account: &str, name: &str) -> Result<bool> {
        let (scripts, _) = self.sieve_scripts(account).await?;
        let script = scripts.iter().find(|s| s.name() == name).ok_or(Error::ChangedElsewhere)?;
        Ok(can_be_included(&self.download_text(account, &script.blob_id).await?))
    }

    /// The name of the active script, if the server has scripts at all.
    async fn active_script(&self) -> Result<Option<String>> {
        let Ok(account) = self.account_for(capability::SIEVE) else { return Ok(None) };
        let (scripts, _) = self.sieve_scripts(&account).await?;
        Ok(scripts.into_iter().find(|s| s.is_active).map(|s| s.name().to_owned()))
    }

    /// Switches a script on, unless it is gone.
    pub async fn activate_script(&self, name: &str) -> Result<()> {
        let account = self.account_for(capability::SIEVE)?;
        retry_when_outdated(|| async {
            let (scripts, state) = self.sieve_scripts(&account).await?;
            let script = scripts.iter().find(|s| s.name() == name);
            let script = script.ok_or(Error::ChangedElsewhere)?;
            if script.is_active {
                return Ok(());
            }
            let args = json!({"accountId": account, "ifInState": state, "onSuccessActivateScript": script.id});
            let using = [capability::CORE, capability::SIEVE];
            let responses = self.call(&using, &[MethodCall("SieveScript/set".into(), args, "s".into())]).await?;
            response_args(&responses, "s").map(drop)
        })
        .await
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
        Ok(read_within(response, LARGE).await?.text().await?)
    }

    /// All scripts, with the text of Kastell's.
    async fn scripts(&self, account: &str) -> Result<Scripts> {
        let (list, state) = self.sieve_scripts(account).await?;
        let own_text = match list.iter().find(|s| s.is_kastells()) {
            Some(own) => self.download_text(account, &own.blob_id).await?,
            None => String::new(),
        };
        Ok(Scripts { list, state, own_text })
    }

    pub async fn filters(&self) -> Result<Filters> {
        let account = self.account_for(capability::SIEVE)?;
        self.scripts(&account).await?.filters(self.account_with_includes().is_some())
    }

    /// Writes the rules into Kastell's script and makes it the active one,
    /// unless the server's rules are no longer the `seen` ones. Without
    /// rules the script is kept but switched off. Returns the server's
    /// version afterwards.
    pub async fn save_filters(&self, rules: &[Rule], seen: &Filters) -> Result<Filters> {
        self.write_filters(rules, seen, None).await
    }

    /// Brings back the rules from `before` a change, and the script that was
    /// active then, unless the server's rules are no longer the `seen` ones.
    pub async fn undo_filters(&self, before: &Filters, seen: &Filters) -> Result<Filters> {
        self.write_filters(&before.rules, seen, Some(before)).await
    }

    /// Writes the rules, and keeps a vacation reply running that does. The
    /// rules take the place of another program's script, unless there are
    /// none or it was active in `before`.
    async fn write_filters(&self, rules: &[Rule], seen: &Filters, before: Option<&Filters>) -> Result<Filters> {
        let account = self.account_for(capability::SIEVE)?;
        let includes = self.account_with_includes().is_some();
        let any = rules.iter().any(Rule::is_complete);
        retry_when_outdated(|| async {
            let scripts = self.scripts(&account).await?;
            let now = scripts.filters(includes)?;
            now.check_seen(seen)?;
            let runs = scripts.runs(includes)?;
            let (rules_run, other) = match before {
                Some(before) => (before.active, before.other_active.clone()),
                None if any => (true, None),
                None => (false, runs.other.clone()),
            };
            if let Some(name) = &other
                && runs.reply.is_some()
                && runs.other != other
                && !self.can_include(&account, name).await?
            {
                return Err(Error::ChangedElsewhere);
            }
            self.arrange(&account, &scripts, rules, &Runs { rules: rules_run && any, other, ..runs }).await?;
            Ok(match before {
                Some(before) => before.clone(),
                None => now.after_saving(rules, any),
            })
        })
        .await
    }

    /// Writes the rules into Kastell's script and makes the server run what
    /// is `wanted`: through Kastell's script if one script alone cannot.
    async fn arrange(&self, account: &str, scripts: &Scripts, rules: &[Rule], wanted: &Runs) -> Result<()> {
        let own = scripts.list.iter().find(|s| s.is_kastells());
        let through_own = wanted.rules || (wanted.reply.is_some() && wanted.other.is_some());
        let includes = match through_own {
            true => Includes { reply: wanted.reply.clone(), other: wanted.other.clone() },
            false => Includes::default(),
        };
        let alone = wanted.other.as_ref().or(wanted.reply.as_ref()).filter(|_| !through_own);
        // Without it, nothing would be as it was before.
        let find = |name: &String| scripts.list.iter().find(|s| s.name() == name).ok_or(Error::ChangedElsewhere);
        wanted.other.as_ref().map(find).transpose()?;

        let mut args = json!({"accountId": account, "ifInState": scripts.state});
        let text = script_with(rules, None, &includes, FileInto::MailboxId);
        let writes = match own {
            Some(_) => text != scripts.own_text,
            None => through_own || !rules.is_empty(),
        };
        if writes {
            let blob = self.upload_to(account, text.into_bytes(), "application/sieve").await?;
            match own {
                Some(own) => args["update"] = json!({ &own.id: {"blobId": blob.blob_id} }),
                None => args["create"] = json!({"k": {"name": SCRIPT_NAME, "blobId": blob.blob_id}}),
            }
        }
        let activate = match alone {
            _ if through_own => Some(own.map_or("#k", |own| &own.id)),
            Some(name) => Some(find(name)?.id.as_str()),
            None => None,
        };
        let active = scripts.list.iter().find(|s| s.is_active).map(|s| s.id.as_str());
        match activate {
            Some(id) if active != Some(id) => args["onSuccessActivateScript"] = json!(id),
            None if active.is_some() => args["onSuccessDeactivateScript"] = json!(true),
            _ if !writes => return Ok(()),
            _ => {}
        }
        let using = [capability::CORE, capability::SIEVE];
        let responses = self.call(&using, &[MethodCall("SieveScript/set".into(), args, "s".into())]).await?;
        let result = response_args(&responses, "s")?;
        check_set_errors(result, "notCreated")?;
        check_set_errors(result, "notUpdated")
    }
}

/// The scripts on the server.
struct Scripts {
    list: Vec<SieveScript>,
    state: Value,
    /// Kastell's script. Empty if there is none yet.
    own_text: String,
}

/// What the server runs, by itself or through Kastell's script.
#[derive(Debug, Clone, Default)]
struct Runs {
    /// Whether Kastell's script is the active one.
    own: bool,
    /// Kastell's rules. They also count while the script with the reply is
    /// the active one: only an older Kastell, or a change that was cut off,
    /// can have left them there.
    rules: bool,
    /// The script with the vacation reply.
    reply: Option<String>,
    /// The script of another program.
    other: Option<String>,
}

impl Scripts {
    fn rules(&self) -> Result<Vec<Rule>> {
        parse_script(&self.own_text)
    }

    /// The name of the script with the vacation reply, if there is one.
    fn reply(&self) -> Option<&'static str> {
        [REPLY_SCRIPT, OLD_REPLY_SCRIPT].into_iter().find(|name| self.list.iter().any(|s| s.is_named(name)))
    }

    /// Without `includes` the script with the reply is one like any other.
    fn runs(&self, includes: bool) -> Result<Runs> {
        let rules = self.rules()?.iter().any(Rule::is_complete);
        let Some(active) = self.list.iter().find(|s| s.is_active) else { return Ok(Runs::default()) };
        if active.is_kastells() {
            let Includes { reply, other } = parse_includes(&self.own_text)?;
            let rules = rules && other.is_none();
            // It may be gone by now, which its include does not mind.
            let other = other.filter(|name| self.list.iter().any(|s| s.name() == name));
            return Ok(Runs { own: true, rules, reply, other });
        }
        let name = active.name().to_owned();
        Ok(match self.reply().filter(|reply| includes && active.is_named(reply)) {
            Some(_) => Runs { rules, reply: Some(name), ..Runs::default() },
            None => Runs { other: Some(name), ..Runs::default() },
        })
    }

    fn filters(&self, includes: bool) -> Result<Filters> {
        let Runs { own, rules, other, .. } = self.runs(includes)?;
        Ok(Filters { rules: self.rules()?, active: own && rules, other_active: other })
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
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    fn is_kastells(&self) -> bool {
        self.name() == SCRIPT_NAME
    }

    fn is_named(&self, name: &str) -> bool {
        self.name().eq_ignore_ascii_case(name)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, MutexGuard};

    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    use super::*;
    use crate::jmap::Credentials;

    const OTHER: &str = "require [\"fileinto\"];\nfileinto \"Other\";";

    /// A stand-in for Stalwart's scripts and the reply it keeps in one.
    #[derive(Default)]
    struct State {
        /// Before version 1.2.
        old: bool,
        no_includes: bool,
        /// Name and text; the id is the name.
        scripts: BTreeMap<String, String>,
        active: Option<String>,
        vacation: Value,
        /// Whether the newer server's script has the reply switched on.
        reply_on: bool,
        version: usize,
        /// Changes the server still takes, before it only fails.
        takes: Option<usize>,
        blobs: usize,
    }

    impl State {
        fn reply_script(&self) -> &'static str {
            if self.old { OLD_REPLY_SCRIPT } else { REPLY_SCRIPT }
        }

        /// What happens to a mail that arrives now.
        fn effects(&self) -> Vec<&'static str> {
            fn run(state: &State, name: &str, effects: &mut Vec<&'static str>) {
                let Some(text) = state.scripts.get(name) else { return };
                if name == state.reply_script() {
                    effects.extend((state.old || state.reply_on).then_some("reply"));
                }
                for line in text.lines() {
                    if let Some(name) = line.strip_prefix("include :personal :optional \"") {
                        run(state, name.trim_end_matches("\";"), effects);
                    }
                    effects.extend(line.starts_with("if anyof").then_some("rules"));
                    effects.extend(line.contains("\"Other\"").then_some("other"));
                }
            }
            let mut effects = Vec::new();
            if let Some(active) = &self.active {
                run(self, active, &mut effects);
            }
            effects
        }

        fn is_included(&self) -> bool {
            let active = self.active.as_ref().and_then(|name| self.scripts.get(name));
            active.is_some_and(|text| text.contains(&format!("include :personal :optional {:?}", self.reply_script())))
        }

        fn reply_counts(&self) -> bool {
            let active = self.active.as_deref() == Some(self.reply_script());
            if self.old { active } else { self.reply_on && (active || self.is_included()) }
        }

        fn change_vacation(&mut self, patch: &Value) {
            let on = patch["isEnabled"] == true;
            self.vacation = patch.clone();
            let name = self.reply_script().to_owned();
            self.scripts.insert(name.clone(), "# the server's own".into());
            self.reply_on = on;
            if on && (self.old || !self.is_included()) {
                self.active = Some(name);
            } else if !on && self.active.as_ref() == Some(&name) {
                self.active = None;
            }
        }

        fn change_scripts(&mut self, args: &Value) {
            for (id, change) in args["update"].as_object().into_iter().flatten() {
                let text = self.scripts[&format!("blob {}", change["blobId"].as_str().unwrap())].clone();
                self.scripts.insert(id.clone(), text);
            }
            for change in args["create"].as_object().into_iter().flat_map(|create| create.values()) {
                let text = self.scripts[&format!("blob {}", change["blobId"].as_str().unwrap())].clone();
                self.scripts.insert(change["name"].as_str().unwrap().into(), text);
            }
            if let Some(id) = args["onSuccessActivateScript"].as_str() {
                self.active = Some(if id == "#k" { SCRIPT_NAME } else { id }.into());
            } else if args["onSuccessDeactivateScript"] == true {
                self.active = None;
            }
        }

        fn call(&mut self, method: &str, args: &Value) -> Value {
            if method.ends_with("/set") {
                assert_eq!(args["ifInState"], self.version.to_string());
                self.version += 1;
                match method {
                    "VacationResponse/set" => self.change_vacation(&args["update"]["singleton"]),
                    _ => self.change_scripts(args),
                }
                return json!({"newState": self.version.to_string()});
            }
            let list = match method {
                "VacationResponse/get" => {
                    let mut vacation = self.vacation.clone();
                    vacation["isEnabled"] = json!(self.reply_counts());
                    vec![vacation]
                }
                _ => {
                    let scripts = self.scripts.keys().filter(|name| !name.starts_with("blob "));
                    let active = self.active.as_ref();
                    scripts
                        .map(|name| json!({"id": name, "name": name, "blobId": name, "isActive": active == Some(name)}))
                        .collect()
                }
            };
            json!({"list": list, "state": self.version.to_string()})
        }
    }

    #[derive(Clone, Default)]
    struct Stalwart(Arc<Mutex<State>>);

    impl Respond for Stalwart {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let mut state = self.0.lock().unwrap();
            let path = request.url.path();
            if let Some(name) = path.strip_prefix("/download/") {
                return ResponseTemplate::new(200).set_body_string(&state.scripts[name]);
            }
            if path == "/upload" {
                state.blobs += 1;
                let id = state.blobs.to_string();
                state.scripts.insert(format!("blob {id}"), String::from_utf8(request.body.clone()).unwrap());
                return ResponseTemplate::new(201)
                    .set_body_json(json!({"accountId": "a", "blobId": id, "type": "application/sieve", "size": 1}));
            }
            if path == "/session" {
                let extensions = if state.no_includes { json!(["fileinto"]) } else { json!(["fileinto", "include"]) };
                let sieve = json!({ capability::SIEVE: {"sieveExtensions": extensions} });
                return ResponseTemplate::new(200).set_body_json(json!({
                    "capabilities": {capability::CORE: {}, capability::SIEVE: {}, capability::VACATION: {}},
                    "accounts": {"a": {"name": "a", "isPersonal": true, "accountCapabilities": sieve}},
                    "primaryAccounts": {capability::SIEVE: "a", capability::VACATION: "a"},
                    "apiUrl": "/api", "downloadUrl": "/download/{blobId}", "uploadUrl": "/upload", "state": "1",
                }));
            }
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let call = &body["methodCalls"][0];
            let method = call[0].as_str().unwrap();
            if method.ends_with("/set") {
                match &mut state.takes {
                    Some(0) => return ResponseTemplate::new(503),
                    Some(takes) => *takes -= 1,
                    None => {}
                }
            }
            let answer = state.call(method, &call[1]);
            ResponseTemplate::new(200)
                .set_body_json(json!({"methodResponses": [[method, answer, call[2]]], "sessionState": "1"}))
        }
    }

    impl Stalwart {
        fn new(old: bool) -> Self {
            let state = State { old, ..State::default() };
            Self(Arc::new(Mutex::new(state)))
        }

        fn state(&self) -> MutexGuard<'_, State> {
            self.0.lock().unwrap()
        }

        fn effects(&self) -> Vec<&'static str> {
            self.state().effects()
        }

        /// Another program's script becomes the active one.
        fn activate_other(&self, text: &str) {
            let mut state = self.state();
            state.scripts.insert("other".into(), text.into());
            state.active = Some("other".into());
        }

        async fn client(&self) -> (MockServer, JmapClient) {
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(self.clone()).mount(&server).await;
            let url = format!("{}/session", server.uri()).parse().unwrap();
            let credentials = Credentials::Bearer(uuid::Uuid::new_v4().to_string());
            let client = JmapClient::connect(reqwest::Client::new(), &url, credentials).await.unwrap();
            (server, client)
        }
    }

    fn rules(value: &str) -> Vec<Rule> {
        vec![Rule { value: value.into(), flag: true, ..Rule::default() }]
    }

    fn away(text: &str) -> Vacation {
        Vacation { is_enabled: true, text_body: Some(text.into()), ..Vacation::default() }
    }

    fn back(text: &str) -> Vacation {
        Vacation { is_enabled: false, ..away(text) }
    }

    /// Changes the reply and checks that the server has it.
    async fn change(client: &JmapClient, vacation: &Vacation) -> Option<String> {
        let seen = client.vacation().await.unwrap();
        let (saved, switched_off) = client.change_vacation(vacation, &seen).await.unwrap();
        assert_eq!(saved, *vacation);
        assert_eq!(client.vacation().await.unwrap(), *vacation);
        switched_off
    }

    async fn save(client: &JmapClient, rules: &[Rule]) -> Filters {
        let seen = client.filters().await.unwrap();
        let saved = client.save_filters(rules, &seen).await.unwrap();
        assert_eq!(client.filters().await.unwrap(), saved);
        saved
    }

    #[tokio::test]
    async fn the_reply_and_the_filters_run_together() {
        for old in [false, true] {
            let server = Stalwart::new(old);
            let (_mock, client) = server.client().await;
            // Whichever comes first.
            save(&client, &rules("a")).await;
            assert_eq!(change(&client, &away("Weg")).await, None);
            assert_eq!(server.effects(), ["reply", "rules"]);
            assert!(client.filters().await.unwrap().active);
            change(&client, &away("Bald da")).await;
            assert_eq!(server.effects(), ["reply", "rules"]);
            save(&client, &rules("b")).await;
            assert_eq!(server.effects(), ["reply", "rules"]);
            change(&client, &back("Bald da")).await;
            assert_eq!(server.effects(), ["rules"]);

            change(&client, &away("Weg")).await;
            save(&client, &[]).await;
            assert_eq!(server.effects(), ["reply"]);
            assert!(client.vacation().await.unwrap().is_enabled);
            save(&client, &rules("a")).await;
            assert_eq!(server.effects(), ["reply", "rules"]);
            change(&client, &back("Weg")).await;
            save(&client, &[]).await;
            assert!(server.effects().is_empty());
        }
    }

    #[tokio::test]
    async fn another_programs_script_goes_on_next_to_the_reply() {
        for old in [false, true] {
            let server = Stalwart::new(old);
            let (_mock, client) = server.client().await;
            save(&client, &rules("a")).await;
            server.activate_other(OTHER);
            let before = client.filters().await.unwrap();
            assert_eq!(before, Filters { rules: rules("a"), active: false, other_active: Some("other".into()) });

            assert_eq!(change(&client, &away("Weg")).await, None);
            assert_eq!(server.effects(), ["reply", "other"], "the rules were off before");
            assert_eq!(client.filters().await.unwrap(), before);
            // Rules take its place, as the page says, and "Undo" brings it back.
            let changed = save(&client, &rules("b")).await;
            assert_eq!(server.effects(), ["reply", "rules"]);
            assert_eq!(client.undo_filters(&before, &changed).await.unwrap(), before);
            assert_eq!(server.effects(), ["reply", "other"]);

            change(&client, &back("Weg")).await;
            assert_eq!(server.effects(), ["other"]);
            assert_eq!(server.state().active.as_deref(), Some("other"), "as it was before");
            assert_eq!(server.state().scripts["other"], OTHER, "untouched");

            // It is deleted while Kastell's script runs it.
            change(&client, &away("Weg")).await;
            server.state().scripts.remove("other");
            assert_eq!(client.filters().await.unwrap(), Filters { other_active: None, ..before.clone() });
            change(&client, &back("Weg")).await;
            assert!(server.effects().is_empty());
        }
    }

    #[tokio::test]
    async fn a_script_that_cannot_run_next_to_the_reply_is_named() {
        for old in [false, true] {
            let server = Stalwart::new(old);
            let (_mock, client) = server.client().await;
            let replies = "require [\"vacation\"];\nvacation \"Other\";";
            server.activate_other(replies);
            assert_eq!(change(&client, &away("Weg")).await.as_deref(), Some("other"));
            assert_eq!(server.effects(), ["reply"], "not two replies");
        }
        let server = Stalwart::new(false);
        server.state().no_includes = true;
        let (_mock, client) = server.client().await;
        save(&client, &rules("a")).await;
        assert_eq!(change(&client, &away("Weg")).await.as_deref(), Some(SCRIPT_NAME));
        assert_eq!(client.filters().await.unwrap().other_active.as_deref(), Some(REPLY_SCRIPT));
    }

    #[tokio::test]
    async fn a_change_cut_off_halfway_loses_nothing() {
        for old in [false, true] {
            for other in [false, true] {
                let runs = if other { "other" } else { "rules" };
                let mut steps = 0;
                loop {
                    let server = Stalwart::new(old);
                    let (_mock, client) = server.client().await;
                    // A reply that was left on must not come back to life.
                    server.state().change_vacation(&json!({"isEnabled": true, "textBody": "Uralt"}));
                    save(&client, &rules("a")).await;
                    server.state().active = Some(SCRIPT_NAME.into());
                    let text = script(&rules("a"));
                    server.state().scripts.insert(SCRIPT_NAME.into(), text);
                    if other {
                        server.activate_other(OTHER);
                    }
                    let seen = client.vacation().await.unwrap();
                    assert!(!seen.is_enabled);

                    server.state().takes = Some(steps);
                    let result = client.change_vacation(&away("Weg"), &seen).await;
                    if result.is_ok() {
                        break;
                    }
                    assert_eq!(server.effects(), [runs], "after {steps} steps");
                    assert!(!client.vacation().await.unwrap().is_enabled);
                    // Trying again works, from what the page still shows.
                    server.state().takes = None;
                    client.change_vacation(&away("Weg"), &seen).await.unwrap();
                    assert_eq!(server.effects(), ["reply", runs]);

                    // The way back: at worst the reply is still on, and says so.
                    server.state().takes = Some(steps);
                    if client.change_vacation(&back("Weg"), &away("Weg")).await.is_err() {
                        let on = client.vacation().await.unwrap().is_enabled;
                        assert_eq!(server.effects().contains(&"reply"), on);
                        assert!(server.effects().contains(&runs));
                        server.state().takes = None;
                        client.change_vacation(&back("Weg"), &away("Weg")).await.unwrap();
                    }
                    assert_eq!(server.effects(), [runs]);
                    steps += 1;
                }
                assert_eq!(steps, if old { 2 } else { 3 });
            }
        }
    }

    /// An older Kastell let the reply switch the filters off.
    #[tokio::test]
    async fn filters_that_were_switched_off_come_back() {
        for old in [false, true] {
            for next in [away("Bald da"), back("Weg")] {
                let server = Stalwart::new(old);
                let (_mock, client) = server.client().await;
                save(&client, &rules("a")).await;
                server.state().change_vacation(&json!({"isEnabled": true, "textBody": "Weg"}));
                assert_eq!(server.effects(), ["reply"]);
                assert!(!client.filters().await.unwrap().active);
                change(&client, &next).await;
                let expected: &[&str] = if next.is_enabled { &["reply", "rules"] } else { &["rules"] };
                assert_eq!(server.effects(), expected);
            }
        }
    }

    #[tokio::test]
    async fn a_change_from_elsewhere_is_not_overwritten() {
        let server = Stalwart::new(false);
        let (_mock, client) = server.client().await;
        save(&client, &rules("a")).await;
        change(&client, &away("Weg")).await;
        let late = client.change_vacation(&away("Bald da"), &back("Alt")).await;
        assert!(matches!(late, Err(Error::ChangedElsewhere)));
        let late = client.save_filters(&rules("b"), &Filters::default()).await;
        assert!(matches!(late, Err(Error::ChangedElsewhere)));
        assert_eq!(client.vacation().await.unwrap(), away("Weg"));
        assert_eq!(client.filters().await.unwrap().rules, rules("a"));
    }
}
