//! Filter rules and the vacation reply of IMAP accounts, kept in Kastell's
//! Sieve script on the account's ManageSieve server. Both live in the one
//! script there: unlike JMAP, ManageSieve has no separate vacation setting.

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use super::Kastell;
use crate::account::Account;
use crate::backend::imap::sieve::{self, Sieve};
use crate::model::{FileInto, Filters, Rule, SCRIPT_NAME, Vacation, parse_script, parse_vacation, script_with};
use crate::{Error, Result};

impl Kastell {
    async fn sieve(&self, account: &Account) -> Result<Sieve<TlsStream<TcpStream>>> {
        sieve::connect(&self.imap_config(account).await?).await.map_err(no_sieve)
    }

    pub(super) async fn sieve_filters(&self, account: &Account) -> Result<Filters> {
        let mut sieve = self.sieve(account).await?;
        let stored = Stored::read(&mut sieve).await?;
        sieve.logout().await;
        stored.filters()
    }

    pub(super) async fn sieve_vacation(&self, account: &Account) -> Result<Vacation> {
        let mut sieve = self.sieve(account).await?;
        let stored = Stored::read(&mut sieve).await?;
        sieve.logout().await;
        stored.vacation()
    }

    pub(super) async fn save_sieve_filters(
        &self,
        account: &Account,
        rules: &[Rule],
        seen: &Filters,
    ) -> Result<Filters> {
        let mut sieve = self.sieve(account).await?;
        let saved = save_filters(&mut sieve, rules, seen).await?;
        sieve.logout().await;
        Ok(saved)
    }

    pub(super) async fn save_sieve_vacation(
        &self,
        account: &Account,
        vacation: &Vacation,
        seen: &Vacation,
    ) -> Result<Vacation> {
        let mut sieve = self.sieve(account).await?;
        save_vacation(&mut sieve, vacation, seen).await?;
        sieve.logout().await;
        Ok(vacation.clone())
    }
}

/// Kastell's script and what else is active on the server.
struct Stored {
    /// Empty if there is no script yet.
    text: String,
    active: bool,
    other_active: Option<String>,
}

impl Stored {
    async fn read<S: AsyncRead + AsyncWrite + Unpin>(sieve: &mut Sieve<S>) -> Result<Self> {
        let scripts = sieve.scripts().await?;
        let own = scripts.iter().find(|s| s.name == SCRIPT_NAME);
        let text = match own {
            Some(_) => sieve.script(SCRIPT_NAME).await?,
            None => String::new(),
        };
        let other_active = scripts.iter().find(|s| s.active && s.name != SCRIPT_NAME).map(|s| s.name.clone());
        Ok(Self { text, active: own.is_some_and(|s| s.active), other_active })
    }

    fn filters(&self) -> Result<Filters> {
        let rules = parse_script(&self.text)?;
        Ok(Filters { rules, active: self.active, other_active: self.other_active.clone() })
    }

    fn vacation(&self) -> Result<Vacation> {
        Ok(parse_vacation(&self.text)?.unwrap_or_default())
    }

    /// Replaces the script and makes it the active one while it has
    /// something to do; otherwise it is kept but switched off. Returns
    /// whether it is active.
    async fn replace<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        sieve: &mut Sieve<S>,
        rules: &[Rule],
        vacation: &Vacation,
    ) -> Result<bool> {
        let text = script_with(rules, Some(vacation), FileInto::ImapName);
        sieve.put_script(SCRIPT_NAME, &text).await?;
        let needed = rules.iter().any(Rule::is_complete) || vacation.is_enabled;
        if needed {
            sieve.set_active(Some(SCRIPT_NAME)).await?;
        } else if self.active {
            sieve.set_active(None).await?;
        }
        Ok(needed)
    }
}

/// Saves the rules unless the server's are no longer the `seen` ones, and
/// keeps the vacation reply. ManageSieve has no versions of scripts, so
/// there is a moment between the check and the change in which another
/// device can still be faster.
async fn save_filters<S: AsyncRead + AsyncWrite + Unpin>(
    sieve: &mut Sieve<S>,
    rules: &[Rule],
    seen: &Filters,
) -> Result<Filters> {
    let stored = Stored::read(sieve).await?;
    let now = stored.filters()?;
    now.check_seen(seen)?;
    let active = stored.replace(sieve, rules, &stored.vacation()?).await?;
    Ok(now.after_saving(rules, active))
}

