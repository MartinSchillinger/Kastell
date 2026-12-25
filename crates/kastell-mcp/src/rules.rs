//! The vacation reply and the filter rules Kastell keeps on the server.

use jiff::civil::Time;
use kastell_core::model::{Rule, RuleField, RuleMailbox, Vacation};

use super::*;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VacationArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// Whether the reply goes out.
    pub enabled: bool,
    /// Subject of the reply; the server picks one when empty.
    #[serde(default)]
    pub subject: Option<String>,
    /// The reply text. Needed when enabled.
    #[serde(default)]
    pub text: Option<String>,
    /// First day the reply goes out, YYYY-MM-DD; right away when empty.
    #[serde(default)]
    pub first_day: Option<String>,
    /// Last day the reply goes out, YYYY-MM-DD; until turned off when empty.
    #[serde(default)]
    pub last_day: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct VacationInfo {
    pub enabled: bool,
    pub subject: String,
    pub text: String,
    /// YYYY-MM-DD, in the computer's time zone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_day: Option<String>,
    /// YYYY-MM-DD, in the computer's time zone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_day: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct RuleInfo {
    /// What the rule looks at: "from" (sender), "to" (a recipient in To or
    /// Cc) or "subject".
    pub field: String,
    /// Text the field contains for the rule to apply.
    pub value: String,
    /// Mailbox id or role the mail goes to. On read, the folder's name
    /// follows in move_to_name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_to_name: Option<String>,
    #[serde(default)]
    pub mark_read: bool,
    #[serde(default)]
    pub flag: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FiltersInfo {
    /// In order; the first that applies wins.
    pub rules: Vec<RuleInfo>,
    /// Whether Kastell's rules are the active script on the server.
    pub active: bool,
    /// The name of another program's script that is active instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_active: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetFiltersArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// All rules, in order; they replace the current ones. Each needs a value
    /// and at least one of move_to, mark_read or flag. Get the current ones
    /// with list_filters first.
    pub rules: Vec<RuleInfo>,
}

#[tool_router(router = rule_router, vis = "pub(crate)")]
impl KastellMcp {
    #[tool(description = "Read the vacation reply (automatic answer while the user is away).")]
    async fn get_vacation(&self, Parameters(args): Parameters<AccountArgs>) -> Result<Json<VacationInfo>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let vacation = self.core.vacation(&account).await.map_err(error)?;
        let zone = TimeZone::system();
        let local = |value: &Option<String>, end: bool| {
            let at: Timestamp = value.as_deref()?.parse().ok()?;
            // The end is the start of the day after the last one.
            let at = if end { at.checked_sub(1.second()).ok()? } else { at };
            Some(at.to_zoned_datetime(zone.clone()).date().to_string())
        };
        Ok(Json(VacationInfo {
            enabled: vacation.is_enabled,
            subject: vacation.subject.clone().unwrap_or_default(),
            text: vacation.text_body.clone().unwrap_or_default(),
            first_day: local(&vacation.from_date, false),
            last_day: local(&vacation.to_date, true),
        }))
    }

    #[tool(description = "Ask to turn the vacation reply on (with text and optional days) or off. Needs \
        draft access. The user must confirm in the Kastell window; this waits up to five minutes.")]
    async fn set_vacation(&self, Parameters(args): Parameters<VacationArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let zone = TimeZone::system();
        let start_of = |date: Date| -> Result<String, String> {
            let at = date.to_datetime(Time::midnight()).to_zoned_datetime(zone.clone()).map_err(|e| e.to_string())?;
            Ok(at.timestamp().to_string())
        };
        let first = nonempty(&args.first_day).map(day).transpose()?;
        let last = nonempty(&args.last_day).map(day).transpose()?;
        if let (Some(first), Some(last)) = (first, last)
            && last < first
        {
            return Err("The last day is before the first one.".into());
        }
        let text = nonempty(&args.text).map(str::to_owned);
        if args.enabled && text.is_none() {
            return Err("The vacation reply needs a text.".into());
        }
        let vacation = Vacation {
            is_enabled: args.enabled,
            from_date: first.map(start_of).transpose()?,
            to_date: last.map(|d| d.tomorrow().map_err(|e| e.to_string()).and_then(start_of)).transpose()?,
            subject: nonempty(&args.subject).map(str::to_owned),
            text_body: text,
            html_body: None,
        };
        // What the user agrees to replace is what is there now, not what
        // someone changes while the question is open.
        let seen = self.core.vacation(&account).await.map_err(error)?;
        let subject = vacation.subject.clone().unwrap_or_default();
        self.confirmed(&account, Action::SetVacation { enabled: args.enabled, subject }).await?;
        let (_, switched_off) = self.core.change_vacation(&account, &vacation, &seen).await.map_err(error)?;
        let mut result = format!("The vacation reply is {}.", if args.enabled { "on" } else { "off" });
        if let Some(script) = switched_off {
            result += &format!(" The filter script \"{script}\" is off now: it cannot run together with the reply.");
        }
        Ok(Json(Done { result }))
    }

    #[tool(description = "List the filter rules Kastell keeps on the server (sort mail into folders, mark it \
        read or flag it).")]
    async fn list_filters(&self, Parameters(args): Parameters<AccountArgs>) -> Result<Json<FiltersInfo>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let filters = self.core.filters(&account).await.map_err(error)?;
        let rules = filters
            .rules
            .iter()
            .map(|rule| RuleInfo {
                field: field_name(rule.field).into(),
                value: rule.value.clone(),
                move_to: rule.move_to.as_ref().map(|m| m.id.clone()),
                move_to_name: rule.move_to.as_ref().map(|m| m.name.clone()),
                mark_read: rule.mark_read,
                flag: rule.flag,
            })
            .collect();
        Ok(Json(FiltersInfo { rules, active: filters.active, other_active: filters.other_active }))
    }

    #[tool(description = "Ask to replace all filter rules Kastell keeps on the server. Read them with \
        list_filters first and send the whole list. Needs draft access. The user must confirm in the Kastell \
        window; this waits up to five minutes.")]
    async fn set_filters(&self, Parameters(args): Parameters<SetFiltersArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let mut rules = Vec::with_capacity(args.rules.len());
        for info in &args.rules {
            let field = match info.field.trim().to_ascii_lowercase().as_str() {
                "from" => RuleField::From,
                "to" => RuleField::To,
                "subject" => RuleField::Subject,
                other => return Err(format!("{other} is not a field; use from, to or subject.")),
            };
            let move_to = match info.move_to.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                Some(key) => {
                    let id = self.mailbox(&account, Some(key)).await?;
                    let mailboxes = self.core.cached_mailboxes(account.id).map_err(error)?;
                    let name = mailboxes.iter().find(|m| m.id == id).map(|m| m.name.clone()).unwrap_or_default();
                    Some(RuleMailbox { id, name })
                }
                None => None,
            };
            let rule = Rule {
                field,
                value: info.value.trim().to_owned(),
                move_to,
                mark_read: info.mark_read,
                flag: info.flag,
            };
            if !rule.is_complete() {
                return Err(format!(
                    "The rule for \"{}\" needs a value and at least one of move_to, mark_read or flag.",
                    info.value
                ));
            }
            rules.push(rule);
        }
        // As with the vacation reply.
        let seen = self.core.filters(&account).await.map_err(error)?;
        self.confirmed(&account, Action::SetFilters { count: rules.len() }).await?;
        self.core.save_filters(&account, &rules, &seen).await.map_err(error)?;
        Ok(Json(Done { result: format!("Saved {} filter rule(s).", rules.len()) }))
    }
}

fn field_name(field: RuleField) -> &'static str {
    match field {
        RuleField::From => "from",
        RuleField::To => "to",
        RuleField::Subject => "subject",
    }
}
