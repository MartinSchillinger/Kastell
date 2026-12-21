use super::*;
use jiff::tz::TimeZone;
use kastell_core::model::{Event, EventDraft, Repeat};

async fn signed_in(server: &Server) -> (Kastell, kastell_core::account::Account) {
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let email = EmailAddress::parse(&server.email).unwrap();
    let account = kastell
        .add_password_account(email, server.session_url.clone(), server.email.clone(), server.password.clone())
        .await
        .unwrap();
    (kastell, account)
}

fn find<'a>(list: &'a [Event], id: &str) -> Option<&'a Event> {
    list.iter().find(|e| e.id == id)
}

#[tokio::test]
async fn creates_repeats_moves_and_deletes_events() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    let (other, other_account) = signed_in(&server).await;
    assert!(kastell.sync_calendars(&account).await.unwrap(), "the first sync loads everything");
    other.sync_calendars(&other_account).await.unwrap();
    let calendars = kastell.cached_calendars(account.id).unwrap();
    assert!(!calendars.is_empty());

    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let draft = EventDraft {
        title: format!("Teamrunde {tag}"),
        calendar_id: String::new(),
        all_day: false,
        start: "2026-12-14T10:00:00".parse().unwrap(),
        end: "2026-12-14T11:30:00".parse().unwrap(),
        time_zone: Some("Europe/Berlin".into()),
        location: "Raum 3".into(),
        description: "Wochenplanung".into(),
        description_html: None,
        repeat: Repeat::Weekly,
    };
    let created = kastell.save_event(&account, None, &draft).await.unwrap();
    let berlin = TimeZone::get("Europe/Berlin").unwrap();
    let saved = EventDraft::from_event(&created, &berlin);
    assert_eq!(saved.calendar_id, calendars[0].id, "new events go to the default calendar");
    assert_eq!(EventDraft { calendar_id: String::new(), ..saved }, draft);

    // Kastell expands the weekly rule itself.
    let from = "2026-12-01T00:00:00Z".parse().unwrap();
    let to = "2027-01-01T00:00:00Z".parse().unwrap();
    assert_eq!(created.occurrences(from, to, &berlin).len(), 3);

    // Another copy of Kastell sees the event after a sync.
    assert!(other.sync_calendars(&other_account).await.unwrap());
    assert!(find(&other.cached_events(other_account.id).unwrap(), &created.id).is_some());

    let moved = EventDraft { repeat: Repeat::Never, all_day: true, ..draft.clone() };
    let updated = kastell.save_event(&account, Some(&created), &moved).await.unwrap();
    assert!(updated.is_all_day());
    assert_eq!(updated.repeat(), Repeat::Never);
    assert_eq!(updated.description(), "Wochenplanung");

    kastell.delete_event(&account, &created.id).await.unwrap();
    assert!(find(&kastell.cached_events(account.id).unwrap(), &created.id).is_none());
    assert!(other.sync_calendars(&other_account).await.unwrap());
    assert!(find(&other.cached_events(other_account.id).unwrap(), &created.id).is_none());
}

