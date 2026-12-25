//! The MCP tools that change things (0.8.1), against a real Stalwart
//! server. Start it with `scripts/stalwart-test-server.sh` and export the
//! variables it prints; without them the tests are skipped.

mod common;

use std::time::Duration;

use common::{Session, answer_next, find, signed_in, subjects, tag};
use kastell_core::mcp::{Access, Action};
use serde_json::{Value, json};

/// Sends a message to the account itself and waits until it arrives.
async fn deliver(
    session: &Session,
    core: &std::sync::Arc<kastell_core::service::Kastell>,
    email: &str,
    subject: &str,
) -> Value {
    let created = session
        .call("create_draft", json!({ "account": email, "to": email, "subject": subject, "body": "Hallo" }))
        .await
        .unwrap();
    let user = answer_next(core, true);
    session.call("send_draft", json!({ "account": email, "draft_id": created["draft_id"] })).await.unwrap();
    user.await.unwrap();
    find(session, email, subject).await
}

fn message<'a>(listing: &'a Value, subject: &str) -> Option<&'a Value> {
    listing["messages"].as_array().unwrap().iter().find(|m| m["subject"] == subject)
}

#[tokio::test]
async fn marks_moves_and_sorts_conversations_and_folders() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let tag = tag();
    let subject = format!("MCP sortieren {tag}");
    let received = deliver(&session, &core, &email, &subject).await;
    let thread = received["thread_id"].clone();

    // Unread and flagged.
    session.call("mark_threads", json!({ "account": email, "thread_ids": [thread], "read": true })).await.unwrap();
    session
        .call("mark_threads", json!({ "account": email, "thread_ids": [thread], "read": false, "flagged": true }))
        .await
        .unwrap();
    let inbox = session.call("list_messages", json!({ "account": email, "limit": 100 })).await.unwrap();
    let listed = message(&inbox, &subject).expect("in the inbox");
    assert_eq!((listed["unread"].clone(), listed["flagged"].clone()), (json!(true), json!(true)), "{listed}");

    // A folder of its own, renamed.
    let name = format!("MCP Ordner {tag}");
    let created = session.call("create_mailbox", json!({ "account": email, "name": name })).await.unwrap();
    let folder = created["mailbox"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["mailbox"]["name"], name.as_str());
    let renamed = format!("{name} neu");
    let changed =
        session.call("rename_mailbox", json!({ "account": email, "mailbox": folder, "name": renamed })).await.unwrap();
    assert_eq!(changed["mailbox"]["name"], renamed.as_str());

    // Into the folder, to junk and back to the inbox.
    let error = session.call("move_threads", json!({ "account": email, "thread_ids": [thread], "to": "trash" })).await;
    assert!(error.unwrap_err().contains("delete_thread"));
    session.call("move_threads", json!({ "account": email, "thread_ids": [thread], "to": folder })).await.unwrap();
    let inside = session.call("list_messages", json!({ "account": email, "mailbox": folder })).await.unwrap();
    assert_eq!(subjects(&inside), std::slice::from_ref(&subject));
    session.call("mark_junk", json!({ "account": email, "thread_ids": [thread], "mailbox": folder })).await.unwrap();
    let junk = session.call("list_messages", json!({ "account": email, "mailbox": "junk", "limit": 100 })).await;
    assert!(subjects(&junk.unwrap()).contains(&subject));
    session.call("mark_junk", json!({ "account": email, "thread_ids": [thread], "junk": false })).await.unwrap();
    let inbox = session.call("list_messages", json!({ "account": email, "limit": 100 })).await.unwrap();
    assert!(subjects(&inbox).contains(&subject));

    // The empty folder goes only with a yes.
    let user = answer_next(&core, false);
    let error = session.call("delete_mailbox", json!({ "account": email, "mailbox": folder })).await.unwrap_err();
    assert!(error.contains("declined"), "{error}");
    let Action::DeleteMailbox { name: asked, .. } = user.await.unwrap() else { panic!("a folder request") };
    assert_eq!(asked, renamed);
    let user = answer_next(&core, true);
    session.call("delete_mailbox", json!({ "account": email, "mailbox": folder })).await.unwrap();
    user.await.unwrap();
    let mailboxes = session.call("list_mailboxes", json!({ "account": email })).await.unwrap();
    assert!(mailboxes["mailboxes"].as_array().unwrap().iter().all(|m| m["id"] != folder.as_str()));
    let error = session.call("delete_mailbox", json!({ "account": email, "mailbox": "inbox" })).await.unwrap_err();
    assert!(error.contains("special folder"), "{error}");
}

