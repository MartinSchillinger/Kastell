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
        match &account.server {
            Server::Jmap { .. } => self.connect(account).await?.set_vacation(vacation, seen).await,
            Server::Imap(_) => self.save_sieve_vacation(account, vacation, seen).await,
            Server::Graph { .. } => self.save_graph_vacation(account, vacation, seen).await,
            Server::Dav(_) => Err(no_filters()),
        }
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
}
