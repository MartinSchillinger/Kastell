//! Calendars, contacts and filter rules of an account, each behind one
//! interface, like mail is behind [`MailBackend`].
//!
//! The service decides here, and only here, which protocol serves what:
//! a JMAP account keeps all three on its JMAP server; an IMAP account has
//! its calendars and contacts on a CalDAV and CardDAV server and its
//! filters in a Sieve script on the ManageSieve server; a Microsoft account
//! keeps all three behind Graph. A new protocol implements these traits and
//! adds its arm to the functions at the end.
//!
//! The implementations cache through the service, as the JMAP and DAV code
//! did before: the store keeps calendars, events, address books and cards
//! per account and owner.

use futures_util::future::BoxFuture;

use super::*;

/// The calendars and events of an account.
pub(super) trait CalendarSource: Sync {
    /// Brings the cached calendars and events up to date and returns
    /// whether anything changed.
    fn sync<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<bool>>;

    /// Creates an event (`existing` is `None`) or updates one in the
    /// calendars of `owner` (`""` for the user's own), and caches it.
    fn save_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        existing: Option<&'a Event>,
        draft: &'a EventDraft,
    ) -> BoxFuture<'a, Result<Event>>;

    /// Creates a copy of `original`, an event of another account or owner,
    /// in `draft.calendar_id` of `owner` (see [`EventDraft::copy_of`]), and
    /// caches it.
    fn copy_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        original: &'a Event,
        draft: &'a EventDraft,
    ) -> BoxFuture<'a, Result<Event>>;

    /// Deletes an event and forgets it in the cache.
    fn delete_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<()>>;

    /// Changes several calendars of one owner: name, colour, order,
    /// whether they are shown or synced.
    fn update_calendars<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        changes: &'a [(String, CalendarChange)],
    ) -> BoxFuture<'a, Result<()>>;
}

/// The address books and cards of an account.
pub(super) trait ContactSource: Sync {
    /// Brings the cached address books and cards up to date and returns
    /// whether anything changed.
    fn sync<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<bool>>;

    /// Creates a card (`id` is `None`) or updates one in the address books
    /// of `owner` (`""` for the user's own), and caches it.
    fn save_contact<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        id: Option<&'a str>,
        draft: &'a ContactDraft,
    ) -> BoxFuture<'a, Result<Contact>>;

    /// Deletes a card and forgets it in the cache.
    fn delete_contact<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<()>>;
}

/// The filter rules and the vacation reply of an account.
pub(super) trait FilterSource: Sync {
    fn filters<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<Filters>>;

    fn save_filters<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        rules: &'a [Rule],
    ) -> BoxFuture<'a, Result<()>>;

    fn vacation<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<Vacation>>;

    fn save_vacation<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        vacation: &'a Vacation,
    ) -> BoxFuture<'a, Result<()>>;
}

/// Calendars, contacts and filters on the account's JMAP server.
struct Jmap;

/// Calendars on a CalDAV server, contacts on a CardDAV server. They have
/// no other owners than the user, so `owner` is always `""`.
struct Dav;

/// Filters and the vacation reply in Kastell's Sieve script, over
/// ManageSieve.
struct Sieve;

impl CalendarSource for Jmap {
    fn sync<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<bool>> {
        Box::pin(kastell.sync_jmap_calendars(account))
    }

    fn save_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        existing: Option<&'a Event>,
        draft: &'a EventDraft,
    ) -> BoxFuture<'a, Result<Event>> {
        Box::pin(kastell.save_jmap_event(account, owner, existing, draft))
    }

    fn copy_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        original: &'a Event,
        draft: &'a EventDraft,
    ) -> BoxFuture<'a, Result<Event>> {
        Box::pin(kastell.copy_jmap_event(account, owner, original, draft))
    }

    fn delete_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.delete_jmap_event(account, owner, id))
    }

    fn update_calendars<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        changes: &'a [(String, CalendarChange)],
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.update_jmap_calendars(account, owner, changes))
    }
}

impl ContactSource for Jmap {
    fn sync<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<bool>> {
        Box::pin(kastell.sync_jmap_contacts(account))
    }

    fn save_contact<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        id: Option<&'a str>,
        draft: &'a ContactDraft,
    ) -> BoxFuture<'a, Result<Contact>> {
        Box::pin(kastell.save_jmap_contact(account, owner, id, draft))
    }

    fn delete_contact<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        owner: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.delete_jmap_contact(account, owner, id))
    }
}

impl FilterSource for Jmap {
    fn filters<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<Filters>> {
        Box::pin(async move { kastell.connect(account).await?.filters().await })
    }

    fn save_filters<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        rules: &'a [Rule],
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { kastell.connect(account).await?.save_filters(rules).await })
    }

    fn vacation<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<Vacation>> {
        Box::pin(async move { kastell.connect(account).await?.vacation().await })
    }

    fn save_vacation<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        vacation: &'a Vacation,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { kastell.connect(account).await?.set_vacation(vacation).await })
    }
}

impl CalendarSource for Dav {
    fn sync<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move { kastell.sync_dav_calendars(account).await.map_err(|e| dav::dav_error(account, e)) })
    }

    fn save_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        existing: Option<&'a Event>,
        draft: &'a EventDraft,
    ) -> BoxFuture<'a, Result<Event>> {
        Box::pin(kastell.save_dav_event(account, existing, draft))
    }

    fn copy_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        original: &'a Event,
        draft: &'a EventDraft,
    ) -> BoxFuture<'a, Result<Event>> {
        Box::pin(kastell.copy_dav_event(account, original, draft))
    }

    fn delete_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.delete_dav_event(account, id))
    }

    fn update_calendars<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        changes: &'a [(String, CalendarChange)],
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { kastell.update_dav_calendars(account, changes) })
    }
}