#[tokio::test]
async fn forwards_discards_and_cancels_a_delayed_send() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let subject = format!("MCP weiter {}", tag());
    let received = deliver(&session, &core, &email, &subject).await;

    let forwarded = session
        .call(
            "forward_message",
            json!({ "account": email, "message_id": received["id"], "to": "ada@example.org", "body": "Zur Info" }),
        )
        .await
        .unwrap();
    assert_eq!(forwarded["subject"], format!("Fwd: {subject}"));
    let draft = core.email(&account, forwarded["draft_id"].as_str().unwrap()).await.unwrap().unwrap();
    let text = draft.text().unwrap_or_default();
    assert!(text.starts_with("Zur Info") && text.contains("Forwarded message"), "{text}");

    // Discarding asks first.
    let user = answer_next(&core, true);
    session.call("discard_draft", json!({ "account": email, "draft_id": forwarded["draft_id"] })).await.unwrap();
    let Action::DiscardDraft { subject: asked, .. } = user.await.unwrap() else { panic!("a discard request") };
    assert_eq!(asked, format!("Fwd: {subject}"));
    assert!(core.email(&account, forwarded["draft_id"].as_str().unwrap()).await.unwrap().is_none());

    // A delayed message can still be stopped; it goes back to drafts.
    let later = format!("MCP später {}", tag());
    let created = session
        .call("create_draft", json!({ "account": email, "to": email, "subject": later, "body": "Später" }))
        .await
        .unwrap();
    let user = answer_next(&core, true);
    let sent = session
        .call("send_draft", json!({ "account": email, "draft_id": created["draft_id"], "delay_minutes": 30 }))
        .await
        .unwrap();
    user.await.unwrap();
    assert!(sent["result"].as_str().unwrap().contains("goes to"), "{sent}");
    session
        .call(
            "cancel_send",
            json!({ "account": email, "email_id": sent["email_id"], "submission_id": sent["submission_id"] }),
        )
        .await
        .unwrap();
    let drafts = session.call("list_messages", json!({ "account": email, "mailbox": "drafts", "limit": 100 })).await;
    let drafts = drafts.unwrap();
    let back = message(&drafts, &later).expect("back in drafts");
    core.discard_draft(&account, back["id"].as_str().unwrap()).await.unwrap();
}

#[tokio::test]
async fn reads_and_saves_attachments() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let tag = tag();
    let on_exists = kastell_core::model::OnExists::Fail;
    let folder = core.create_file_folder(&account, None, &format!("MCP Anhang {tag}")).await.unwrap();
    let text = format!("Protokoll {tag}");
    core.upload_file(&account, Some(&folder.id), "protokoll.txt", text.clone().into_bytes(), on_exists).await.unwrap();
    let path = format!("MCP Anhang {tag}/protokoll.txt");

    let subject = format!("MCP Anhang {tag}");
    let created = session
        .call("create_draft", json!({ "account": email, "to": email, "subject": subject, "body": "Anbei" }))
        .await
        .unwrap();
    let attached = session
        .call("attach_file", json!({ "account": email, "draft_id": created["draft_id"], "file": path }))
        .await
        .unwrap();
    let user = answer_next(&core, true);
    session.call("send_draft", json!({ "account": email, "draft_id": attached["draft_id"] })).await.unwrap();
    user.await.unwrap();
    let received = find(&session, &email, &subject).await;

    let thread = session.call("read_thread", json!({ "account": email, "thread_id": received["thread_id"] })).await;
    let thread = thread.unwrap();
    let attachments = &thread["messages"][0]["attachments"];
    assert_eq!(attachments[0]["name"], "protokoll.txt", "{thread}");
    assert_eq!(attachments[0]["index"], 0);
    assert_eq!(thread["messages"][0]["encrypted"], false);

    let read = session
        .call(
            "read_attachment",
            json!({ "account": email, "message_id": received["id"], "attachment": "protokoll.txt" }),
        )
        .await
        .unwrap();
    assert_eq!(read["text"], text.as_str());
    let error = session
        .call("read_attachment", json!({ "account": email, "message_id": received["id"], "attachment": "7" }))
        .await
        .unwrap_err();
    assert!(error.contains("no attachment"), "{error}");

    let saved = session
        .call(
            "save_attachment",
            json!({ "account": email, "message_id": received["id"], "attachment": "0", "folder": folder.id }),
        )
        .await
        .unwrap();
    // The folder already has the name, so the copy gets a free one.
    assert_ne!(saved["file"]["name"], "protokoll.txt", "{saved}");
    let copy = session.call("read_file", json!({ "account": email, "file": saved["file"]["id"] })).await.unwrap();
    assert_eq!(copy["text"], text.as_str());
    core.delete_files(&account, std::slice::from_ref(&folder.id)).await.unwrap();
}

