//! What the message list looks like: dates and the headings between the
//! rows.

use gpui_kit::SharedString;
use jiff::Timestamp;
use kastell_core::account::{Account, EmailAddress};
use kastell_core::microsoft::MicrosoftOAuth;
use kastell_core::model::{EmailPage, Mailbox};
use kastell_core::oauth::Tokens;
use kastell_desktop::clock::TestClock;
use kastell_desktop::language_settings::{LanguageChoice, set_language};
use kastell_desktop::mail_view::{DAY_CHECK, Older, PAGE_SIZE};
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

/// Noon on a Thursday, which is the same day in most time zones.
const NOW: &str = "2026-12-24T12:00:00Z";

fn set_clock(cx: &mut TestAppContext, now: &str) {
    let now: Timestamp = now.parse().unwrap();
    cx.update(|cx| cx.set_global(TestClock(now)));
}

fn email(id: &str, received: &str, more: Value) -> Value {
    let mut email = json!({
        "id": id, "threadId": id, "mailboxIds": {"INBOX": true}, "keywords": {"$seen": true},
        "from": [{"name": "Ada", "email": "ada@example.org"}], "subject": format!("Betreff {id}"),
        "receivedAt": received,
    });
    email.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    email
}

/// An account nobody answers for, with these messages in the cache.
fn offline_inbox(emails: Vec<Value>) -> (AppState, Account) {
    let account = offline_imap_account();
    let folders: Vec<Mailbox> =
        serde_json::from_value(json!([{"id": "INBOX", "name": "Inbox", "role": "inbox"}])).unwrap();
    let page = EmailPage {
        emails: serde_json::from_value(emails.into()).unwrap(),
        thread_sizes: Default::default(),
        position: 0,
        total: None,
        query_state: String::new(),
    };
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.replace_mailboxes(account.id, &folders).unwrap();
        store.save_page(account.id, "INBOX", &page).unwrap();
    });
    (state, account)
}

const GROUPS: [&str; 9] =
    ["pinned", "today", "yesterday", "this-week", "last-week", "this-month", "2026-11", "2026-01", "2025-12"];

/// The headings and rows of the list from top to bottom.
fn shown(cx: &mut TestAppContext, window: WindowHandle<Root>, main: &Entity<MainWindow>) -> Vec<String> {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let mut found = Vec::new();
        for group in GROUPS {
            if let Some(heading) = window.try_find(SharedString::from(format!("list-group-{group}"))) {
                assert_eq!(heading.role(), Some(Role::Heading));
                found.push((heading.bounds().top(), format!("# {}", heading.label().unwrap())));
            }
        }
        for (entry, _) in mail_view(main, cx).read(cx).rows() {
            let id = &entry.email.id;
            let row = window.find(SharedString::from(format!("thread-{id}")));
            let date = window.find(SharedString::from(format!("list-date-{id}")));
            found.push((row.bounds().top(), format!("{id} {}", date.label().unwrap())));
        }
        found.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        found.into_iter().map(|(_, text)| text).collect()
    })
    .unwrap()
}

/// The dates say how old a message is, headings divide the list, and both
/// move on at midnight and follow the language.
#[gpui_kit::test]
fn the_list_is_divided_by_date(cx: &mut TestAppContext) {
    set_clock(cx, NOW);
    let (state, _) = offline_inbox(vec![
        email("a", "2026-12-24T11:00:00Z", json!({})),
        email("b", "2026-12-24T10:00:00Z", json!({})),
        email("c", "2026-12-23T12:00:00Z", json!({})),
        email("d", "2026-12-21T12:00:00Z", json!({})),
        email("e", "2026-12-18T12:00:00Z", json!({})),
        email("f", "2026-12-14T12:00:00Z", json!({})),
        email("g", "2026-12-02T12:00:00Z", json!({"keywords": {"$seen": true, "$pinned": true}})),
        email("h", "2026-12-01T12:00:00Z", json!({})),
        email("i", "2026-11-10T12:00:00Z", json!({})),
    ]);
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(1400.)));
    let time = |at: &str| {
        let at: Timestamp = at.parse().unwrap();
        at.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%H:%M").to_string()
    };
    let (a, b) = (time("2026-12-24T11:00:00Z"), time("2026-12-24T10:00:00Z"));
    assert_eq!(
        shown(cx, window, &main),
        [
            "# Angeheftet",
            "g 02.12.26",
            "# Heute",
            &format!("a {a}"),
            &format!("b {b}"),
            "# Gestern",
            "c Gestern",
            "# Diese Woche",
            "d Mo.",
            "# Letzte Woche",
            "e Fr.",
            "f 14.12.26",
            "# Diesen Monat",
            "h 01.12.26",
            "# November 2026",
            "i 10.11.26",
        ]
    );

    // Headings are no rows.
    cx.update(|cx| {
        mail_view(&main, cx).update(cx, |view, cx| {
            view.select_all(cx);
            assert_eq!(view.checked().len(), 9);
            view.clear_selection(cx);
        });
    });

    // The next day, on a Friday, without anything else happening.
    set_clock(cx, "2026-12-25T12:00:00Z");
    cx.executor().advance_clock(DAY_CHECK * 2);
    cx.run_until_parked();
    assert_eq!(
        shown(cx, window, &main)[2..8],
        ["# Gestern", "a Gestern", "b Gestern", "# Diese Woche", "c Mi.", "d Mo."]
    );

    cx.update(|cx| set_language(LanguageChoice::parse("en"), cx));
    assert_eq!(
        shown(cx, window, &main)[..6],
        ["# Pinned", "g 2026-12-02", "# Yesterday", "a Yesterday", "b Yesterday", "# This week"]
    );
}