impl ContactSource for Dav {
    fn sync<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move { kastell.sync_dav_contacts(account).await.map_err(|e| dav::dav_error(account, e)) })
    }

    fn save_contact<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        id: Option<&'a str>,
        draft: &'a ContactDraft,
    ) -> BoxFuture<'a, Result<Contact>> {
        Box::pin(kastell.save_dav_contact(account, id, draft))
    }

    fn delete_contact<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.delete_dav_contact(account, id))
    }
}

impl FilterSource for Sieve {
    fn filters<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<Filters>> {
        Box::pin(kastell.sieve_filters(account))
    }

    fn save_filters<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        rules: &'a [Rule],
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.save_sieve_filters(account, rules))
    }

    fn vacation<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<Vacation>> {
        Box::pin(kastell.sieve_vacation(account))
    }

    fn save_vacation<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        vacation: &'a Vacation,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.save_sieve_vacation(account, vacation))
    }
}

/// Calendars, contacts and the vacation reply of a Microsoft account, over
/// Graph. Its calendars belong to the user only, so `owner` is `""`.
struct Graph;

impl CalendarSource for Graph {
    fn sync<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<bool>> {
        Box::pin(kastell.sync_graph_calendars(account))
    }

    fn save_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        existing: Option<&'a Event>,
        draft: &'a EventDraft,
    ) -> BoxFuture<'a, Result<Event>> {
        Box::pin(kastell.save_graph_event(account, existing, draft))
    }

    fn copy_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        original: &'a Event,
        draft: &'a EventDraft,
    ) -> BoxFuture<'a, Result<Event>> {
        Box::pin(kastell.copy_graph_event(account, original, draft))
    }

    fn delete_event<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.delete_graph_event(account, id))
    }

    /// Name, colour, order and whether a calendar is shown or synced are
    /// Kastell's own settings, as with CalDAV.
    fn update_calendars<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        changes: &'a [(String, CalendarChange)],
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { kastell.update_dav_calendars(account, changes) })
    }
}

impl ContactSource for Graph {
    fn sync<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<bool>> {
        Box::pin(kastell.sync_graph_contacts(account))
    }

    fn save_contact<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        id: Option<&'a str>,
        draft: &'a ContactDraft,
    ) -> BoxFuture<'a, Result<Contact>> {
        Box::pin(kastell.save_graph_contact(account, id, draft))
    }

    fn delete_contact<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        _owner: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.delete_graph_contact(account, id))
    }
}

/// Graph has the vacation reply; inbox rules (messageRules) come later.
impl FilterSource for Graph {
    fn filters<'a>(&'a self, _: &'a Kastell, _: &'a Account) -> BoxFuture<'a, Result<Filters>> {
        no_filters()
    }

    fn save_filters<'a>(&'a self, _: &'a Kastell, _: &'a Account, _: &'a [Rule]) -> BoxFuture<'a, Result<()>> {
        no_filters()
    }

    fn vacation<'a>(&'a self, kastell: &'a Kastell, account: &'a Account) -> BoxFuture<'a, Result<Vacation>> {
        Box::pin(kastell.graph_vacation(account))
    }

    fn save_vacation<'a>(
        &'a self,
        kastell: &'a Kastell,
        account: &'a Account,
        vacation: &'a Vacation,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(kastell.save_graph_vacation(account, vacation))
    }
}

/// Accounts without mail have no filter rules or vacation reply.
struct NoFilters;

fn no_filters<T: Send + 'static>() -> BoxFuture<'static, Result<T>> {
    Box::pin(async { Err(Error::MissingCapability("filters".into())) })
}

impl FilterSource for NoFilters {
    fn filters<'a>(&'a self, _: &'a Kastell, _: &'a Account) -> BoxFuture<'a, Result<Filters>> {
        no_filters()
    }

    fn save_filters<'a>(&'a self, _: &'a Kastell, _: &'a Account, _: &'a [Rule]) -> BoxFuture<'a, Result<()>> {
        no_filters()
    }

    fn vacation<'a>(&'a self, _: &'a Kastell, _: &'a Account) -> BoxFuture<'a, Result<Vacation>> {
        no_filters()
    }

    fn save_vacation<'a>(&'a self, _: &'a Kastell, _: &'a Account, _: &'a Vacation) -> BoxFuture<'a, Result<()>> {
        no_filters()
    }
}

/// Where the account's calendars are.
pub(super) fn calendar_source(account: &Account) -> &'static dyn CalendarSource {
    match account.server {
        Server::Jmap { .. } => &Jmap,
        Server::Imap(_) | Server::Dav(_) => &Dav,
        Server::Graph { .. } => &Graph,
    }
}

/// Where the account's contacts are.
pub(super) fn contact_source(account: &Account) -> &'static dyn ContactSource {
    match account.server {
        Server::Jmap { .. } => &Jmap,
        Server::Imap(_) | Server::Dav(_) => &Dav,
        Server::Graph { .. } => &Graph,
    }
}

/// Where the account's filter rules and vacation reply are.
pub(super) fn filter_source(account: &Account) -> &'static dyn FilterSource {
    match account.server {
        Server::Jmap { .. } => &Jmap,
        Server::Imap(_) => &Sieve,
        Server::Dav(_) => &NoFilters,
        Server::Graph { .. } => &Graph,
    }
}