#[tokio::test]
async fn changes_events_and_answers_invitations() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let title = format!("MCP ändern {}", tag());

    let user = answer_next(&core, true);
    let created = session
        .call(
            "create_event",
            json!({ "account": email, "title": title, "start": "2027-09-01T10:00", "end": "2027-09-01T11:30",
                "time_zone": "Europe/Berlin" }),
        )
        .await
        .unwrap();
    user.await.unwrap();
    let event_id = created["event_id"].as_str().unwrap().to_owned();

    // A new title and start; the event keeps its 90 minutes.
    let renamed = format!("{title} (verschoben)");
    let user = answer_next(&core, true);
    let changed = session
        .call(
            "update_event",
            json!({ "account": email, "event_id": event_id, "title": renamed, "start": "2027-09-02T14:00",
                "location": "Raum 3" }),
        )
        .await
        .unwrap();
    let Action::UpdateEvent { title: asked, when, .. } = user.await.unwrap() else { panic!("an update request") };
    assert_eq!((asked.as_str(), when.as_str()), (renamed.as_str(), "2027-09-02 14:00"));
    assert_eq!(changed["title"], renamed.as_str());
    let events = session
        .call(
            "list_events",
            json!({ "account": email, "from": "2027-09-01", "to": "2027-09-03", "query": "mcp ändern" }),
        )
        .await
        .unwrap();
    let list = events["events"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{events}");
    let at = |value: &Value| value.as_str().unwrap().parse::<jiff::Timestamp>().unwrap();
    assert_eq!(at(&list[0]["start"]), "2027-09-02T14:00:00+02:00".parse().unwrap());
    assert_eq!(at(&list[0]["end"]), "2027-09-02T15:30:00+02:00".parse().unwrap());
    assert_eq!(list[0]["location"], "Raum 3");
    let user = answer_next(&core, true);
    session.call("delete_event", json!({ "account": email, "event_id": list[0]["id"] })).await.unwrap();
    user.await.unwrap();

    // An ordinary message carries no invitation.
    let plain = deliver(&session, &core, &email, &format!("MCP keine Einladung {}", tag())).await;
    let error = session.call("read_invitation", json!({ "account": email, "message_id": plain["id"] })).await;
    assert!(error.unwrap_err().contains("no invitation"));
}

