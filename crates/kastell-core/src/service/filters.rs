//! Filter rules and the vacation reply.

use super::*;

impl Kastell {
    /// The vacation response of an account.
    pub async fn vacation(&self, account: &Account) -> Result<Vacation> {
        if !account.is_jmap() {
            return self.sieve_vacation(account).await;
        }
        self.connect(account).await?.vacation().await
    }

    pub async fn save_vacation(&self, account: &Account, vacation: &Vacation) -> Result<()> {
        if !account.is_jmap() {
            return self.save_sieve_vacation(account, vacation).await;
        }
        self.connect(account).await?.set_vacation(vacation).await
    }

    /// The filter rules Kastell keeps on the server.
    pub async fn filters(&self, account: &Account) -> Result<Filters> {
        if !account.is_jmap() {
            return self.sieve_filters(account).await;
        }
        self.connect(account).await?.filters().await
    }

    pub async fn save_filters(&self, account: &Account, rules: &[Rule]) -> Result<()> {
        if !account.is_jmap() {
            return self.save_sieve_filters(account, rules).await;
        }
        self.connect(account).await?.save_filters(rules).await
    }
}
