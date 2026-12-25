//! What the MCP server may do with each account, and the requests
//! waiting for the user's approval.

use super::*;

impl Kastell {
    /// How assistants may use an account through MCP.
    pub fn mcp_access(&self, account: AccountId) -> Result<crate::mcp::Access> {
        self.reads().mcp_access(account)
    }

    pub fn set_mcp_access(&self, account: AccountId, access: crate::mcp::Access) -> Result<()> {
        self.store().set_mcp_access(account, access)
    }

    /// Allows what was allowed `before`, unless it is no longer `after`.
    pub fn undo_mcp_access(
        &self,
        account: AccountId,
        before: crate::mcp::Access,
        after: crate::mcp::Access,
    ) -> Result<()> {
        let store = self.store();
        if store.mcp_access(account)? != after {
            return Err(Error::ChangedElsewhere);
        }
        store.set_mcp_access(account, before)
    }

    /// Requests that wait for the user's confirmation, oldest first.
    /// Requests left behind by a stopped MCP server expire here.
    pub fn pending_mcp_requests(&self) -> Result<Vec<crate::mcp::Request>> {
        let now = SystemTime::now();
        let mut pending = self.reads().pending_mcp_requests()?;
        for stale in pending.iter().filter(|r| r.is_stale(now)) {
            self.store().decide_mcp_request(&stale.id, crate::mcp::RequestStatus::Expired)?;
        }
        pending.retain(|r| !r.is_stale(now));
        Ok(pending)
    }

    /// The user approves or denies a request.
    pub fn decide_mcp_request(&self, id: &str, approve: bool) -> Result<bool> {
        use crate::mcp::RequestStatus;
        self.store().decide_mcp_request(id, if approve { RequestStatus::Approved } else { RequestStatus::Denied })
    }

    /// Puts an action in front of the user without waiting for the answer.
    pub fn request_confirmation(&self, account: AccountId, action: crate::mcp::Action) -> Result<crate::mcp::Request> {
        let request = crate::mcp::Request::new(account, action);
        self.store().save_mcp_request(&request)?;
        Ok(request)
    }

    /// Asks the user to confirm an action in Kastell and waits for the
    /// answer. Gives up after `timeout`; the request then expires.
    pub async fn confirm(
        &self,
        account: AccountId,
        action: crate::mcp::Action,
        timeout: std::time::Duration,
    ) -> Result<crate::mcp::RequestStatus> {
        use crate::mcp::RequestStatus;
        let request = self.request_confirmation(account, action)?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let status = self.store().mcp_request(&request.id)?.map(|r| r.status).unwrap_or(RequestStatus::Denied);
            if status != RequestStatus::Pending {
                return Ok(status);
            }
            if std::time::Instant::now() >= deadline {
                self.store().decide_mcp_request(&request.id, RequestStatus::Expired)?;
                // The user may have decided at the last moment.
                return Ok(self.store().mcp_request(&request.id)?.map(|r| r.status).unwrap_or(RequestStatus::Expired));
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    }
}
