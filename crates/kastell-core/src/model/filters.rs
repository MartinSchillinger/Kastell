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
use serde_json::Value;

use crate::{Error, Result};

/// The name of the Sieve script Kastell writes.
pub const SCRIPT_NAME: &str = "kastell";

/// The comment line that carries the rules in Kastell's script.
const RULES_MARKER: &str = "# kastell-rules: ";
/// The comment line that carries the vacation reply, on servers where it
/// lives in the script too (ManageSieve).
const VACATION_MARKER: &str = "# kastell-vacation: ";
/// The comment line that carries the [`Includes`].
const INCLUDES_MARKER: &str = "# kastell-includes: ";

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
    /// The reply as HTML, where the server keeps one (JMAP, Microsoft 365).
    #[serde(default)]
    pub html_body: Option<String>,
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
///
/// Unknown fields are an error: they are what a newer Kastell added, and
/// saving would drop them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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

/// Other scripts Kastell's script runs. A server runs only one script, so
/// without this the vacation reply and the filters would switch each other
/// off.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Includes {
    /// The script in which a JMAP server keeps the vacation reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    /// The script of another program that was active when the reply was
    /// switched on. Kastell's own rules stay off next to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
}

/// Whether `text`, the script of another program, may run together with a
/// vacation reply. One that replies by itself would answer twice, and one
/// that runs further scripts might.
pub fn can_be_included(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let required = text.split("require").skip(1).filter_map(|rest| rest.split(';').next());
    !required.into_iter().any(|names| names.contains("\"vacation") || names.contains("\"include\""))
}

/// The rules as the server has them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    pub rules: Vec<Rule>,
    /// Whether the server follows the rules: Kastell's script is the active
    /// one and runs them.
    pub active: bool,
    /// The name of another active script, which saving would replace.
    pub other_active: Option<String>,
}

impl Filters {
    /// Fails if saving would wipe something the user has not seen: `self` is
    /// what the server has now, `seen` what Kastell showed. Whether Kastell's
    /// script is active does not matter, because the vacation reply of an
    /// IMAP account switches it on and off as well.
    pub(crate) fn check_seen(&self, seen: &Self) -> Result<()> {
        let other_is_new = self.other_active.is_some() && self.other_active != seen.other_active;
        if self.rules != seen.rules || other_is_new { Err(Error::ChangedElsewhere) } else { Ok(()) }
    }

    /// What the server has after `rules` were saved over `self`. Without
    /// rules nothing takes the place of another script.
    pub(crate) fn after_saving(self, rules: &[Rule], active: bool) -> Self {
        Self {
            rules: rules.iter().filter(|r| r.is_complete()).cloned().collect(),
            active,
            other_active: self.other_active.filter(|_| !active),
        }
    }
}

/// A Sieve string literal.
fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The Sieve script for a set of rules. Incomplete rules are left out.
pub fn script(rules: &[Rule]) -> String {
    script_with(rules, None, &Includes::default(), FileInto::MailboxId)
}

