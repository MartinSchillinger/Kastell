use super::*;
use kastell_core::account::Account;
use kastell_core::jmap::{JmapClient, MethodCall};
use kastell_core::model::{Email, Invitation, MailboxRole, Method, Reply};
use serde_json::{Value, json};

const USING: &[&str] = &["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:calendars"];

async fn signed_in(email: &str, password: &str, url: &Url) -> (Kastell, Account) {
    let kastell = Kastell::new(http_client(), Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let address = EmailAddress::parse(email).unwrap();
    let account =
        kastell.add_password_account(address, url.clone(), email.to_owned(), password.to_owned()).await.unwrap();
    (kastell, account)
}

async fn calendar_set(client: &JmapClient, args: Value) -> Value {
    let mut args = args;
    args["accountId"] = json!(client.calendars_account_id().unwrap());
    args["sendSchedulingMessages"] = json!(true);
    let responses = client.call(USING, &[MethodCall("CalendarEvent/set".into(), args, "s".into())]).await.unwrap();
    serde_json::to_value(&responses[0].1).unwrap()
}

/// Waits for the newest message whose subject contains `text`.
async fn wait_for_mail(kastell: &Kastell, account: &Account, text: &str, skip: &[String]) -> Email {
    let inbox = kastell.mailbox_with_role(account, MailboxRole::Inbox).await.unwrap();
    for _ in 0..60 {
        let listing = kastell.sync_listing(account, &inbox, 100).await.unwrap();
        let found = listing
            .into_iter()
            .find(|e| e.email.subject.as_deref().is_some_and(|s| s.contains(text)) && !skip.contains(&e.email.id));
        if let Some(entry) = found {
            return kastell.email(account, &entry.email.id).await.unwrap().unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    panic!("no message about {text:?} arrived");
}

/// Waits until the organizer's copy shows the attendee's answer.
async fn wait_for_status(organizer: &JmapClient, uid: &str, attendee: &str, status: &str) {
    for _ in 0..60 {
        let event = organizer.event_by_uid(uid).await.unwrap().expect("the organizer has the event");
        let participants = event.data["participants"].as_object().unwrap();
        let found = participants.values().find(|p| p["calendarAddress"] == format!("mailto:{attendee}"));
        if found.and_then(|p| p["participationStatus"].as_str()) == Some(status) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    panic!("the organizer never saw {status:?}");
}

#[tokio::test]
async fn answers_and_cancels_invitations() {
    let Some(server) = server() else { return };
    let Ok(peer) = std::env::var("KASTELL_TEST_PEER_EMAIL") else {
        eprintln!("KASTELL_TEST_PEER_EMAIL not set, skipping");
        return;
    };
    let (kastell, account) = signed_in(&server.email, &server.password, &server.session_url).await;
    let (bea, bea_account) = signed_in(&peer, &server.password, &server.session_url).await;
    let organizer = bea.connect(&bea_account).await.unwrap();
    let calendar = organizer.calendars().await.unwrap()[0].id.clone();
    let tag = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let (title, uid) = (format!("Planung {tag}"), format!("{tag}@kastell.test"));
    // Stalwart sends no invitations for meetings that are already over, so
    // a fixed date would break the test once it has passed.
    let start = (jiff::ZonedDateTime::now().date() + jiff::ToSpan::days(30)).at(10, 0, 0, 0);
    let created = calendar_set(
        &organizer,
        json!({"create": {"n": {
            "@type": "Event", "uid": uid, "calendarIds": {calendar: true}, "title": title,
            "start": start.to_string(), "timeZone": "Europe/Berlin", "duration": "PT1H",
            "organizerCalendarAddress": format!("mailto:{peer}"),
            "participants": {
                "o": {"@type": "Participant", "name": "Bea", "calendarAddress": format!("mailto:{peer}"),
                      "roles": {"owner": true, "attendee": true}, "participationStatus": "accepted"},
                "m": {"@type": "Participant", "calendarAddress": format!("mailto:{}", server.email),
                      "roles": {"attendee": true}, "participationStatus": "needs-action", "expectReply": true}
            }
        }}}),
    )
    .await;
    let event_id = created["created"]["n"]["id"].as_str().expect("the organizer created the event").to_owned();

    // The invitation arrives and is not answered yet.
    let email = wait_for_mail(&kastell, &account, &title, &[]).await;
    let invitation: Invitation = kastell.invitation(&account, &email).await.unwrap().expect("an invitation");
    assert_eq!(invitation.method, Method::Request);
    assert_eq!(invitation.uid(), uid);
    assert_eq!(invitation.event.title(), title);
    assert_eq!(invitation.organizer(), Some(("Bea".into(), peer.clone())));
    assert!(invitation.is_open());
    assert_eq!(invitation.reply(), None);

    // Answering updates the calendar and tells the organizer.
    let answered = kastell.answer_invitation(&account, &invitation, Reply::Tentative).await.unwrap();
    assert_eq!(answered.reply(), Some(Reply::Tentative));
    wait_for_status(&organizer, &uid, &server.email, "tentative").await;

    // An invitation that is not in the calendar yet (from another server,
    // say) is added with the answer.
    kastell.delete_event(&account, &answered.existing.unwrap().id).await.unwrap();
    let invitation = kastell.invitation(&account, &email).await.unwrap().unwrap();
    assert!(invitation.existing.is_none());
    let answered = kastell.answer_invitation(&account, &invitation, Reply::Accepted).await.unwrap();
    assert_eq!(answered.reply(), Some(Reply::Accepted));
    let stored = kastell.cached_events(account.id).unwrap();
    assert!(stored.iter().any(|e| e.title() == title), "the event is in the calendar cache");
    wait_for_status(&organizer, &uid, &server.email, "accepted").await;

    // The organizer cancels; the meeting can be removed.
    calendar_set(&organizer, json!({"destroy": [event_id]})).await;
    let cancel = wait_for_mail(&kastell, &account, &title, std::slice::from_ref(&email.id)).await;
    let cancelled = kastell.invitation(&account, &cancel).await.unwrap().expect("a cancellation");
    assert_eq!(cancelled.method, Method::Cancel);
    assert!(!cancelled.is_open());
    let removed = kastell.remove_cancelled_meeting(&account, &cancelled).await.unwrap();
    assert!(removed.existing.is_none());
    assert!(kastell.connect(&account).await.unwrap().event_by_uid(&uid).await.unwrap().is_none());
}
