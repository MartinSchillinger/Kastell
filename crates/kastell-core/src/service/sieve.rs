//! Filter rules and the vacation reply of IMAP accounts, kept in Kastell's
//! Sieve script on the account's ManageSieve server. Both live in the one
//! script there: unlike JMAP, ManageSieve has no separate vacation setting.
//! While the reply is on, that script also runs another program's script that
//! was active before (RFC 6609), so that its filters go on.

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use super::Kastell;
use crate::account::Account;
use crate::backend::imap::sieve::{self, Sieve};
use crate::model::{
    FileInto, Filters, Includes, Rule, SCRIPT_NAME, Vacation, can_be_included, parse_includes, parse_script,
    parse_vacation, script_with,
};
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

    pub(super) async fn undo_sieve_filters(
        &self,
        account: &Account,
        before: &Filters,
        seen: &Filters,
    ) -> Result<Filters> {
        let mut sieve = self.sieve(account).await?;
        let now = undo_filters(&mut sieve, before, seen).await?;
        sieve.logout().await;
        Ok(now)
    }

    /// Also returns another program's script that this switched off.
    pub(super) async fn save_sieve_vacation(
        &self,
        account: &Account,
        vacation: &Vacation,
        seen: &Vacation,
    ) -> Result<(Vacation, Option<String>)> {
        let mut sieve = self.sieve(account).await?;
        let switched_off = save_vacation(&mut sieve, vacation, seen).await?;
        sieve.logout().await;
        Ok((vacation.clone(), switched_off))
    }

    pub(super) async fn undo_sieve_vacation(
        &self,
        account: &Account,
        before: &Vacation,
        seen: &Vacation,
        script: &str,
    ) -> Result<Vacation> {
        let mut sieve = self.sieve(account).await?;
        undo_vacation(&mut sieve, before, seen, script).await?;
        sieve.logout().await;
        Ok(before.clone())
    }
}

/// Kastell's script and what else is active on the server.
struct Stored {
    /// Empty if there is no script yet.
    text: String,
    active: bool,
    includes: Includes,
    /// Another program's script that runs, by itself or through Kastell's.
    other: Option<String>,
    /// Whether the rules run, or would if there were any.
    rules_run: bool,
    /// The names of all scripts.
    names: Vec<String>,
}

impl Stored {
    async fn read<S: AsyncRead + AsyncWrite + Unpin>(sieve: &mut Sieve<S>) -> Result<Self> {
        let scripts = sieve.scripts().await?;
        let own = scripts.iter().find(|s| s.name == SCRIPT_NAME);
        let text = match own {
            Some(_) => sieve.script(SCRIPT_NAME).await?,
            None => String::new(),
        };
        let active = own.is_some_and(|s| s.active);
        let includes = parse_includes(&text)?;
        let runs = |name: &str| active && includes.other.as_deref() == Some(name);
        let other = scripts.iter().find(|s| s.name != SCRIPT_NAME && (s.active || runs(&s.name)));
        let other = other.map(|s| s.name.clone());
        let rules_run = active && includes.other.is_none();
        let names = scripts.into_iter().map(|s| s.name).collect();
        Ok(Self { text, active, includes, other, rules_run, names })
    }

    fn rules(&self) -> Result<Vec<Rule>> {
        parse_script(&self.text)
    }

    fn filters(&self) -> Result<Filters> {
        Ok(Filters { rules: self.rules()?, active: self.rules_run, other_active: self.other.clone() })
    }

    /// The reply, which is off while the script is.
    fn vacation(&self) -> Result<Vacation> {
        let mut vacation = parse_vacation(&self.text)?.unwrap_or_default();
        vacation.is_enabled &= self.active;
        Ok(vacation)
    }

    /// Fails if a script that is to go on is gone: without it, nothing would
    /// be as it was before.
    fn check_has(&self, script: Option<&str>) -> Result<()> {
        if script.is_none_or(|script| self.names.iter().any(|name| name == script)) {
            Ok(())
        } else {
            Err(Error::ChangedElsewhere)
        }
    }

    /// Whether another program's script can run together with the reply.
    async fn can_include<S: AsyncRead + AsyncWrite + Unpin>(&self, sieve: &mut Sieve<S>, name: &str) -> Result<bool> {
        if self.active && self.other.as_deref() == Some(name) {
            return Ok(true);
        }
        self.check_has(Some(name))?;
        Ok(sieve.has_extension("include") && can_be_included(&sieve.script(name).await?))
    }