/// A page loaded at the end may have messages that are newer than some
/// above. They go where they belong, no heading comes twice, and what the
/// user was looking at stays where it is.
#[gpui_kit::test]
fn older_messages_keep_the_list_in_order(cx: &mut TestAppContext) {
    set_clock(cx, NOW);
    let count = PAGE_SIZE + 20;
    // One a day from today on, and in the second page one from November.
    let received = move |index: usize| -> Timestamp {
        let days = if index == PAGE_SIZE + 5 { 30 } else { index as i64 };
        NOW.parse::<Timestamp>().unwrap() - jiff::SignedDuration::from_hours(24 * days + i64::from(index > PAGE_SIZE))
    };
    let state = AppState::in_memory();
    let core = state.core.clone();
    let (account, _server) = futures_block_on(state.run(async move {
        let server = MockServer::start().await;
        let messages: Vec<Value> = (0..count)
            .map(|i| {
                let id = format!("m{i}");
                json!({"id": id, "conversationId": id, "parentFolderId": "inbox-id", "isRead": true,
                       "receivedDateTime": received(i).to_string(), "subject": id})
            })
            .collect();
        let answer = |body: Value| ResponseTemplate::new(200).set_body_json(body);
        let folders = json!([{"id": "inbox-id", "displayName": "Posteingang", "parentFolderId": "root"}]);
        Mock::given(path("/v1.0/me")).respond_with(answer(json!({}))).mount(&server).await;
        Mock::given(path("/v1.0/me/mailFolders")).respond_with(answer(json!({"value": folders}))).mount(&server).await;
        Mock::given(method("GET"))
            .and(path_regex("^/v1.0/me/mailFolders/[^/]+/messages$"))
            .respond_with(move |request: &wiremock::Request| {
                let pinned = request.url.query_pairs().any(|(k, v)| k == "$filter" && v.contains("categories"));
                ResponseTemplate::new(200).set_body_json(json!({"value": if pinned { &[] } else { &messages[..] }}))
            })
            .mount(&server)
            .await;
        Mock::given(path("/v1.0/$batch"))
            .respond_with(|request: &wiremock::Request| {
                let body: Value = request.body_json().unwrap();
                let answers = body["requests"].as_array().unwrap().iter().map(|request| {
                    let inbox = request["url"].as_str().unwrap().contains("/inbox?");
                    json!({"id": request["id"], "status": if inbox { 200 } else { 404 }, "body": {"id": "inbox-id"}})
                });
                ResponseTemplate::new(200).set_body_json(json!({"responses": answers.collect::<Vec<_>>()}))
            })
            .mount(&server)
            .await;
        let base = url::Url::parse(&server.uri()).unwrap();
        let microsoft = MicrosoftOAuth { graph: base.join("/v1.0/").unwrap(), ..MicrosoftOAuth::new("app-1") };
        let tokens = Tokens { access_token: "at-1".into(), refresh_token: None, expires_at: None };
        let email = EmailAddress::parse("ada@outlook.com").unwrap();
        (core.finish_microsoft_account(email, &microsoft, tokens).await.unwrap(), server)
    }));
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(SharedString::from(format!("mailbox-{}-inbox-id", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let view = mail_view(&main, cx).read(cx);
            !view.is_loading() && view.listing().len() == PAGE_SIZE && view.older() == Older::Maybe
        })
    });
    let last = SharedString::from(format!("thread-m{}", PAGE_SIZE - 1));
    let before = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-100_000.)));
            window.scroll("thread-m0", down, cx);
            window.render_frame(cx);
            window.find(last.clone()).bounds().top()
        })
        .unwrap();
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).older() == Older::None));
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    let after = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.find(last.clone()).bounds().top()
        })
        .unwrap();
    assert!((after - before).abs() < px(1.), "the row went from {before} to {after}");
    cx.update(|cx| {
        let view = mail_view(&main, cx).read(cx);
        let dates: Vec<_> = view.listing().iter().map(|e| e.email.received_at.clone()).collect();
        assert_eq!(dates.len(), count);
        assert!(dates.is_sorted_by(|a, b| a >= b), "{dates:?}");
    });
    // An element found twice would fail here.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        for group in ["today", "yesterday", "2026-11", "2026-10"] {
            window.find(SharedString::from(format!("list-group-{group}")));
        }
    })
    .unwrap();
}