/// An event moves to a calendar of another account: from one user's JMAP
/// account to another user's, and on to a CalDAV account. It keeps the rule
/// and the alert the form doesn't show and is gone where it was.
#[tokio::test]
async fn moves_events_to_other_accounts() {
    use kastell_core::model::default_calendar;
    use serde_json::json;
    let Some(server) = server() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()))
        .accepting_invalid_certs(true);
    let add = |email: &str| {
        let address = EmailAddress::parse(email).unwrap();
        kastell.add_password_account(address, server.session_url.clone(), email.to_owned(), server.password.clone())
    };
    let account = add(&server.email).await.unwrap();
    let peer = add(&peer_email).await.unwrap();
    kastell.sync_calendars(&account).await.unwrap();
    kastell.sync_calendars(&peer).await.unwrap();
    let default_of = |id| {
        let own: Vec<_> = kastell.cached_calendars(id).unwrap().into_iter().filter(|c| c.owner.is_empty()).collect();
        default_calendar(&own).unwrap().id.clone()
    };

    // Twice a week, six times, with a reminder: more than the form shows.
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let rules = json!([{
        "@type": "RecurrenceRule", "frequency": "weekly", "count": 6,
        "byDay": [{"@type": "NDay", "day": "mo"}, {"@type": "NDay", "day": "th"}],
    }]);
    let alerts = json!({"a1": {"@type": "Alert", "trigger": {"@type": "OffsetTrigger", "offset": "-PT15M"}}});
    let client = kastell.connect(&account).await.unwrap();
    let id = client
        .create_event_from(json!({
            "@type": "Event",
            "calendarIds": {default_of(account.id): true},
            "title": format!("Chorprobe {tag}"),
            "start": "2027-03-01T18:00:00",
            "timeZone": "Europe/Berlin",
            "duration": "PT1H30M",
            "recurrenceRules": rules,
            "alerts": alerts,
        }))
        .await
        .unwrap();
    kastell.sync_calendars(&account).await.unwrap();
    let event = find(&kastell.cached_events(account.id).unwrap(), &id).cloned().expect("the new event");
    let berlin = TimeZone::get("Europe/Berlin").unwrap();
    assert_eq!(event.repeat(), Repeat::Custom);

    let draft = EventDraft {
        title: format!("Chorprobe (Bea) {tag}"),
        calendar_id: default_of(peer.id),
        ..EventDraft::from_event(&event, &berlin)
    };
    let moved = kastell.move_event(&account, &event, &peer, "", &draft).await.unwrap();
    assert_eq!(moved.title(), draft.title);
    assert_eq!(moved.calendar_id(), draft.calendar_id);
    let days = |e: &Event| e.data["recurrenceRules"][0]["byDay"].as_array().map(|d| d.len());
    assert_eq!(days(&moved), Some(2), "the rule came along: {:?}", moved.data.get("recurrenceRules"));
    assert_eq!(moved.data["recurrenceRules"][0]["count"], 6);
    assert!(moved.data.get("alerts").and_then(|a| a.as_object()).is_some_and(|a| a.len() == 1), "and the alert");
    assert!(find(&kastell.cached_events(account.id).unwrap(), &id).is_none(), "gone from the cache");
    kastell.sync_calendars(&account).await.unwrap();
    assert!(find(&kastell.cached_events(account.id).unwrap(), &id).is_none(), "and from the server");
    kastell.sync_calendars(&peer).await.unwrap();
    assert!(find(&kastell.cached_events(peer.id).unwrap(), &moved.id).is_some());

    // On to the first user's calendars over CalDAV.
    let origin = url::Url::parse(&server.session_url.origin().ascii_serialization()).unwrap();
    let servers = kastell_core::account::DavServers { calendars: Some(origin), contacts: None };
    let address = EmailAddress::parse(&server.email).unwrap();
    let dav = kastell.add_dav_account(address, servers, server.email.clone(), server.password.clone()).await.unwrap();
    kastell.sync_calendars(&dav).await.unwrap();
    // The JMAP default calendar, as CalDAV sees it: others come and go
    // while the other tests run.
    let default_name = kastell
        .cached_calendars(account.id)
        .unwrap()
        .into_iter()
        .find(|c| c.id == default_of(account.id))
        .unwrap()
        .name;
    let home = kastell.cached_calendars(dav.id).unwrap().into_iter().find(|c| c.name == default_name).unwrap();
    let back = EventDraft { calendar_id: home.id, ..EventDraft::from_event(&moved, &berlin) };
    let over_dav = kastell.move_event(&peer, &moved, &dav, "", &back).await.unwrap();
    assert!(find(&kastell.cached_events(peer.id).unwrap(), &moved.id).is_none());
    kastell.sync_calendars(&dav).await.unwrap();
    let again = kastell
        .cached_events(dav.id)
        .unwrap()
        .into_iter()
        .find(|e| e.title() == draft.title)
        .expect("the CalDAV server has it");
    assert_eq!(days(&again), Some(2));
    assert_eq!(EventDraft::from_event(&again, &berlin).start, draft.start);
    kastell.delete_event(&dav, &over_dav.id).await.unwrap();
}

/// Calendars can be added, renamed, coloured, hidden, switched off and
/// deleted with their events. (Changing the default calendar is left
/// out: other tests rely on it while they run.)
#[tokio::test]
async fn manages_calendars() {
    use kastell_core::model::CalendarChange;
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    kastell.sync_calendars(&account).await.unwrap();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let name = format!("Verein {tag}");
    let id = kastell.create_calendar(&account, &name, Some("#3366cc"), false).await.unwrap();
    let cached = |kastell: &Kastell| kastell.cached_calendars(account.id).unwrap().into_iter().find(|c| c.id == id);
    let calendar = cached(&kastell).expect("the new calendar is cached");
    assert_eq!((calendar.name.as_str(), calendar.color.as_deref()), (name.as_str(), Some("#3366cc")));
    assert!(!calendar.is_default);
    assert!(calendar.shows_events() && calendar.may_delete());

    let change = CalendarChange {
        name: Some(format!("Sportverein {tag}")),
        color: Some("#aa3300".into()),
        is_visible: Some(false),
        is_subscribed: Some(false),
        sort_order: Some(7),
    };
    kastell.update_calendar(&account, "", &id, &change).await.unwrap();
    let calendar = cached(&kastell).unwrap();
    assert_eq!(calendar.name, format!("Sportverein {tag}"));
    assert_eq!(calendar.color.as_deref(), Some("#aa3300"));
    assert!(!calendar.is_visible && !calendar.is_subscribed && !calendar.shows_events());
    assert_eq!(calendar.sort_order, 7);

    let draft = EventDraft {
        title: format!("Training {tag}"),
        calendar_id: id.clone(),
        all_day: false,
        start: "2027-01-12T18:00:00".parse().unwrap(),
        end: "2027-01-12T19:30:00".parse().unwrap(),
        time_zone: Some("Europe/Berlin".into()),
        location: String::new(),
        description: String::new(),
        description_html: None,
        repeat: Repeat::Never,
    };
    let event = kastell.save_event(&account, None, &draft).await.unwrap();
    kastell.delete_calendar(&account, &id).await.unwrap();
    assert!(cached(&kastell).is_none());
    assert!(find(&kastell.cached_events(account.id).unwrap(), &event.id).is_none(), "its events are gone too");
}

