//! Filter rules and the vacation reply.

use super::*;

impl Kastell {
    /// The vacation response of an account.
    pub async fn vacation(&self, account: &Account) -> Result<Vacation> {
        filter_source(account).vacation(self, account).await
    }

    pub async fn save_vacation(&self, account: &Account, vacation: &Vacation) -> Result<()> {
        filter_source(account).save_vacation(self, account, vacation).await
    }

    /// The filter rules Kastell keeps on the server.
    pub async fn filters(&self, account: &Account) -> Result<Filters> {
        filter_source(account).filters(self, account).await
    }

    pub async fn save_filters(&self, account: &Account, rules: &[Rule]) -> Result<()> {
        filter_source(account).save_filters(self, account, rules).await
    }
}
