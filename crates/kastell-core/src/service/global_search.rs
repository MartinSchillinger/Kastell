//! One search over everything Kastell has: mail, contacts, events and
//! files. What is on this device is found at once and offline;
//! [`Kastell::search_completely`] and [`Kastell::search_files`] add what only
//! the server knows, and [`Found`] takes that in.

use std::collections::HashMap;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::Value;

use super::*;
use crate::backend::graph::pim::SERIES_ID;
use crate::model::{FileNode, Occurrence, file_path};
use crate::search::Query;

/// A conversation, by its newest matching message.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundMail {
    pub account: AccountId,
    pub entry: ListingEntry,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoundContact {
    pub account: AccountId,
    pub contact: Contact,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoundEvent {
    pub account: AccountId,
    pub event: Event,
    /// Of a repeating event the one that runs now or comes next, else the
    /// last one.
    pub occurrence: Occurrence,
    pub calendar: Option<Calendar>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoundFile {
    pub account: AccountId,
    pub file: FileNode,
    /// The names of the folders it is in, from the top.
    pub folders: Vec<String>,
}

/// What a search over everything found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// Newest first.
    pub mails: Vec<FoundMail>,
    /// By name; those with a word that starts with the search come first.
    pub contacts: Vec<FoundContact>,
    /// Those to come, the next one first, then the past ones, the last first.
    pub events: Vec<FoundEvent>,
    /// By name.
    pub files: Vec<FoundFile>,
}

impl Found {
    pub fn is_empty(&self) -> bool {
        self.mails.is_empty() && self.contacts.is_empty() && self.events.is_empty() && self.files.is_empty()
    }

    /// Takes the messages of an account from a search that is more complete.
    pub fn set_mails(&mut self, account: AccountId, entries: Vec<ListingEntry>, limit: usize) {
        self.mails.retain(|found| found.account != account);
        self.mails.extend(entries.into_iter().map(|entry| FoundMail { account, entry }));
        self.mails.sort_by(|a, b| b.entry.email.received_at.cmp(&a.entry.email.received_at));
        self.mails.truncate(limit);
    }

    /// Adds the files of an account the server found, by their content for
    /// example. `all` are the cached files, to name the folders.
    pub fn add_files(&mut self, account: AccountId, files: Vec<FileNode>, all: &[FileNode], limit: usize) {
        for file in files {
            if !self.files.iter().any(|found| found.account == account && found.file.id == file.id) {
                self.files.push(FoundFile { account, folders: folders_of(&file, all), file });
            }
        }
        self.files.sort_by_cached_key(|found| found.file.name.to_lowercase());
        self.files.truncate(limit);
    }
}

fn folders_of(file: &FileNode, all: &[FileNode]) -> Vec<String> {
    let path = file.parent_id.as_deref().map(|id| file_path(all, id)).unwrap_or_default();
    path.into_iter().map(|folder| folder.name.clone()).collect()
}

/// The text of a contact that is searched. Telephone numbers are also there
/// without spaces and signs.
fn contact_text(contact: &Contact) -> String {
    let mut parts = vec![contact.display_name(), contact.organization().unwrap_or_default(), contact.note()];
    parts.extend(contact.emails().into_iter().map(|email| email.address));
    for phone in contact.phones() {
        parts.push(phone.number.chars().filter(char::is_ascii_digit).collect());
        parts.push(phone.number);
    }
    parts.join("\n")
}

/// The names and addresses of the people invited to an event.
fn participants(event: &Event) -> Vec<&str> {
    let people = event.data.get("participants").and_then(Value::as_object);
    let mut texts = Vec::new();
    for person in people.into_iter().flat_map(|people| people.values()) {
        for key in ["name", "email", "calendarAddress"] {
            texts.extend(person.get(key).and_then(Value::as_str));
        }
    }
    texts
}

impl Kastell {
    /// Searches the mail, contacts, events and files of `accounts` that are
    /// on this device. At most `limit` of each kind. A switched-off calendar
    /// is left out, a hidden one is not.
    pub fn search_everything(
        &self,
        accounts: &[AccountId],
        text: &str,
        now: Timestamp,
        zone: &TimeZone,
        limit: usize,
    ) -> Result<Found> {
        let query = Query::parse(text);
        let mut found = Found::default();
        if query.is_empty() {
            return Ok(found);
        }
        for &account in accounts {
            let asked = std::time::Instant::now();
            let mails = self.search_local(account, text, limit)?;
            found.set_mails(account, self.without_leaving(account, None, asked, mails), limit);
            let contacts = self.cached_contacts(account)?.into_iter();
            found.contacts.extend(
                contacts
                    .filter(|contact| query.matches(&contact_text(contact)))
                    .map(|contact| FoundContact { account, contact }),
            );
            found.events.extend(self.search_events(account, &query, now, zone)?);
            let all = self.cached_files(account)?;
            let files = all.iter().filter(|file| query.matches(&file.name)).cloned().collect();
            found.add_files(account, files, &all, limit);
        }
        found.contacts.sort_by_cached_key(|found| {
            let name = found.contact.display_name();
            let starts =
                name.split_whitespace().any(|word| query.highlights(word).first().is_some_and(|r| r.start == 0));
            (!starts, found.contact.sort_key())
        });
        found.contacts.truncate(limit);
        found.events.sort_by(|a, b| {
            let past = |event: &FoundEvent| event.occurrence.end < now;
            let by_start = a.occurrence.start.cmp(&b.occurrence.start);
            past(a).cmp(&past(b)).then(if past(a) { by_start.reverse() } else { by_start })
        });
        found.events.truncate(limit);
        Ok(found)
    }

    fn search_events(
        &self,
        account: AccountId,
        query: &Query,
        now: Timestamp,
        zone: &TimeZone,
    ) -> Result<Vec<FoundEvent>> {
        let calendars = self.cached_calendars(account)?;
        let mut found: Vec<FoundEvent> = Vec::new();
        // Microsoft lists each occurrence of a series as an event of its own:
        // their descriptions are the same, and one of them is shown.
        let mut descriptions: HashMap<String, String> = HashMap::new();
        let mut series: HashMap<String, usize> = HashMap::new();
        for event in self.cached_events(account)? {
            let calendar = calendars.iter().find(|c| c.owner == event.owner && c.id == event.calendar_id());
            if calendar.is_some_and(|c| !c.is_subscribed) {
                continue;
            }
            let description =
                descriptions.entry(event.description()).or_insert_with(|| event.description_text()).as_str();
            let (title, location) = (event.title(), event.location());
            let mut texts = vec![title.as_str(), location.as_str(), description];
            texts.extend(participants(&event));
            if !query.matches(&texts.join("\n")) {
                continue;
            }
            let Some(occurrence) = event.nearest_occurrence(now, zone) else { continue };
            let id = event.data.get(SERIES_ID).and_then(Value::as_str).map(str::to_owned);
            let hit = FoundEvent { account, event, occurrence, calendar: calendar.cloned() };
            let Some(id) = id else {
                found.push(hit);
                continue;
            };
            match series.get(&id) {
                None => {
                    series.insert(id, found.len());
                    found.push(hit);
                }
                Some(&index) => {
                    // As `Event::nearest_occurrence` chooses.
                    let (old, new) = (&found[index].occurrence, &hit.occurrence);
                    let nearer = match (old.end >= now, new.end >= now) {
                        (true, true) => new.start < old.start,
                        (false, false) => new.start > old.start,
                        (_, ahead) => ahead,
                    };
                    if nearer {
                        found[index] = hit;
                    }
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;
    use serde_json::json;

    fn account(email: &str) -> Account {
        Account::jmap(
            EmailAddress::parse(email).unwrap(),
            Url::parse("https://127.0.0.1:9/jmap/session").unwrap(),
            AuthMethod::Password { username: email.into() },
        )
    }

    fn read<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap()
    }

    fn now() -> Timestamp {
        "2026-12-25T10:00:00Z".parse().unwrap()
    }

    fn search(kastell: &Kastell, accounts: &[AccountId], text: &str) -> Found {
        kastell.search_everything(accounts, text, now(), &TimeZone::UTC, 50).unwrap()
    }

    fn event_ids(found: &Found) -> Vec<&str> {
        found.events.iter().map(|e| e.event.id.as_str()).collect()
    }

    #[test]
    fn finds_every_kind_in_the_chosen_accounts() {
        let store = Store::open_in_memory().unwrap();
        let (work, home) = (account("a@example.org"), account("b@example.org"));
        for (account, day) in [(&work, 1), (&home, 2)] {
            store.save_account(account).unwrap();
            let email = json!({"id": "m", "threadId": "t", "subject": "Projekt Müller",
                "receivedAt": format!("2026-12-0{day}T00:00:00Z")});
            store.save_emails(account.id, &[read::<Email>(email)], false).unwrap();
            let contacts = json!([
                {"id": "c1", "name": {"full": "Jürgen Müller"}, "phones": {"1": {"number": "+49 170 / 123-45"}}},
                {"id": "c2", "name": {"full": "Eva Schmitt"}, "organizations": {"1": {"name": "Obermüller AG"}}},
                {"id": "c3", "name": {"full": "Bea Adler"}},
            ]);
            store.save_contacts(account.id, &read::<Vec<Contact>>(contacts)).unwrap();
            let event = json!({"id": "e", "title": "Essen", "start": "2026-12-26T12:00:00",
                "participants": {"1": {"name": "Jürgen Müller"}}});
            store.save_events(account.id, &[read::<Event>(event)]).unwrap();
        }
        let files = json!([
            {"id": "d", "@type": "Directory", "name": "Kunden"},
            {"id": "f", "@type": "File", "name": "Müller.pdf", "parentId": "d"},
        ]);
        store.replace_files(work.id, &read::<Vec<FileNode>>(files)).unwrap();
        let kastell = Kastell::new(reqwest::Client::new(), store, Arc::new(MemoryStore::default()));

        let found = search(&kastell, &[work.id], "müller");
        assert_eq!(found.mails.len(), 1);
        assert_eq!(found.mails[0].account, work.id);
        let contacts: Vec<&str> = found.contacts.iter().map(|c| c.contact.id.as_str()).collect();
        assert_eq!(contacts, ["c1", "c2"], "a name that starts with it comes first");
        assert_eq!(event_ids(&found), ["e"], "by an invited person");
        assert_eq!(found.files.len(), 1);
        assert_eq!(found.files[0].folders, ["Kunden"]);

        let found = search(&kastell, &[work.id, home.id], "müller");
        let mails: Vec<AccountId> = found.mails.iter().map(|m| m.account).collect();
        assert_eq!(mails, [home.id, work.id], "the newest first, over all accounts");
        assert_eq!((found.contacts.len(), found.events.len(), found.files.len()), (4, 2, 1));

        assert_eq!(search(&kastell, &[work.id], "017012345").contacts.len(), 0);
        assert_eq!(search(&kastell, &[work.id], "17012345").contacts.len(), 1, "a number without its signs");
        assert!(search(&kastell, &[work.id], "nirgends").is_empty());
        assert!(search(&kastell, &[work.id], " ").is_empty());
        let few = kastell.search_everything(&[work.id, home.id], "müller", now(), &TimeZone::UTC, 1).unwrap();
        assert_eq!((few.mails.len(), few.contacts.len(), few.events.len(), few.files.len()), (1, 1, 1, 1));
    }

    #[test]
    fn finds_events_by_what_is_next() {
        let store = Store::open_in_memory().unwrap();
        let account = account("a@example.org");
        store.save_account(&account).unwrap();
        let calendars = json!([
            {"id": "on", "name": "Privat"}, {"id": "hidden", "name": "Team", "isVisible": false},
            {"id": "off", "name": "Alt", "isSubscribed": false},
        ]);
        store.replace_calendars(account.id, "", &read::<Vec<Calendar>>(calendars)).unwrap();
        let event = |id: &str, calendar: &str, start: &str, more: Value| -> Event {
            let mut event = json!({"id": id, "title": "Chor", "calendarIds": {calendar: true},
                "start": start, "duration": "PT1H"});
            event.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            read(event)
        };
        let series = |id: &str| json!({SERIES_ID: id});
        let weekly = json!({"recurrenceRules": [{"@type": "RecurrenceRule", "frequency": "weekly"}]});
        let ended = json!({"recurrenceRules": [{"@type": "RecurrenceRule", "frequency": "weekly", "count": 2}]});
        store
            .save_events(
                account.id,
                &[
                    event("old", "on", "2026-01-01T10:00:00", json!({})),
                    event("late", "on", "2027-03-01T10:00:00", json!({})),
                    event("running", "hidden", "2026-12-25T09:30:00", json!({})),
                    event("weekly", "on", "2020-01-01T10:00:00", weekly),
                    event("ended", "on", "2026-02-01T10:00:00", ended),
                    event("off", "off", "2026-12-26T10:00:00", json!({})),
                    event("s1", "on", "2026-12-20T10:00:00", series("s")),
                    event("s2", "on", "2026-12-27T10:00:00", series("s")),
                    event("s3", "on", "2027-01-03T10:00:00", series("s")),
                ],
            )
            .unwrap();
        let kastell = Kastell::new(reqwest::Client::new(), store, Arc::new(MemoryStore::default()));
        let found = search(&kastell, &[account.id], "chor");
        assert_eq!(event_ids(&found), ["running", "s2", "weekly", "late", "ended", "old"]);
        let starts = |id: &str| found.events.iter().find(|e| e.event.id == id).unwrap().occurrence.start.to_string();
        assert_eq!(starts("weekly"), "2026-12-30T10:00:00Z", "the next Wednesday");
        assert_eq!(starts("ended"), "2026-02-08T10:00:00Z", "the last one");
        assert_eq!(found.events[0].calendar.as_ref().unwrap().name, "Team");
    }

    #[test]
    fn takes_in_what_the_server_adds() {
        let (work, home) = (account("a@example.org").id, account("b@example.org").id);
        let entry = |id: &str, day: u8| ListingEntry {
            email: read(json!({"id": id, "threadId": id, "receivedAt": format!("2026-12-{day:02}T00:00:00Z")})),
            thread_size: 1,
        };
        let mut found = Found::default();
        found.set_mails(work, vec![entry("1", 1)], 3);
        found.set_mails(home, vec![entry("2", 2)], 3);
        found.set_mails(work, vec![entry("3", 3), entry("1", 1), entry("0", 1)], 3);
        let ids: Vec<&str> = found.mails.iter().map(|m| m.entry.email.id.as_str()).collect();
        assert_eq!(ids, ["3", "2", "1"]);

        let file = |id: &str, name: &str| -> FileNode { read(json!({"id": id, "name": name})) };
        found.add_files(work, vec![file("b", "b.txt")], &[], 3);
        found.add_files(work, vec![file("a", "A.txt"), file("b", "b.txt")], &[], 3);
        let names: Vec<&str> = found.files.iter().map(|f| f.file.name.as_str()).collect();
        assert_eq!(names, ["A.txt", "b.txt"], "each file once");
    }

    /// Without the server the results of this device stay, and the reason
    /// is passed on, also when there are none.
    #[tokio::test]
    async fn says_when_the_server_could_not_help() {
        let store = Store::open_in_memory().unwrap();
        let account = account("a@example.org");
        store.save_account(&account).unwrap();
        let email = json!({"id": "m", "threadId": "t", "subject": "Hallo", "receivedAt": "2026-12-01T00:00:00Z"});
        store.save_emails(account.id, &[read::<Email>(email)], false).unwrap();
        let kastell = Kastell::new(reqwest::Client::new(), store, Arc::new(MemoryStore::default()));
        let found = kastell.search_completely(&account, "hallo", 10).await.unwrap();
        assert_eq!(found.entries.len(), 1);
        assert!(found.incomplete.is_some());
        let found = kastell.search_completely(&account, "nirgends", 10).await.unwrap();
        assert!(found.entries.is_empty() && found.incomplete.is_some());
    }

    /// What the server found is shown even if it then stops answering, when
    /// it is asked about messages that only this device found.
    #[tokio::test]
    async fn results_of_the_server_survive_a_failed_check() {
        use wiremock::matchers::{body_string_contains, method};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let respond = |body: Value| ResponseTemplate::new(200).set_body_json(body);
        let session = json!({
            "capabilities": {"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {}},
            "accounts": {"b": {"name": "a@example.org", "isPersonal": true}},
            "primaryAccounts": {"urn:ietf:params:jmap:mail": "b"},
            "username": "a", "apiUrl": "/jmap/", "state": "1"
        });
        Mock::given(method("GET")).respond_with(respond(session)).mount(&server).await;
        let message = |id: &str, day: u8| json!({"id": id, "threadId": id, "subject": "Hallo", "receivedAt": format!("2026-12-0{day}T00:00:00Z")});
        let found = json!({"methodResponses": [
            ["Email/query", {"accountId": "b", "queryState": "q", "position": 0, "total": 1, "ids": ["new"]}, "q"],
            ["Email/get", {"accountId": "b", "state": "s", "notFound": [], "list": [message("new", 2)]}, "g"],
            ["Thread/get", {"accountId": "b", "state": "s", "notFound": [], "list": []}, "t"]
        ], "sessionState": "1"});
        let query = Mock::given(method("POST")).and(body_string_contains("Email/query"));
        query.respond_with(respond(found)).mount(&server).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(400)).with_priority(9).mount(&server).await;

        let secrets = Arc::new(MemoryStore::default());
        let store = Store::open_in_memory().unwrap();
        let mut account = account("a@example.org");
        let Server::Jmap { session_url, .. } = &mut account.server else { unreachable!() };
        *session_url = Url::parse(&format!("{}/jmap/session", server.uri())).unwrap();
        store.save_account(&account).unwrap();
        store.save_emails(account.id, &[read::<Email>(message("cached", 1))], false).unwrap();
        secrets.set(account.id, SecretKind::Password, &uuid::Uuid::new_v4().to_string()).unwrap();
        let kastell = Kastell::new(reqwest::Client::new(), store, secrets);
        let found = kastell.search_completely(&account, "hallo", 10).await.unwrap();
        let ids: Vec<&str> = found.entries.iter().map(|e| e.email.id.as_str()).collect();
        assert_eq!(ids, ["new", "cached"]);
        assert!(found.incomplete.is_some());
    }
}