/// The Sieve script for rules, the scripts to run with them and, where the
/// server keeps it in the script, the vacation reply.
pub fn script_with(rules: &[Rule], vacation: Option<&Vacation>, includes: &Includes, file_into: FileInto) -> String {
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
    let included = *includes != Includes::default();
    if included {
        out.push_str(INCLUDES_MARKER);
        out.push_str(&serde_json::to_string(includes).expect("names are JSON"));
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
    if included {
        extensions.push("include");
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
    // Optional, so that a script that is gone does not stop the others.
    for name in [&includes.reply, &includes.other].into_iter().flatten() {
        out.push_str(&format!("include :personal :optional {};\n", quote(name)));
    }
    let running = if includes.other.is_some() { Vec::new() } else { rules };
    for rule in running {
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

/// Reads the vacation reply back from a script Kastell wrote. Scripts of
/// JMAP servers have none.
pub fn parse_vacation(text: &str) -> Result<Option<Vacation>> {
    let Some(json) = text.lines().find_map(|line| line.strip_prefix(VACATION_MARKER)) else { return Ok(None) };
    let read =
        || -> serde_json::Result<(Value, Vacation)> { Ok((serde_json::from_str(json)?, serde_json::from_str(json)?)) };
    let (stored, vacation) = read().map_err(unreadable)?;
    // Like unknown fields in a rule. JMAP objects have more fields, so the
    // type itself cannot refuse them.
    let known = serde_json::to_value(&vacation)?;
    match stored.as_object().and_then(|stored| stored.keys().find(|key| known.get(key.as_str()).is_none())) {
        Some(field) => Err(unreadable(format!("unknown field {field}"))),
        None => Ok(Some(vacation)),
    }
}

/// Reads back which other scripts a script Kastell wrote runs.
pub fn parse_includes(text: &str) -> Result<Includes> {
    match text.lines().find_map(|line| line.strip_prefix(INCLUDES_MARKER)) {
        Some(json) => serde_json::from_str(json).map_err(unreadable),
        None => Ok(Includes::default()),
    }
}

/// Reads the rules back from a script Kastell wrote. No script means no
/// rules, but one without readable rules is an error, not an empty list:
/// saving over it would delete them.
pub fn parse_script(text: &str) -> Result<Vec<Rule>> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let json = text.lines().find_map(|line| line.strip_prefix(RULES_MARKER));
    serde_json::from_str(json.ok_or_else(|| unreadable("it holds no rules"))?).map_err(unreadable)
}

fn unreadable(reason: impl std::fmt::Display) -> Error {
    tracing::warn!(%reason, "cannot read Kastell's Sieve script");
    Error::UnreadableRules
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
        assert_eq!(parse_script(&text).unwrap(), rules[..3].to_vec());
    }

    #[test]
    fn runs_other_scripts_before_or_instead_of_the_rules() {
        let rules = [Rule { flag: true, ..rule(RuleField::From, "a") }];
        let write = |includes: &Includes| script_with(&rules, None, includes, FileInto::MailboxId);
        assert!(!write(&Includes::default()).contains("include"));

        let reply = Includes { reply: Some("managed".into()), other: None };
        let text = write(&reply);
        assert!(text.contains("\"imap4flags\", \"include\"];\ninclude :personal :optional \"managed\";\nif anyof"));
        assert_eq!(parse_includes(&text).unwrap(), reply);

        // The rules were off, and stay in the script for later.
        let other = Includes { other: Some("say \"hi\"\nkeep".into()), ..reply };
        let text = write(&other);
        assert!(text.contains("include :personal :optional \"say \\\"hi\\\"\nkeep\";\n"));
        assert!(!text.contains("if anyof"));
        assert_eq!(parse_includes(&text).unwrap(), other);
        assert_eq!(parse_script(&text).unwrap(), rules);

        assert!(matches!(parse_includes("# kastell-includes: {\"more\":1}"), Err(Error::UnreadableRules)));
        assert!(can_be_included(
            "# My vacation\nrequire \"fileinto\";\nif header :is \"subject\" \"vacation\" { keep; }"
        ));
        assert!(!can_be_included("require [\"fileinto\", \"Vacation-seconds\"];"));
        assert!(!can_be_included("require \"fileinto\";\r\nrequire \"include\";"));
    }

    #[test]
    fn what_cannot_be_read_is_not_taken_for_nothing() {
        assert_eq!(parse_script("").unwrap(), []);
        assert_eq!(parse_script("# kastell-rules: []\r\nkeep;\r\n").unwrap(), []);
        let rule =
            |more: &str| format!("# kastell-rules: [{{\"field\":\"from\",\"value\":\"a\",\"flag\":true{more}}}]");
        assert_eq!(parse_script(&rule("")).unwrap().len(), 1);
        for text in [
            "require \"fileinto\";\nkeep;",
            "# kastell-rules: not json",
            &rule(",\"forwardTo\":\"b\""),
            &rule(",\"moveTo\":{\"id\":\"m\",\"name\":\"M\",\"account\":\"b\"}"),
            &rule("").replace("from", "size"),
        ] {
            assert!(matches!(parse_script(text), Err(Error::UnreadableRules)), "{text}");
        }

        assert_eq!(parse_vacation("").unwrap(), None);
        assert_eq!(parse_vacation("# kastell-rules: []").unwrap(), None, "from a JMAP server");
        // An older Kastell left the HTML out.
        let vacation =
            parse_vacation("# kastell-vacation: {\"isEnabled\":true,\"textBody\":\"Weg\"}").unwrap().unwrap();
        assert!(vacation.is_enabled);
        for text in ["# kastell-vacation: {", "# kastell-vacation: {\"isEnabled\":true,\"onlyKnown\":true}"] {
            assert!(matches!(parse_vacation(text), Err(Error::UnreadableRules)), "{text}");
        }
    }

    #[test]
    fn only_what_saving_would_wipe_counts_as_changed() {
        let filters = |value: &str, active: bool, other: Option<&str>| Filters {
            rules: vec![Rule { flag: true, ..rule(RuleField::From, value) }],
            active,
            other_active: other.map(str::to_owned),
        };
        let seen = filters("a", true, None);
        assert!(filters("a", false, None).check_seen(&seen).is_ok());
        assert!(filters("b", true, None).check_seen(&seen).is_err());
        assert!(filters("a", false, Some("mine")).check_seen(&seen).is_err(), "it would be switched off");
        let seen = filters("a", false, Some("mine"));
        assert!(filters("a", false, Some("mine")).check_seen(&seen).is_ok());
        assert!(filters("a", false, None).check_seen(&seen).is_ok());
        assert!(filters("a", false, Some("new")).check_seen(&seen).is_err());
    }

    #[test]
    fn rules_need_a_value_and_an_action() {
        assert!(!rule(RuleField::From, "a").is_complete());
        assert!(!Rule { flag: true, ..rule(RuleField::From, "  ") }.is_complete());
        assert!(Rule { flag: true, ..rule(RuleField::From, "a") }.is_complete());
    }
}
