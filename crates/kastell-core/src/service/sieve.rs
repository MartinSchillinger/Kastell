//! Filter rules and the vacation reply of IMAP accounts, kept in Kastell's
//! Sieve script on the account's ManageSieve server. Both live in the one
//! script there: unlike JMAP, ManageSieve has no separate vacation setting.

use super::Kastell;
use crate::account::Account;
use crate::backend::imap::sieve;
use crate::model::{FileInto, Filters, Rule, SCRIPT_NAME, Vacation, parse_script, parse_vacation, script_with};
use crate::{Error, Result};

impl Kastell {
    /// Kastell's script, whether it is active, and another active script.
    async fn sieve_state(&self, account: &Account) -> Result<(String, bool, Option<String>)> {
        let mut sieve = sieve::connect(&self.imap_config(account).await?).await.map_err(no_sieve)?;
        let scripts = sieve.scripts().await?;
        let own = scripts.iter().find(|s| s.name == SCRIPT_NAME);
        let text = match own {
            Some(_) => sieve.script(SCRIPT_NAME).await?,
            None => String::new(),
        };
        let other = scripts.iter().find(|s| s.active && s.name != SCRIPT_NAME).map(|s| s.name.clone());
        let active = own.is_some_and(|s| s.active);
        sieve.logout().await;
        Ok((text, active, other))
    }

    pub(super) async fn sieve_filters(&self, account: &Account) -> Result<Filters> {
        let (text, active, other_active) = self.sieve_state(account).await?;
        Ok(Filters { rules: parse_script(&text), active, other_active })
    }

    pub(super) async fn sieve_vacation(&self, account: &Account) -> Result<Vacation> {
        let (text, _, _) = self.sieve_state(account).await?;
        Ok(parse_vacation(&text).unwrap_or_default())
    }

    pub(super) async fn save_sieve_filters(&self, account: &Account, rules: &[Rule]) -> Result<()> {
        let (text, _, _) = self.sieve_state(account).await?;
        self.write_sieve(account, rules, &parse_vacation(&text).unwrap_or_default()).await
    }

    pub(super) async fn save_sieve_vacation(&self, account: &Account, vacation: &Vacation) -> Result<()> {
        let (text, _, _) = self.sieve_state(account).await?;
        self.write_sieve(account, &parse_script(&text), vacation).await
    }

    /// Writes Kastell's script and makes it the active one while it has
    /// something to do; otherwise it is kept but switched off.
    async fn write_sieve(&self, account: &Account, rules: &[Rule], vacation: &Vacation) -> Result<()> {
        let mut sieve = sieve::connect(&self.imap_config(account).await?).await.map_err(no_sieve)?;
        let text = script_with(rules, Some(vacation), FileInto::ImapName);
        sieve.put_script(SCRIPT_NAME, &text).await?;
        let needed = rules.iter().any(Rule::is_complete) || vacation.is_enabled;
        if needed {
            sieve.set_active(Some(SCRIPT_NAME)).await?;
        } else if sieve.scripts().await?.iter().any(|s| s.active && s.name == SCRIPT_NAME) {
            sieve.set_active(None).await?;
        }
        sieve.logout().await;
        Ok(())
    }
}

/// A server without ManageSieve has no filters, which is not a failure of
/// the account.
fn no_sieve(error: Error) -> Error {
    match error {
        Error::Unauthorized => Error::Unauthorized,
        Error::Io(_) | Error::Imap(_) => Error::MissingCapability("ManageSieve".into()),
        other => other,
    }
}
