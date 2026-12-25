//! Filter rules and the vacation reply: on the JMAP server, in Kastell's
//! Sieve script on the ManageSieve server of an IMAP account, or behind
//! Graph, which has only the vacation reply (inbox rules, messageRules, come
//! later). Accounts without mail have neither.

use super::*;

fn no_filters() -> Error {
    Error::MissingCapability("filters".into())
}

impl Kastell {
    /// The vacation response of an account.
    pub async fn vacation(&self, account: &Account) -> Result<Vacation> {
        match &account.server {
            Server::Jmap { .. } => self.connect(account).await?.vacation().await,
            Server::Imap(_) => self.sieve_vacation(account).await,
            Server::Graph { .. } => self.graph_vacation(account).await,
            Server::Dav(_) => Err(no_filters()),
        }
    }

    /// Saves the vacation reply. `seen` is the server's version the change
    /// is based on: if the server has another one by now, nothing is
    /// written and the error is [`Error::ChangedElsewhere`]. Returns the
    /// server's version afterwards, which is `seen` for the next change.
    pub async fn save_vacation(&self, account: &Account, vacation: &Vacation, seen: &Vacation) -> Result<Vacation> {
        Ok(self.change_vacation(account, vacation, seen).await?.0)
    }

    /// Like [`Self::save_vacation`]. Also returns the name of another
    /// program's script this switched off, for [`Self::undo_vacation`].
    pub async fn change_vacation(
        &self,
        account: &Account,
        vacation: &Vacation,
        seen: &Vacation,
    ) -> Result<(Vacation, Option<String>)> {
        match &account.server {
            Server::Jmap { .. } => self.connect(account).await?.change_vacation(vacation, seen).await,
            Server::Imap(_) => self.save_sieve_vacation(account, vacation, seen).await,
            Server::Graph { .. } => Ok((self.save_graph_vacation(account, vacation, seen).await?, None)),
            Server::Dav(_) => Err(no_filters()),
        }
    }

    /// Takes a change of the vacation reply back: saves the reply from
    /// `before` it and switches on the script it `switched_off`. `seen` and
    /// the result are as in [`Self::save_vacation`].
    pub async fn undo_vacation(
        &self,
        account: &Account,
        before: &Vacation,
        seen: &Vacation,
        switched_off: Option<&str>,
    ) -> Result<Vacation> {
        if let (Server::Imap(_), Some(script)) = (&account.server, switched_off) {
            return match self.undo_sieve_vacation(account, before, seen, script).await {
                Err(Error::ChangedElsewhere)
                    if self.vacation(account).await? == *before
                        && self.filters(account).await?.other_active.as_deref() == Some(script) =>
                {
                    Ok(before.clone())
                }
                result => result,
            };
        }
        let now = match self.save_vacation(account, before, seen).await {
            // An earlier try got through, only its answer did not.
            Err(Error::ChangedElsewhere) if self.vacation(account).await? == *before => before.clone(),
            result => result?,
        };
        if let (Server::Jmap { .. }, Some(script)) = (&account.server, switched_off) {
            self.connect(account).await?.activate_script(script).await?;
        }
        Ok(now)
    }

    /// The filter rules Kastell keeps on the server.
    pub async fn filters(&self, account: &Account) -> Result<Filters> {
        match &account.server {
            Server::Jmap { .. } => self.connect(account).await?.filters().await,
            Server::Imap(_) => self.sieve_filters(account).await,
            Server::Graph { .. } | Server::Dav(_) => Err(no_filters()),
        }
    }

    /// Replaces the filter rules, with `seen` and the result as in
    /// [`Self::save_vacation`].
    pub async fn save_filters(&self, account: &Account, rules: &[Rule], seen: &Filters) -> Result<Filters> {
        match &account.server {
            Server::Jmap { .. } => self.connect(account).await?.save_filters(rules, seen).await,
            Server::Imap(_) => self.save_sieve_filters(account, rules, seen).await,
            Server::Graph { .. } | Server::Dav(_) => Err(no_filters()),
        }
    }

    /// Takes a change of the rules back: saves those from `before` it and
    /// switches on the script that was active then. `seen` and the result
    /// are as in [`Self::save_vacation`].
    pub async fn undo_filters(&self, account: &Account, before: &Filters, seen: &Filters) -> Result<Filters> {
        let undone = match &account.server {
            Server::Jmap { .. } => self.connect(account).await?.undo_filters(before, seen).await,
            Server::Imap(_) => self.undo_sieve_filters(account, before, seen).await,
            Server::Graph { .. } | Server::Dav(_) => Err(no_filters()),
        };
        match undone {
            // An earlier try got through, only its answer did not.
            Err(Error::ChangedElsewhere) if self.filters(account).await? == *before => Ok(before.clone()),
            result => result,
        }
    }
}