/// move_event takes an event to a calendar of another account.
#[tokio::test]
async fn moves_events_to_another_account() {
    let Some((core, account)) = signed_in().await else { return };
    let Ok(peer_email) = std::env::var("KASTELL_TEST_PEER_EMAIL") else { return };
    let password = std::env::var("KASTELL_TEST_PASSWORD").unwrap();
    let url = std::env::var("KASTELL_TEST_JMAP_URL").unwrap();
    let peer = core
        .add_password_account(
            kastell_core::account::EmailAddress::parse(&peer_email).unwrap(),
            url::Url::parse(&url).unwrap(),
            peer_email.clone(),
            password,
        )
        .await
        .unwrap();
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    core.set_mcp_access(peer.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let title = format!("MCP umziehen {}", tag());

    let user = answer_next(&core, true);
    let created = session
        .call("create_event", json!({ "account": email, "title": title, "start": "2027-10-05T09:00" }))
        .await
        .unwrap();
    user.await.unwrap();
    let calendars = session.call("list_calendars", json!({ "account": peer_email })).await.unwrap();
    let target = calendars["calendars"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["default"] == true)
        .expect("a default calendar")
        .clone();

    let user = answer_next(&core, true);
    let moved = session
        .call(
            "move_event",
            json!({ "account": email, "event_id": created["event_id"], "to_account": peer_email,
                "calendar": target["id"] }),
        )
        .await
        .unwrap();
    let Action::MoveEvent { title: asked, to, .. } = user.await.unwrap() else { panic!("a move request") };
    assert_eq!((asked.as_str(), to.as_str()), (title.as_str(), peer_email.as_str()));
    assert_eq!(moved["account"], peer_email.as_str());
    let listed = |account: &str| {
        let (session, title) = (&session, &title);
        let account = account.to_owned();
        async move {
            let found = session
                .call(
                    "list_events",
                    json!({ "account": account, "from": "2027-10-05", "to": "2027-10-06", "query": "mcp umziehen" }),
                )
                .await
                .unwrap();
            found["events"].as_array().unwrap().iter().filter(|e| e["title"] == title.as_str()).count()
        }
    };
    assert_eq!(listed(&email).await, 0, "gone from the first account");
    assert_eq!(listed(&peer_email).await, 1, "in the other one");

    let user = answer_next(&core, true);
    session.call("delete_event", json!({ "account": peer_email, "event_id": moved["event_id"] })).await.unwrap();
    user.await.unwrap();
}

#[tokio::test]
async fn adds_changes_and_deletes_contacts() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let surname = format!("Lovelace{}", tag());

    let created = session
        .call(
            "create_contact",
            json!({ "account": email, "given": "Ada", "surname": surname, "emails": ["ada@example.org"],
                "phones": ["+49 30 1234"], "organization": "Analytical" }),
        )
        .await
        .unwrap();
    let id = created["contact"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["contact"]["name"], format!("Ada {surname}"));
    assert_eq!(created["contact"]["organization"], "Analytical");

    let changed = session
        .call(
            "update_contact",
            json!({ "account": email, "contact_id": id, "emails": ["ada@lovelace.example", "ada@example.org"] }),
        )
        .await
        .unwrap();
    assert_eq!(changed["contact"]["emails"], json!(["ada@lovelace.example", "ada@example.org"]));
    assert_eq!(changed["contact"]["phones"], json!(["+49 30 1234"]), "the rest stays");
    let found = session.call("search_contacts", json!({ "account": email, "query": surname })).await.unwrap();
    assert_eq!(found["contacts"][0]["emails"][0], "ada@lovelace.example");

    let user = answer_next(&core, true);
    session.call("delete_contact", json!({ "account": email, "contact_id": id })).await.unwrap();
    let Action::DeleteContact { name, .. } = user.await.unwrap() else { panic!("a contact request") };
    assert_eq!(name, format!("Ada {surname}"));
    let found = session.call("search_contacts", json!({ "account": email, "query": surname })).await.unwrap();
    assert_eq!(found["contacts"], json!([]));
}

#[tokio::test]
async fn sets_the_vacation_reply_and_filters() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let before_vacation = core.vacation(&account).await.unwrap();
    let before_filters = core.filters(&account).await.unwrap();

    let user = answer_next(&core, true);
    session
        .call(
            "set_vacation",
            json!({ "account": email, "enabled": true, "subject": "Im Urlaub", "text": "Bin ab 10. zurück.",
                "first_day": "2027-07-01", "last_day": "2027-07-09" }),
        )
        .await
        .unwrap();
    let Action::SetVacation { enabled, subject } = user.await.unwrap() else { panic!("a vacation request") };
    assert!(enabled);
    assert_eq!(subject, "Im Urlaub");
    let vacation = session.call("get_vacation", json!({ "account": email })).await.unwrap();
    assert_eq!(
        vacation,
        json!({ "enabled": true, "subject": "Im Urlaub", "text": "Bin ab 10. zurück.",
            "first_day": "2027-07-01", "last_day": "2027-07-09" })
    );

    let user = answer_next(&core, true);
    let rules = json!([
        { "field": "from", "value": "newsletter@example.org", "move_to": "junk", "mark_read": true },
        { "field": "subject", "value": "Rechnung", "flag": true }
    ]);
    session.call("set_filters", json!({ "account": email, "rules": rules })).await.unwrap();
    let Action::SetFilters { count } = user.await.unwrap() else { panic!("a filter request") };
    assert_eq!(count, 2);
    let filters = session.call("list_filters", json!({ "account": email })).await.unwrap();
    let listed = filters["rules"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{filters}");
    assert_eq!(listed[0]["field"], "from");
    assert_eq!(listed[0]["mark_read"], true);
    assert!(listed[0]["move_to_name"].as_str().is_some_and(|n| !n.is_empty()), "{filters}");
    assert_eq!(listed[1]["flag"], true);
    let error = session
        .call("set_filters", json!({ "account": email, "rules": [{ "field": "from", "value": "x" }] }))
        .await
        .unwrap_err();
    assert!(error.contains("at least one of"), "{error}");

    let vacation = core.vacation(&account).await.unwrap();
    core.save_vacation(&account, &before_vacation, &vacation).await.unwrap();
    let filters = core.filters(&account).await.unwrap();
    core.save_filters(&account, &before_filters.rules, &filters).await.unwrap();
}