/// A calendar shared with another user shows up in their Kastell, they
/// can add events to it, and it goes again when sharing ends.
#[tokio::test]
async fn shares_calendars_with_another_user() {
    let _sharing = SHARING.lock().await;
    use kastell_core::model::ShareRights;
    let Some(server) = server() else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let peer_server = Server { email: peer_email.clone(), ..server.clone() };
    let (kastell, account) = signed_in(&server).await;
    kastell.sync_calendars(&account).await.unwrap();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let name = format!("Familie {tag}");
    let id = kastell.create_calendar(&account, &name, None, false).await.unwrap();
    kastell.share_calendar(&account, &id, &peer_email, Some(ShareRights::Write)).await.unwrap();
    let mine = kastell.cached_calendars(account.id).unwrap().into_iter().find(|c| c.id == id).unwrap();
    let shares = mine.share_with.clone().unwrap_or_default();
    assert_eq!(shares.len(), 1, "shared with one user");
    let names = kastell.principal_names(&account, &shares.keys().cloned().collect::<Vec<_>>()).await.unwrap();
    assert_eq!(names.values().next().map(String::as_str), Some(peer_email.as_str()));
    assert_eq!(ShareRights::from_json(shares.values().next().unwrap()), ShareRights::Write);

    // The other user sees it, owned by the first, and adds an event.
    let (peer, peer_account) = signed_in(&peer_server).await;
    peer.sync_calendars(&peer_account).await.unwrap();
    let shared = peer
        .cached_calendars(peer_account.id)
        .unwrap()
        .into_iter()
        .find(|c| c.name == name)
        .expect("the shared calendar shows up");
    assert!(!shared.owner.is_empty());
    assert_eq!(shared.owner_name, server.email);
    assert!(shared.may_write());
    let draft = EventDraft {
        title: format!("Elternabend {tag}"),
        calendar_id: shared.id.clone(),
        all_day: false,
        start: "2027-02-03T19:00:00".parse().unwrap(),
        end: "2027-02-03T20:00:00".parse().unwrap(),
        time_zone: Some("Europe/Berlin".into()),
        location: String::new(),
        description: String::new(),
        description_html: None,
        repeat: Repeat::Never,
    };
    let event = peer.save_event_in(&peer_account, &shared.owner, None, &draft).await.unwrap();
    assert_eq!(event.owner, shared.owner);
    kastell.sync_calendars(&account).await.unwrap();
    let seen = kastell.cached_events(account.id).unwrap().into_iter().find(|e| e.title() == draft.title);
    assert!(seen.is_some_and(|e| e.owner.is_empty() && e.calendar_id() == id), "the owner sees it");

    // Sharing ends: a fresh session of the other user no longer has it.
    kastell.share_calendar(&account, &id, &peer_email, None).await.unwrap();
    let (peer, peer_account) = signed_in(&peer_server).await;
    peer.sync_calendars(&peer_account).await.unwrap();
    assert!(peer.cached_calendars(peer_account.id).unwrap().iter().all(|c| c.name != name));
    kastell.delete_calendar(&account, &id).await.unwrap();
}

/// Looking up an unknown user fails clearly.
#[tokio::test]
async fn sharing_with_an_unknown_user_fails() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    kastell.sync_calendars(&account).await.unwrap();
    let calendar = kastell.cached_calendars(account.id).unwrap()[0].id.clone();
    let error = kastell
        .share_calendar(&account, &calendar, "nobody@kastell.test", Some(kastell_core::model::ShareRights::Read))
        .await
        .unwrap_err();
    assert!(matches!(error, kastell_core::Error::Jmap { ref kind, .. } if kind == "notFound"), "{error}");
}

/// Stalwart keeps HTML descriptions over JMAP, so the editor may format them.
#[tokio::test]
async fn keeps_html_descriptions() {
    let Some(server) = server() else { return };
    let (kastell, account) = signed_in(&server).await;
    let (other, other_account) = signed_in(&server).await;
    kastell.sync_calendars(&account).await.unwrap();
    other.sync_calendars(&other_account).await.unwrap();
    let draft = EventDraft {
        title: "Formatiert".into(),
        calendar_id: String::new(),
        all_day: false,
        start: "2026-12-15T10:00:00".parse().unwrap(),
        end: "2026-12-15T11:00:00".parse().unwrap(),
        time_zone: Some("Europe/Berlin".into()),
        location: String::new(),
        description: "Bitte pünktlich".into(),
        description_html: Some("<div>Bitte <b>pünktlich</b></div>".into()),
        repeat: Repeat::Never,
    };
    let created = kastell.save_event(&account, None, &draft).await.unwrap();
    other.sync_calendars(&other_account).await.unwrap();
    let synced = find(&other.cached_events(other_account.id).unwrap(), &created.id).cloned().expect("synced");
    assert_eq!(synced.description_html().as_deref(), Some("<div>Bitte <b>pünktlich</b></div>"));
    kastell.delete_event(&account, &created.id).await.unwrap();
}