/// The same for the vacation reply, which keeps the rules.
async fn save_vacation<S: AsyncRead + AsyncWrite + Unpin>(
    sieve: &mut Sieve<S>,
    vacation: &Vacation,
    seen: &Vacation,
) -> Result<()> {
    let stored = Stored::read(sieve).await?;
    if stored.vacation()? != *seen {
        return Err(Error::ChangedElsewhere);
    }
    stored.replace(sieve, &parse_script(&stored.text)?, vacation).await?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::model::RuleField;

    fn rule(value: &str) -> Rule {
        Rule { field: RuleField::From, value: value.into(), flag: true, ..Rule::default() }
    }

    fn away(text: &str) -> Vacation {
        Vacation { is_enabled: true, text_body: Some(text.into()), ..Vacation::default() }
    }

    /// A server that keeps `script`, and the commands it gets.
    async fn server(script: &str) -> (Sieve<tokio::io::DuplexStream>, tokio::io::DuplexStream) {
        let (client, mut server) = tokio::io::duplex(65536);
        let answers = format!("\"kastell\" ACTIVE\r\nOK\r\n{{{}}}\r\n{script}\r\nOK\r\nOK\r\nOK\r\n", script.len());
        server.write_all(answers.as_bytes()).await.unwrap();
        (Sieve::new(client), server)
    }

    async fn sent(sieve: Sieve<tokio::io::DuplexStream>, mut server: tokio::io::DuplexStream) -> String {
        drop(sieve);
        let mut sent = String::new();
        server.read_to_string(&mut sent).await.unwrap();
        sent
    }

    #[tokio::test]
    async fn rules_and_vacation_share_the_script() {
        let script = script_with(&[rule("a")], Some(&away("Weg")), FileInto::ImapName);
        let seen = Filters { rules: vec![rule("a")], active: true, other_active: None };

        let (mut sieve, peer) = server(&script).await;
        let saved = save_filters(&mut sieve, &[rule("b")], &seen).await.unwrap();
        assert_eq!(saved, Filters { rules: vec![rule("b")], ..seen.clone() });
        let commands = sent(sieve, peer).await;
        assert!(commands.contains(&script_with(&[rule("b")], Some(&away("Weg")), FileInto::ImapName)), "{commands}");

        let (mut sieve, peer) = server(&script).await;
        save_vacation(&mut sieve, &away("Bald da"), &away("Weg")).await.unwrap();
        let commands = sent(sieve, peer).await;
        assert!(
            commands.contains(&script_with(&[rule("a")], Some(&away("Bald da")), FileInto::ImapName)),
            "{commands}"
        );
    }

    #[tokio::test]
    async fn nothing_unseen_is_overwritten() {
        let changed = script_with(&[rule("a")], Some(&away("Weg")), FileInto::ImapName);
        let cannot_read = changed.replace("\"markRead\"", "\"later\"");
        let newer_vacation = changed.replace("\"isEnabled\"", "\"later\":1,\"isEnabled\"");
        let seen = Filters { rules: vec![rule("a")], active: true, other_active: None };
        let is_changed: fn(&Error) -> bool = |e| matches!(e, Error::ChangedElsewhere);
        let is_unreadable: fn(&Error) -> bool = |e| matches!(e, Error::UnreadableRules);
        for (script, filters, vacation, expected) in [
            (&changed, &Filters::default(), &Vacation::default(), is_changed),
            // Either part stops both: they are in one script.
            (&cannot_read, &Filters::default(), &away("Weg"), is_unreadable),
            (&newer_vacation, &seen, &Vacation::default(), is_unreadable),
        ] {
            let (mut sieve, peer) = server(script).await;
            let error = save_filters(&mut sieve, &[rule("b")], filters).await.unwrap_err();
            assert!(expected(&error), "{error}");
            assert!(!sent(sieve, peer).await.contains("PUTSCRIPT"));

            let (mut sieve, peer) = server(script).await;
            let error = save_vacation(&mut sieve, &away("Bald da"), vacation).await.unwrap_err();
            assert!(expected(&error), "{error}");
            assert!(!sent(sieve, peer).await.contains("PUTSCRIPT"));
        }
    }
}