    /// Replaces the script and makes the server run it while it has
    /// something to do; otherwise it is kept but switched off.
    async fn replace<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        sieve: &mut Sieve<S>,
        rules: &[Rule],
        vacation: &Vacation,
        next_to: NextTo<'_>,
    ) -> Result<()> {
        let NextTo { other, rules_run } = next_to;
        self.check_has(other)?;
        let includes = Includes {
            // The reply of the server's own over JMAP; it would be a second.
            reply: self.includes.reply.clone().filter(|_| !vacation.is_enabled),
            other: other.filter(|_| vacation.is_enabled).map(str::to_owned),
        };
        let text = script_with(rules, Some(vacation), &includes, FileInto::ImapName);
        sieve.put_script(SCRIPT_NAME, &text).await?;
        let needed = vacation.is_enabled || (rules_run && rules.iter().any(Rule::is_complete));
        let active = if needed { Some(SCRIPT_NAME) } else { other };
        if needed || self.active {
            sieve.set_active(active).await?;
        }
        Ok(())
    }
}

/// What runs next to the vacation reply: another program's script or the
/// rules.
struct NextTo<'a> {
    other: Option<&'a str>,
    rules_run: bool,
}

/// Saves the rules unless the server's are no longer the `seen` ones, and
/// keeps the vacation reply. They take the place of another program's
/// script. ManageSieve has no versions of scripts, so there is a moment
/// between the check and the change in which another device can still be
/// faster.
async fn save_filters<S: AsyncRead + AsyncWrite + Unpin>(
    sieve: &mut Sieve<S>,
    rules: &[Rule],
    seen: &Filters,
) -> Result<Filters> {
    let stored = Stored::read(sieve).await?;
    let now = stored.filters()?;
    now.check_seen(seen)?;
    let any = rules.iter().any(Rule::is_complete);
    let vacation = stored.vacation()?;
    let next_to = NextTo { other: stored.other.as_deref().filter(|_| !any), rules_run: any };
    stored.replace(sieve, rules, &vacation, next_to).await?;
    Ok(now.after_saving(rules, any || vacation.is_enabled))
}

/// Brings back the rules and the active script from `before` a change.
async fn undo_filters<S: AsyncRead + AsyncWrite + Unpin>(
    sieve: &mut Sieve<S>,
    before: &Filters,
    seen: &Filters,
) -> Result<Filters> {
    let stored = Stored::read(sieve).await?;
    stored.filters()?.check_seen(seen)?;
    let vacation = stored.vacation()?;
    if let Some(other) = before.other_active.as_deref()
        && vacation.is_enabled
        && !stored.can_include(sieve, other).await?
    {
        return Err(Error::ChangedElsewhere);
    }
    let next_to = NextTo { other: before.other_active.as_deref(), rules_run: before.active };
    stored.replace(sieve, &before.rules, &vacation, next_to).await?;
    Ok(before.clone())
}

/// Saves the vacation reply unless the server's is no longer the `seen` one.
/// What ran before goes on next to it. Returns another program's script that
/// cannot, and is off now.
async fn save_vacation<S: AsyncRead + AsyncWrite + Unpin>(
    sieve: &mut Sieve<S>,
    vacation: &Vacation,
    seen: &Vacation,
) -> Result<Option<String>> {
    let stored = Stored::read(sieve).await?;
    if stored.vacation()? != *seen {
        return Err(Error::ChangedElsewhere);
    }
    let rules = stored.rules()?;
    let fits = match &stored.other {
        Some(other) if vacation.is_enabled => stored.can_include(sieve, other).await?,
        _ => true,
    };
    let next_to = NextTo { other: stored.other.as_deref().filter(|_| fits), rules_run: stored.rules_run };
    stored.replace(sieve, &rules, vacation, next_to).await?;
    Ok(stored.other.filter(|_| !fits))
}

