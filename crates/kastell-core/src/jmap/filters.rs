//! Server-side mail rules: the vacation response (RFC 8621, section 8) and
//! Sieve filters (JMAP for Sieve Scripts, RFC 9661).
//!
//! Kastell does not ask people to write Sieve. It keeps simple rules
//! ("mail from … goes to folder …") in a script of its own, named
//! [`SCRIPT_NAME`], and stores the rules as JSON in a comment of that
//! script, so it can show them again. Scripts written by other programs are
//! left alone until the user saves rules in Kastell, which then makes its
//! own script the active one.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::client::response_args;
use super::{JmapClient, MethodCall, capability};
use crate::{Error, Result};

/// The name of the Sieve script Kastell writes.
pub const SCRIPT_NAME: &str = "kastell";

/// The comment line that carries the rules in Kastell's script.
const RULES_MARKER: &str = "# kastell-rules: ";
/// The comment line that carries the vacation reply, on servers where it
/// lives in the script too (ManageSieve).
const VACATION_MARKER: &str = "# kastell-vacation: ";

/// How a script names the folder a rule moves mail to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileInto {
    /// By id, with the name as fallback (RFC 9042, on JMAP servers).
    MailboxId,
    /// By its full IMAP name, which the rule keeps as id.
    ImapName,
}

/// The automatic reply while the user is away.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vacation {
    #[serde(default)]
    pub is_enabled: bool,
    /// UTC date-time (RFC 3339) from which replies are sent, if limited.
    #[serde(default)]
    pub from_date: Option<String>,
    /// UTC date-time after which no replies are sent, if limited.
    #[serde(default)]
    pub to_date: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub text_body: Option<String>,
}

/// What part of a message a rule looks at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleField {
    /// The sender's address or name.
    #[default]
    From,
    /// A recipient in To or Cc.
    To,
    Subject,
}

/// One rule: if `field` contains `value`, do what the rule says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub field: RuleField,
    pub value: String,
    /// Move the message to this mailbox.
    #[serde(default)]
    pub move_to: Option<RuleMailbox>,
    #[serde(default)]
    pub mark_read: bool,
    #[serde(default)]
    pub flag: bool,
}

/// A mailbox a rule moves messages to. The name is a fallback for servers
/// that do not know the mailbox id any more.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleMailbox {
    pub id: String,
    pub name: String,
}

impl Rule {
    /// A rule without a value or without anything to do is left out.
    pub fn is_complete(&self) -> bool {
        !self.value.trim().is_empty() && (self.move_to.is_some() || self.mark_read || self.flag)
    }
}

/// The rules as the server has them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    pub rules: Vec<Rule>,
    /// Whether Kastell's script is the active one.
    pub active: bool,
    /// The name of another active script, which saving would replace.
    pub other_active: Option<String>,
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

/// A Sieve string literal.
fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The Sieve script for a set of rules. Incomplete rules are left out.
pub fn script(rules: &[Rule]) -> String {
    script_with(rules, None, FileInto::MailboxId)
}

