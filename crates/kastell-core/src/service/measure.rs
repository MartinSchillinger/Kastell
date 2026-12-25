//! How long the interface waits for the database of a large mailbox, on its
//! own and while a sync writes. Not a test of right or wrong; run it with
//! `cargo test -p kastell-core --release measure_waiting -- --ignored --nocapture`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::secrets::MemoryStore;

const MAILS: usize = 20_000;
const CONTACTS: usize = 2_000;
const EVENTS: usize = 3_000;
/// As many messages as one step of a sync brings at most.
const BATCH: usize = 500;

const WORDS: &[&str] = &[
    "Rechnung",
    "Angebot",
    "Termin",
    "morgen",
    "Besprechung",
    "Projekt",
    "Vertrag",
    "Anhang",
    "freundlichen",
    "Grüßen",
    "Lieferung",
    "Bestellung",
    "bitte",
    "Rückmeldung",
    "Woche",
    "Unterlagen",
    "Kunde",
    "Team",
    "Bericht",
    "Zahlung",
    "danke",
    "Änderung",
    "Version",
    "Freigabe",
    "Konto",
    "Adresse",
    "Urlaub",
    "Planung",
    "Notiz",
    "Ende",
];

/// `count` words that differ from message to message.
fn words(seed: usize, count: usize) -> String {
    let mut state = seed as u64 + 1;
    let mut text = String::new();
    for _ in 0..count {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        text.push_str(WORDS[(state >> 33) as usize % WORDS.len()]);
        text.push_str(&format!("{} ", (state >> 45) % 97));
    }
    text
}

/// A message as mail usually is: some text, and HTML several times as long.
fn email(n: usize, with_body: bool) -> Email {
    let minutes = i64::try_from(n).unwrap() * 25;
    let received = jiff::Timestamp::from_second(1_790_000_000 - minutes * 60).unwrap();
    let mut value = json!({
        "id": format!("e{n}"), "threadId": format!("t{}", n / 3), "mailboxIds": {"inbox": true},
        "keywords": {"$seen": true}, "receivedAt": received.to_string(), "subject": words(n, 5),
        "from": [{"name": words(n, 2), "email": format!("person{}@example.org", n % 700)}],
        "to": [{"email": "me@example.org"}], "preview": words(n, 25),
    });
    if n.is_multiple_of(1000) {
        value["keywords"]["$pinned"] = true.into();
    }
    if with_body {
        let paragraph = format!("<p style=\"margin:0;font-family:Arial,sans-serif\">{}</p>", words(n, 40));
        value["textBody"] = json!([{"partId": "1", "type": "text/plain"}]);
        value["htmlBody"] = json!([{"partId": "2", "type": "text/html"}]);
        value["bodyValues"] = json!({"1": {"value": words(n, 300)}, "2": {"value": paragraph.repeat(50)}});
    }
    serde_json::from_value(value).unwrap()
}

fn summary(mut times: Vec<Duration>) -> String {
    times.sort();
    let ms = |time: Duration| time.as_secs_f64() * 1000.;
    format!("median {:7.1} ms, longest {:7.1} ms", ms(times[times.len() / 2]), ms(times[times.len() - 1]))
}