#[tokio::test]
async fn manages_files() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let tag = tag();
    let (first, second) = (format!("MCP Akte {tag}"), format!("MCP Ablage {tag}"));

    let folder = session.call("create_folder", json!({ "account": email, "name": first })).await.unwrap();
    let target = session.call("create_folder", json!({ "account": email, "name": second })).await.unwrap();
    let uploaded = session
        .call("upload_file", json!({ "account": email, "name": "notiz.md", "folder": first, "text": "# Notiz" }))
        .await
        .unwrap();
    assert_eq!(uploaded["file"]["folder"], first.as_str());
    let binary = session
        .call("upload_file", json!({ "account": email, "name": "daten.bin", "folder": first, "base64": "AAEC/w==" }))
        .await
        .unwrap();
    assert_eq!(binary["file"]["size"], 4);

    let renamed = session
        .call("rename_file", json!({ "account": email, "file": format!("{first}/notiz.md"), "name": "plan.md" }))
        .await
        .unwrap();
    assert_eq!(renamed["file"]["name"], "plan.md");
    let error =
        session.call("move_files", json!({ "account": email, "files": [first], "folder": first })).await.unwrap_err();
    assert!(error.contains("into itself"), "{error}");
    session
        .call("move_files", json!({ "account": email, "files": [format!("{first}/plan.md")], "folder": second }))
        .await
        .unwrap();
    let read = session.call("read_file", json!({ "account": email, "file": format!("{second}/plan.md") })).await;
    assert_eq!(read.unwrap()["text"], "# Notiz");

    let user = answer_next(&core, true);
    session
        .call("delete_files", json!({ "account": email, "files": [folder["file"]["id"], target["file"]["id"]] }))
        .await
        .unwrap();
    let Action::DeleteFiles { names } = user.await.unwrap() else { panic!("a delete request") };
    assert_eq!(names, [first.clone(), second.clone()]);
    let top = session.call("list_files", json!({ "account": email })).await.unwrap();
    assert!(
        top["files"].as_array().unwrap().iter().all(|f| f["name"] != first.as_str() && f["name"] != second.as_str())
    );
}

#[tokio::test]
async fn decrypts_encrypted_mail_and_its_attachments() {
    let Some((core, account)) = signed_in().await else { return };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    core.create_openpgp_key(&account).await.unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();
    let subject = format!("MCP geheim {}", tag());

    let identities = core.identities(&account).await.unwrap();
    let mut draft = kastell_core::compose::Draft::new(&identities[0]);
    draft.to = vec![kastell_core::model::Address { name: None, email: email.clone() }];
    draft.subject = subject.clone();
    draft.body = "Streng vertraulich".into();
    draft.sign = true;
    draft.encrypt = true;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("plan.txt");
    std::fs::write(&file, "Geheimer Plan").unwrap();
    draft.attachments.push(core.attach_file(&account, &file).await.unwrap());
    let sent = core.send(&account, &draft, 0).await.unwrap();
    let copy = core.email(&account, &sent.email_id).await.unwrap().unwrap();
    assert_eq!(copy.subject.as_deref(), Some("..."), "the server sees no subject");

    let thread = session.call("read_thread", json!({ "account": email, "thread_id": copy.thread_id })).await.unwrap();
    let message = &thread["messages"][0];
    assert_eq!(message["encrypted"], true, "{thread}");
    assert_eq!(message["subject"], subject.as_str());
    assert!(message["text"].as_str().unwrap().starts_with("Streng vertraulich"), "{thread}");
    assert!(message["signature"].as_str().unwrap().starts_with("valid"), "{thread}");
    assert_eq!(message["attachments"][0]["name"], "plan.txt");

    let read = session
        .call("read_attachment", json!({ "account": email, "message_id": sent.email_id, "attachment": "plan.txt" }))
        .await
        .unwrap();
    assert_eq!(read["text"], "Geheimer Plan");
    let error = session
        .call("forward_message", json!({ "account": email, "message_id": sent.email_id, "to": "a@example.org" }))
        .await
        .unwrap_err();
    assert!(error.contains("encrypted"), "{error}");
}