/// Brings back the vacation reply from `before` a change that took the
/// place of `script`, and switches that on again.
async fn undo_vacation<S: AsyncRead + AsyncWrite + Unpin>(
    sieve: &mut Sieve<S>,
    before: &Vacation,
    seen: &Vacation,
    script: &str,
) -> Result<()> {
    let stored = Stored::read(sieve).await?;
    // Another script that is active by now is someone else's choice.
    if stored.vacation()? != *seen || stored.other.is_some() {
        return Err(Error::ChangedElsewhere);
    }
    stored.check_has(Some(script))?;
    let text = script_with(&stored.rules()?, Some(before), &Includes::default(), FileInto::ImapName);
    sieve.put_script(SCRIPT_NAME, &text).await?;
    sieve.set_active(Some(script)).await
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
        let script = script_with(&[rule("a")], Some(&away("Weg")), &Includes::default(), FileInto::ImapName);
        let seen = Filters { rules: vec![rule("a")], active: true, other_active: None };

        let (mut sieve, peer) = server(&script).await;
        let saved = save_filters(&mut sieve, &[rule("b")], &seen).await.unwrap();
        assert_eq!(saved, Filters { rules: vec![rule("b")], ..seen.clone() });
        let commands = sent(sieve, peer).await;
        assert!(
            commands.contains(&script_with(&[rule("b")], Some(&away("Weg")), &Includes::default(), FileInto::ImapName)),
            "{commands}"
        );

        let (mut sieve, peer) = server(&script).await;
        save_vacation(&mut sieve, &away("Bald da"), &away("Weg")).await.unwrap();
        let commands = sent(sieve, peer).await;
        assert!(
            commands.contains(&script_with(
                &[rule("a")],
                Some(&away("Bald da")),
                &Includes::default(),
                FileInto::ImapName
            )),
            "{commands}"
        );
    }

    /// `scripts` as LISTSCRIPTS shows them, with Kastell's among them.
    async fn server_with(scripts: &str, script: &str) -> (Sieve<tokio::io::DuplexStream>, tokio::io::DuplexStream) {
        let (client, mut server) = tokio::io::duplex(65536);
        let answers = format!("{scripts}OK\r\n{{{}}}\r\n{script}\r\nOK\r\nOK\r\nOK\r\n", script.len());
        server.write_all(answers.as_bytes()).await.unwrap();
        (Sieve::new(client), server)
    }

    #[tokio::test]
    async fn undo_switches_the_other_script_on_again() {
        let scripts = "\"other\"\r\n\"kastell\" ACTIVE\r\n";
        let script = script_with(&[rule("b")], Some(&away("Weg")), &Includes::default(), FileInto::ImapName);
        let before = Filters { rules: vec![rule("a")], active: false, other_active: Some("other".into()) };
        let seen = Filters { rules: vec![rule("b")], active: true, other_active: None };

        let off = Vacation { is_enabled: false, ..away("Weg") };
        let without_reply = script_with(&[rule("b")], Some(&off), &Includes::default(), FileInto::ImapName);
        let (mut sieve, peer) = server_with(scripts, &without_reply).await;
        assert_eq!(undo_filters(&mut sieve, &before, &seen).await.unwrap(), before);
        let commands = sent(sieve, peer).await;
        assert!(
            commands.contains(&script_with(&[rule("a")], Some(&off), &Includes::default(), FileInto::ImapName)),
            "{commands}"
        );
        assert!(commands.contains("SETACTIVE \"other\""), "{commands}");

        // Switched on since: this server cannot run both, and "Undo" does not
        // switch the reply off unasked.
        let (mut sieve, peer) = server_with(scripts, &script).await;
        let error = undo_filters(&mut sieve, &before, &seen).await.unwrap_err();
        assert!(matches!(error, Error::ChangedElsewhere), "{error}");
        assert!(!sent(sieve, peer).await.contains("PUTSCRIPT"));

        let (mut sieve, peer) = server_with(scripts, &script).await;
        undo_vacation(&mut sieve, &away("Bald da"), &away("Weg"), "other").await.unwrap();
        let commands = sent(sieve, peer).await;
        assert!(commands.contains(&script_with(
            &[rule("b")],
            Some(&away("Bald da")),
            &Includes::default(),
            FileInto::ImapName
        )));
        assert!(commands.contains("SETACTIVE \"other\""), "{commands}");

        // Whoever saves the reply hears about the script it replaces. The
        // reply is off while Kastell's script is.
        let (mut sieve, _peer) = server_with("\"other\" ACTIVE\r\n\"kastell\"\r\n", &script).await;
        let switched_off = save_vacation(&mut sieve, &away("Bald da"), &off).await.unwrap();
        assert_eq!(switched_off.as_deref(), Some("other"));

        // The other script is gone, or yet another one took over: nothing
        // would be as before.
        for scripts in ["\"kastell\" ACTIVE\r\n", "\"other\"\r\n\"third\" ACTIVE\r\n\"kastell\"\r\n"] {
            let (mut sieve, peer) = server_with(scripts, &script).await;
            let error = undo_filters(&mut sieve, &before, &seen).await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error}");
            assert!(!sent(sieve, peer).await.contains("PUTSCRIPT"));
            let (mut sieve, peer) = server_with(scripts, &script).await;
            let error = undo_vacation(&mut sieve, &away("Bald da"), &away("Weg"), "other").await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error}");
            assert!(!sent(sieve, peer).await.contains("PUTSCRIPT"));
        }
    }

    /// The commands that change something, after `change` ran on a server
    /// with `scripts` and the texts it is asked for.
    async fn changes<T, F>(
        scripts: &str,
        texts: &[&str],
        change: impl FnOnce(Sieve<tokio::io::DuplexStream>) -> F,
    ) -> (T, String)
    where
        F: Future<Output = (T, Sieve<tokio::io::DuplexStream>)>,
    {
        let (client, mut server) = tokio::io::duplex(65536);
        let mut answers = format!("{scripts}OK\r\n");
        for text in texts {
            answers += &format!("{{{}}}\r\n{text}\r\nOK\r\n", text.len());
        }
        answers += "OK\r\nOK\r\n";
        server.write_all(answers.as_bytes()).await.unwrap();
        let mut sieve = Sieve::new(client);
        sieve.extensions = vec!["include".into()];
        let (result, sieve) = change(sieve).await;
        let sent = sent(sieve, server).await;
        (result, sent[sent.find("PUTSCRIPT").unwrap_or(sent.len())..].to_owned())
    }

    #[tokio::test]
    async fn another_programs_script_goes_on_next_to_the_reply() {
        let next_to = Includes { other: Some("other".into()), ..Includes::default() };
        let write = |vacation: &Vacation, includes: &Includes| {
            script_with(&[rule("a")], Some(vacation), includes, FileInto::ImapName)
        };
        let off = write(&Vacation::default(), &Includes::default());
        let on = write(&away("Weg"), &next_to);

        let scripts = "\"other\" ACTIVE\r\n\"kastell\"\r\n";
        let (switched_off, commands) = changes(scripts, &[&off, "keep;"], |mut sieve| async {
            (save_vacation(&mut sieve, &away("Weg"), &Vacation::default()).await.unwrap(), sieve)
        })
        .await;
        assert_eq!(switched_off, None);
        assert!(commands.contains(&on), "{commands}");
        assert!(commands.contains("SETACTIVE \"kastell\""), "{commands}");

        // One that replies itself cannot, and is named.
        let (switched_off, commands) = changes(scripts, &[&off, "require \"vacation\";"], |mut sieve| async {
            (save_vacation(&mut sieve, &away("Weg"), &Vacation::default()).await.unwrap(), sieve)
        })
        .await;
        assert_eq!(switched_off.as_deref(), Some("other"));
        assert!(!commands.contains("include"), "{commands}");

        // The page says that it runs, and it does so again without the reply.
        let scripts = "\"other\"\r\n\"kastell\" ACTIVE\r\n";
        let (filters, commands) = changes(scripts, &[&on], |mut sieve| async {
            (Stored::read(&mut sieve).await.unwrap().filters().unwrap(), sieve)
        })
        .await;
        assert_eq!(filters, Filters { rules: vec![rule("a")], active: false, other_active: Some("other".into()) });
        assert_eq!(commands, "");
        let (_, commands) = changes(scripts, &[&on], |mut sieve| async {
            (save_vacation(&mut sieve, &Vacation::default(), &away("Weg")).await.unwrap(), sieve)
        })
        .await;
        assert!(commands.contains(&off), "{commands}");
        assert!(commands.contains("SETACTIVE \"other\""), "{commands}");

        // It is gone by now. The rules were off, and stay so.
        let (_, commands) = changes("\"kastell\" ACTIVE\r\n", &[&on], |mut sieve| async {
            (save_vacation(&mut sieve, &Vacation::default(), &away("Weg")).await.unwrap(), sieve)
        })
        .await;
        assert!(commands.contains("SETACTIVE \"\""), "{commands}");
    }

    #[tokio::test]
    async fn nothing_unseen_is_overwritten() {
        let changed = script_with(&[rule("a")], Some(&away("Weg")), &Includes::default(), FileInto::ImapName);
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