/// The Sieve script for rules and, where the server keeps it in the
/// script, the vacation reply.
pub fn script_with(rules: &[Rule], vacation: Option<&Vacation>, file_into: FileInto) -> String {
    let rules: Vec<&Rule> = rules.iter().filter(|r| r.is_complete()).collect();
    let json = serde_json::to_string(&rules).expect("rules are JSON");
    let mut out = String::new();
    out.push_str("# Written by Kastell. Edit these filters in Kastell: changes made here are overwritten.\n");
    out.push_str(RULES_MARKER);
    out.push_str(&json);
    out.push('\n');
    if let Some(vacation) = vacation {
        out.push_str(VACATION_MARKER);
        out.push_str(&serde_json::to_string(vacation).expect("vacation is JSON"));
        out.push('\n');
    }
    let mut extensions = vec!["fileinto"];
    if file_into == FileInto::MailboxId {
        extensions.push("mailboxid");
    }
    extensions.push("imap4flags");
    let vacation = vacation.filter(|v| v.is_enabled);
    if vacation.is_some() {
        extensions.extend(["vacation", "date", "relational"]);
    }
    let list: Vec<String> = extensions.iter().map(|e| quote(e)).collect();
    out.push_str(&format!("require [{}];\n", list.join(", ")));
    if let Some(vacation) = vacation {
        // Before the rules, whose `stop` would skip it. Times compare as
        // text in UTC: "2026-12-24T08:00:00" sorts like the time it names.
        let bound = |date: &Option<String>, op: &str| {
            date.as_deref().map(|d| {
                let utc = d.trim_end_matches('Z').chars().take(19).collect::<String>();
                format!("currentdate :zone \"+0000\" :value \"{op}\" \"iso8601\" {}", quote(&utc))
            })
        };
        let tests: Vec<String> =
            [bound(&vacation.from_date, "ge"), bound(&vacation.to_date, "le")].into_iter().flatten().collect();
        let subject = vacation.subject.as_deref().map(|s| format!(":subject {} ", quote(s))).unwrap_or_default();
        let reply = format!("vacation {subject}{};", quote(vacation.text_body.as_deref().unwrap_or_default()));
        if tests.is_empty() {
            out.push_str(&format!("{reply}\n"));
        } else {
            out.push_str(&format!("if allof ({}) {{\n    {reply}\n}}\n", tests.join(", ")));
        }
    }
    for rule in rules {
        let value = quote(rule.value.trim());
        let test = match rule.field {
            RuleField::From => format!("address :contains \"from\" {value}"),
            RuleField::To => format!("address :contains [\"to\", \"cc\"] {value}"),
            RuleField::Subject => format!("header :contains \"subject\" {value}"),
        };
        let test = match rule.field {
            // Also the display name, which address tests do not see.
            RuleField::From => format!("anyof ({test}, header :contains \"from\" {value})"),
            _ => test,
        };
        out.push_str(&format!("if {test} {{\n"));
        let mut flags = Vec::new();
        if rule.mark_read {
            flags.push("\"\\\\Seen\"");
        }
        if rule.flag {
            flags.push("\"\\\\Flagged\"");
        }
        if !flags.is_empty() {
            out.push_str(&format!("    addflag [{}];\n", flags.join(", ")));
        }
        if let Some(mailbox) = &rule.move_to {
            match file_into {
                FileInto::MailboxId => {
                    out.push_str(&format!("    fileinto :mailboxid {} {};\n", quote(&mailbox.id), quote(&mailbox.name)))
                }
                FileInto::ImapName => out.push_str(&format!(
                    "    fileinto {};\n",
                    quote(&crate::backend::imap::convert::decode_mailbox_name(&mailbox.id))
                )),
            }
            out.push_str("    stop;\n");
        }
        out.push_str("}\n");
    }
    out
}

/// Reads the vacation reply back from a script Kastell wrote.
pub fn parse_vacation(text: &str) -> Option<Vacation> {
    text.lines().find_map(|line| line.strip_prefix(VACATION_MARKER)).and_then(|json| serde_json::from_str(json).ok())
}

/// Reads the rules back from a script Kastell wrote.
pub fn parse_script(text: &str) -> Vec<Rule> {
    text.lines()
        .find_map(|line| line.strip_prefix(RULES_MARKER))
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

fn set_error(error: &Value) -> Error {
    Error::Jmap {
        kind: error["type"].as_str().unwrap_or("serverFail").to_owned(),
        description: error["description"].as_str().unwrap_or_default().to_owned(),
    }
}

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
            return Err(Error::HttpStatus { status: status.as_u16(), url: url.to_string() });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(field: RuleField, value: &str) -> Rule {
        Rule { field, value: value.into(), ..Rule::default() }
    }

    #[test]
    fn writes_sieve_for_the_rules() {
        let rules = vec![
            Rule {
                move_to: Some(RuleMailbox { id: "m1".into(), name: "Newsletter".into() }),
                mark_read: true,
                ..rule(RuleField::From, "news@example.org")
            },
            Rule { flag: true, ..rule(RuleField::Subject, "Rechnung \"dringend\"") },
            Rule { mark_read: true, ..rule(RuleField::To, "team@example.org") },
            // Nothing to do: left out.
            rule(RuleField::Subject, "ignored"),
        ];
        let text = script(&rules);
        assert!(text.contains("require [\"fileinto\", \"mailboxid\", \"imap4flags\"];"));
        assert!(text.contains(
            "if anyof (address :contains \"from\" \"news@example.org\", header :contains \"from\" \"news@example.org\") {\n    addflag [\"\\\\Seen\"];\n    fileinto :mailboxid \"m1\" \"Newsletter\";\n    stop;\n}"
        ));
        assert!(text.contains(
            "if header :contains \"subject\" \"Rechnung \\\"dringend\\\"\" {\n    addflag [\"\\\\Flagged\"];\n}"
        ));
        assert!(text.contains("address :contains [\"to\", \"cc\"] \"team@example.org\""));
        assert!(!text.contains("ignored"));
        assert_eq!(parse_script(&text), rules[..3].to_vec());
    }

    #[test]
    fn foreign_scripts_have_no_rules() {
        assert!(parse_script("require \"fileinto\";\nkeep;").is_empty());
        assert!(parse_script("# kastell-rules: not json").is_empty());
    }

    #[test]
    fn rules_need_a_value_and_an_action() {
        assert!(!rule(RuleField::From, "a").is_complete());
        assert!(!Rule { flag: true, ..rule(RuleField::From, "  ") }.is_complete());
        assert!(Rule { flag: true, ..rule(RuleField::From, "a") }.is_complete());
    }
}