#[tokio::test]
async fn answers_invitations_after_confirmation() {
    let Some((core, account)) = signed_in().await else { return };
    let Ok(peer) = std::env::var("KASTELL_TEST_PEER_EMAIL") else {
        eprintln!("KASTELL_TEST_PEER_EMAIL not set, skipping");
        return;
    };
    core.set_mcp_access(account.id, Access::Draft).unwrap();
    let session = Session::start(core.clone(), Duration::from_secs(20)).await;
    let email = account.email.to_string();

    // Bea, on the same server, invites the account.
    let (bea, bea_account) = common::signed_in_as(&peer).await;
    let organizer = bea.connect(&bea_account).await.unwrap();
    let calendar = organizer.calendars().await.unwrap()[0].id.clone();
    let tag = tag();
    let title = format!("MCP Einladung {tag}");
    // Stalwart sends no invitations for meetings that are already over.
    let start = (jiff::ZonedDateTime::now().date() + jiff::ToSpan::days(30)).at(9, 0, 0, 0);
    let create = kastell_core::jmap::MethodCall(
        "CalendarEvent/set".into(),
        json!({ "accountId": organizer.calendars_account_id().unwrap(), "sendSchedulingMessages": true,
            "create": { "n": {
                "@type": "Event", "uid": format!("{tag}@kastell.test"), "calendarIds": { calendar: true },
                "title": title, "start": start.to_string(), "timeZone": "Europe/Berlin", "duration": "PT1H",
                "organizerCalendarAddress": format!("mailto:{peer}"),
                "participants": {
                    "o": { "@type": "Participant", "name": "Bea", "calendarAddress": format!("mailto:{peer}"),
                        "roles": { "owner": true, "attendee": true }, "participationStatus": "accepted" },
                    "m": { "@type": "Participant", "calendarAddress": format!("mailto:{email}"),
                        "roles": { "attendee": true }, "participationStatus": "needs-action", "expectReply": true }
                }
            } } }),
        "s".into(),
    );
    let using = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:calendars"];
    organizer.call(&using, &[create]).await.unwrap();

    let mut message = None;
    for _ in 0..60 {
        let found = session.call("search", json!({ "account": email, "query": title })).await.unwrap();
        if let Some(hit) = found["messages"].as_array().unwrap().first() {
            message = Some(hit.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let message = message.expect("the invitation arrives");
    let invitation = session.call("read_invitation", json!({ "account": email, "message_id": message["id"] })).await;
    let invitation = invitation.unwrap();
    assert_eq!(invitation["method"], "request", "{invitation}");
    assert_eq!(invitation["title"], title.as_str());
    assert_eq!(invitation["can_answer"], true);
    assert!(invitation["organizer"].as_str().unwrap().contains(&peer), "{invitation}");
    let at = invitation["start"].as_str().unwrap().parse::<jiff::Timestamp>().unwrap();
    assert_eq!(at, start.in_tz("Europe/Berlin").unwrap().timestamp());

    let user = answer_next(&core, true);
    session
        .call("answer_invitation", json!({ "account": email, "message_id": message["id"], "answer": "maybe" }))
        .await
        .unwrap();
    let Action::AnswerInvitation { title: asked, answer, .. } = user.await.unwrap() else { panic!("an answer") };
    assert_eq!((asked.as_str(), answer.as_str()), (title.as_str(), "tentative"));
    let invitation = session.call("read_invitation", json!({ "account": email, "message_id": message["id"] })).await;
    let invitation = invitation.unwrap();
    assert_eq!(invitation["answer"], "tentative", "{invitation}");
    assert_eq!(invitation["in_calendar"], true);
}