#[test]
#[ignore = "a measurement"]
fn measure_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kastell.db");
    let store = Store::open(&path).unwrap();
    let account = Account::jmap(
        EmailAddress::parse("me@example.org").unwrap(),
        Url::parse("https://127.0.0.1:9/.well-known/jmap").unwrap(),
        AuthMethod::Password { username: "me".into() },
    );
    store.save_account(&account).unwrap();
    let contacts: Vec<Contact> = (0..CONTACTS)
        .map(|n| {
            let address = format!("person{n}@example.org");
            serde_json::from_value(json!({
                "id": format!("c{n}"), "name": {"full": words(n, 2)}, "emails": {"e": {"address": address}},
            }))
            .unwrap()
        })
        .collect();
    store.save_contacts(account.id, &contacts).unwrap();
    let events: Vec<Event> = (0..EVENTS)
        .map(|n| {
            serde_json::from_value(json!({
                "id": format!("v{n}"), "calendarIds": {"c": true}, "title": words(n, 4), "description": words(n, 60),
                "start": "2026-12-01T10:00:00", "duration": "PT1H", "timeZone": "Europe/Berlin",
            }))
            .unwrap()
        })
        .collect();
    store.save_events(account.id, &events).unwrap();
    let started = Instant::now();
    for start in (0..MAILS).step_by(BATCH) {
        let batch: Vec<Email> = (start..start + BATCH).map(|n| email(n, true)).collect();
        store.save_emails(account.id, &batch, true).unwrap();
    }
    let newest = (0..50).map(|n| email(n * 3, false)).collect::<Vec<_>>();
    let page = crate::model::EmailPage {
        emails: newest,
        thread_sizes: Default::default(),
        position: 0,
        total: None,
        query_state: String::new(),
    };
    store.save_page(account.id, "inbox", &page).unwrap();
    eprintln!("saved {MAILS} messages in {:.1?}", started.elapsed());

    let kastell = Kastell::new(reqwest::Client::new(), store, Arc::new(MemoryStore::default()));
    for n in 0..5 {
        let address = format!("person{n}@example.org");
        let key = crate::crypto::openpgp::SecretKey::generate("", &address, "geheim").unwrap().certificate();
        kastell.keyring(|keyring| keyring.learn(&key, KeySource::Import, &[address])).unwrap();
    }
    eprintln!("database: {:.1} MB", std::fs::metadata(&path).unwrap().len() as f64 / 1e6);

    let person = |n: usize| Address { name: None, email: format!("person{n}@example.org") };
    let draft = Draft { to: (0..5).map(person).collect(), ..Draft::default() };
    let id = account.id;
    let calls: [(&str, &dyn Fn() -> Result<usize>); 13] = [
        ("mail list", &|| Ok(kastell.cached_listing(id, "inbox", 50)?.len())),
        ("pinned messages", &|| Ok(kastell.cached_pinned(id, "inbox", true)?.len())),
        ("conversation", &|| Ok(kastell.cached_thread(id, "t100")?.len())),
        ("contacts", &|| Ok(kastell.cached_contacts(id)?.len())),
        ("address books", &|| Ok(kastell.cached_address_books(id)?.len())),
        ("events", &|| Ok(kastell.cached_events(id)?.len())),
        ("completing a recipient", &|| Ok(kastell.suggest_recipients("person19", 9)?.len())),
        ("keys of 5 recipients", &|| Ok(kastell.missing_certificates(&draft)?.len())),
        ("requests of assistants", &|| Ok(kastell.pending_mcp_requests()?.len())),
        ("local search", &|| Ok(kastell.search_local(id, "Besprechung12", 50)?.len())),
        ("search elsewhere", &|| Ok(kastell.search_elsewhere(&[AccountId::new()], "Besprechung12")?.len())),
        ("missing texts", &|| Ok(kastell.reads().emails_without_body(id, "2020", 25)?.len())),
        ("saving a draft", &|| kastell.keep_draft(&account, "d", 1, &draft).map(|()| 1)),
    ];
    let measure = |rounds: usize| {
        for (name, call) in &calls {
            let mut found = 0;
            let times = (0..rounds)
                .map(|_| {
                    std::thread::sleep(Duration::from_millis(20));
                    let at = Instant::now();
                    found = call().unwrap();
                    at.elapsed()
                })
                .collect();
            eprintln!("  {name:24} {} ({found} found)", summary(times));
        }
    };
    eprintln!("nothing else going on:");
    measure(5);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    for (what, with_body) in [("summaries", false), ("whole messages", true)] {
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let sync = scope.spawn(|| {
                let mut times = Vec::new();
                while !stop.load(Ordering::Relaxed) {
                    let start = times.len() * BATCH % MAILS;
                    let batch: Vec<Email> = (start..start + BATCH).map(|n| email(n, with_body)).collect();
                    let at = Instant::now();
                    runtime.block_on(kastell.save_emails(id, &batch, with_body)).unwrap();
                    times.push(at.elapsed());
                }
                times
            });
            std::thread::sleep(Duration::from_millis(50));
            eprintln!("while a sync saves {BATCH} {what} at a time:");
            measure(8);
            stop.store(true, Ordering::Relaxed);
            eprintln!("  one step of the sync:    {}", summary(sync.join().unwrap()));
        });
    }
    // How much the bodies of messages older than a year take.
    let conn = rusqlite::Connection::open(&path).unwrap();
    let size = || -> (i64, i64) {
        let sql =
            "SELECT (SELECT sum(octet_length(data)) FROM emails), (SELECT count(*) FROM emails WHERE has_body = 3)";
        conn.query_row(sql, [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
    };
    let whole = size().0;
    let started = Instant::now();
    kastell.store().make_bodies_old();
    let marked = started.elapsed();
    let trimmed = runtime.block_on(kastell.trim_cache(id, MAILS)).unwrap();
    let free: i64 = conn
        .query_row("SELECT freelist_count * page_size FROM pragma_freelist_count, pragma_page_size", [], |r| r.get(0))
        .unwrap();
    let (left, count) = size();
    assert_eq!(usize::try_from(count).unwrap(), trimmed);
    eprintln!(
        "removing {trimmed} old bodies took {:.1?}: messages {:.0} MB before, {:.0} MB after, {:.0} MB free to use again",
        started.elapsed() - marked,
        whole as f64 / 1e6,
        left as f64 / 1e6,
        free as f64 / 1e6
    );
}
