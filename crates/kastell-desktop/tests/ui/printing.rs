//! Printing: the page the web browser gets, fetched the way it does it.

use std::io::{Read as _, Write as _};

use kastell_core::account::Account;
use kastell_core::model::{Calendar, Contact, Email, EmailPage, Event, Mailbox};
use kastell_desktop::calendar_view::CalendarMode;
use kastell_desktop::mail_view::Protected;
use serde_json::{Value, json};

use super::*;

const PRINT: &str = if cfg!(target_os = "macos") { "cmd-p" } else { "ctrl-p" };

/// What a server's JSON means to the core.
macro_rules! read {
    ($($json:tt)*) => {
        serde_json::from_value(json!($($json)*)).unwrap()
    };
}

/// An account without a connection, with a conversation of two messages,
/// an event before midnight and one all day, and two contacts.
fn offline() -> (AppState, Account) {
    let account = offline_imap_account();
    let folders: Vec<Mailbox> = read!([{"id": "INBOX", "name": "Inbox", "role": "inbox"}]);
    let message = |id: &str, name: &str, minute: u8, body: Value| {
        let mut message = json!({
            "id": id, "threadId": "t", "mailboxIds": {"INBOX": true}, "keywords": {"$seen": true},
            "from": [{"name": name, "email": format!("{id}@example.org")}],
            "to": [{"name": "Martin", "email": "martin@example.org"}],
            "subject": "Angebot <1>", "receivedAt": format!("2026-12-24T12:{minute}:00Z")
        });
        message.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
        message
    };
    let emails: Vec<Email> = read!([
        message(
            "ada",
            "Ada",
            10,
            json!({
                "htmlBody": [{"partId": "h", "type": "text/html"}],
                "bodyValues": {"h": {"value": "<style>body{color:navy}</style><script>evil()</script>\
                    <p style='color:#123456'>Hallo Martin</p><img src='https://t.example/p.gif' alt='Bild'>"}},
                "attachments": [{"name": "angebot.pdf", "type": "application/pdf", "size": 4_404_019}]
            })
        ),
        message(
            "bea",
            "Bea",
            20,
            json!({
                "textBody": [{"partId": "t", "type": "text/plain"}],
                "bodyValues": {"t": {"value": "Danke, <Ada>"}}
            })
        )
    ]);
    let page = EmailPage {
        emails: emails.clone(),
        thread_sizes: Default::default(),
        position: 0,
        total: None,
        query_state: String::new(),
    };
    let calendars: Vec<Calendar> = read!([
        {"id": "c", "name": "Familie", "color": "#3a9a3a", "isVisible": true, "isSubscribed": true, "isDefault": true}
    ]);
    let events: Vec<Event> = read!([
        {"id": "late", "calendarIds": {"c": true}, "title": "Silvester", "start": "2026-12-31T22:00:00",
         "duration": "PT4H", "description": "Raketen <mitbringen>", "locations": {"l": {"name": "Garten"}}},
        {"id": "day", "calendarIds": {"c": true}, "title": "Urlaub", "start": "2026-12-31T00:00:00",
         "showWithoutTime": true, "duration": "P1D"}
    ]);
    let contacts: Vec<Contact> = read!([
        {"id": "ada", "addressBookIds": {"b": true},
         "name": {"components": [{"kind": "given", "value": "Ada"}, {"kind": "surname", "value": "Lovelace"}]},
         "emails": {"1": {"address": "ada@example.org", "contexts": {"private": true}}},
         "notes": {"1": {"note": "Mag <Tee>"}}},
        {"id": "bea", "addressBookIds": {"b": true}, "name": {"full": "Bea"},
         "phones": {"1": {"number": "+49 30 1234", "contexts": {"work": true}}}}
    ]);
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.replace_mailboxes(account.id, &folders).unwrap();
        store.save_page(account.id, "INBOX", &page).unwrap();
        store.save_emails(account.id, &emails, true).unwrap();
        store.replace_calendars(account.id, "", &calendars).unwrap();
        store.replace_events(account.id, "", &events).unwrap();
        store.replace_contacts(account.id, "", &contacts).unwrap();
    });
    (state, account)
}

fn press(cx: &mut TestAppContext, window: WindowHandle<Root>, keys: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(keys, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(id.to_owned()), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

/// What the browser gets when it opens the address it was given after
/// `before`: the head of the answer and the page.
fn fetched(cx: &mut TestAppContext, before: Option<&str>) -> (String, String) {
    wait_until(cx, |cx| cx.opened_url().as_deref() != before);
    let url = url::Url::parse(&cx.opened_url().unwrap()).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"), "stays on this computer");
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", url.port().unwrap())).unwrap();
    write!(stream, "GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n", url.path()).unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let (head, page) = answer.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    (head.to_owned(), page.to_owned())
}

fn printed(cx: &mut TestAppContext, print: impl FnOnce(&mut TestAppContext)) -> String {
    let before = cx.opened_url();
    print(cx);
    fetched(cx, before.as_deref()).1
}

fn open_conversation(cx: &mut TestAppContext, main: &Entity<MainWindow>) {
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).mail_view().is_some()));
    cx.update(|cx| mail_view(main, cx).update(cx, |view, cx| view.select_thread("t".into(), cx)));
    wait_until(cx, |cx| cx.update(|cx| mail_view(main, cx).read(cx).open_thread().is_some()));
}

#[gpui_kit::test]
fn prints_the_open_conversation_or_one_message(cx: &mut TestAppContext) {
    let (state, account) = offline();
    let (window, main) = open_main_window_with(cx, state);
    click(cx, window, &format!("mailbox-{}-INBOX", account.id));

    // Nothing is open yet.
    let toasts = toast_count(cx, window);
    press(cx, window, PRINT);
    assert_eq!(toast_count(cx, window), toasts + 1);
    assert_eq!(cx.opened_url(), None);

    open_conversation(cx, &main);
    press(cx, window, PRINT);
    let (head, page) = fetched(cx, None);
    assert!(head.contains("Content-Security-Policy: default-src 'none'; script-src 'sha256-"), "{head}");
    assert!(head.contains("Cache-Control: no-store"), "{head}");
    for text in [
        "<title>Angebot &lt;1&gt;</title>",
        "<h1>Angebot &lt;1&gt;</h1>",
        "<b>Von</b><span>Ada &lt;ada@example.org&gt;</span>",
        "<b>An</b><span>Martin &lt;martin@example.org&gt;</span>",
        "<b>Anhänge</b><span>angebot.pdf (4,4 MB)</span>",
        "<p style=\"color:#123456\">Hallo Martin</p>",
        "Danke, &lt;Ada&gt;",
        // Blocked in the reader, so it is not on paper either.
        "<img alt=\"Bild\">",
    ] {
        assert!(page.contains(text), "{text}: {page}");
    }
    assert!(!page.contains("evil") && !page.contains("t.example"), "{page}");

    let one = printed(cx, |cx| {
        cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.print_message(1, cx)));
    });
    assert!(one.contains("Danke, &lt;Ada&gt;") && !one.contains("Hallo Martin"), "{one}");
    printed(cx, |cx| click(cx, window, "thread-print"));
}

/// The browser remembers titles, so that of an encrypted message says
/// nothing. A message that is not decrypted yet is not printed.
#[gpui_kit::test]
fn what_was_encrypted_is_not_left_in_the_browser(cx: &mut TestAppContext) {
    let (state, account) = offline();
    let (window, main) = open_main_window_with(cx, state);
    click(cx, window, &format!("mailbox-{}-INBOX", account.id));
    open_conversation(cx, &main);
    let protect = |cx: &mut TestAppContext, state: Protected| {
        cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.set_protection("ada", state, cx)));
    };
    protect(cx, Protected::Opening);
    press(cx, window, PRINT);
    assert_eq!(cx.opened_url(), None);

    protect(
        cx,
        Protected::Opened(kastell_core::crypto::pgp_mime::Opened {
            encrypted: true,
            signature: kastell_core::crypto::SignatureStatus::Unsigned,
            subject: Some("Geheim".into()),
            text: None,
            html: Some("<p>Klartext</p><img src='https://t.example/p.gif'>".into()),
            attachments: Vec::new(),
            certificates: Vec::new(),
            smime: false,
        }),
    );
    cx.update(|cx| mail_view(&main, cx).update(cx, |view, cx| view.load_remote_images(cx)));
    let page = printed(cx, |cx| press(cx, window, PRINT));
    assert!(page.contains("<title>Verschlüsselte Nachricht</title>"), "{page}");
    assert!(page.contains("<h1>Geheim</h1>") && page.contains("<p>Klartext</p>"), "{page}");
    assert!(!page.contains("t.example"), "{page}");
}

#[gpui_kit::test]
fn prints_the_calendar_and_an_event(cx: &mut TestAppContext) {
    let (state, account) = offline();
    let (window, main) = open_main_window_with(cx, state);
    click(cx, window, "nav-calendar");
    let show = |cx: &mut TestAppContext, mode: CalendarMode, day: &str| {
        let day = day.parse().unwrap();
        let view = cx.update(|cx| main.read(cx).calendar_view().cloned().unwrap());
        cx.update(|cx| view.update(cx, |view, cx| view.open(mode, day, cx)));
    };
    let print = |cx: &mut TestAppContext| printed(cx, |cx| press(cx, window, PRINT));

    show(cx, CalendarMode::Day, "2026-12-31");
    let page = print(cx);
    for text in [
        "<h1>Donnerstag, 31.12.2026</h1>",
        "<b>Ganztägig</b><div><span class=\"title\">Urlaub</span>",
        "<b>22:00–…</b><div><span class=\"title\">Silvester</span><span>Garten</span>",
        "<span class=\"detail\">Familie</span>",
        "Raketen &lt;mitbringen&gt;",
        "border-left-color:#3a9a3a",
    ] {
        assert!(page.contains(text), "{text}: {page}");
    }
    show(cx, CalendarMode::Week, "2026-12-31");
    let page = print(cx);
    assert!(page.contains("<h1>28.12.2026 – 03.01.2027 (KW 53)</h1>"), "{page}");
    assert!(page.contains("<b>…–02:00</b><div><span class=\"title\">Silvester</span>"), "{page}");
    show(cx, CalendarMode::Month, "2027-01-10");
    let page = print(cx);
    assert!(page.contains("<h1>Januar 2027</h1>"), "{page}");
    assert!(page.contains("<td class=\"outside\"><p class=\"day\">31</p>"), "{page}");
    show(cx, CalendarMode::Year, "2026-05-01");
    let page = print(cx);
    assert!(page.contains("<h2>Dezember</h2>") && page.contains("<td class=\"busy\">31</td>"), "{page}");

    show(cx, CalendarMode::Day, "2026-12-31");
    cx.update_window(window.into(), |_, window, cx| {
        let view = main.read(cx).calendar_view().cloned().unwrap();
        view.update(cx, |view, cx| view.edit(account.id, "late", window, cx));
    })
    .unwrap();
    let page = printed(cx, |cx| click(cx, window, "calendar-event-print"));
    for text in [
        "<h2>Silvester</h2>",
        "<b>Wann</b><span>31.12.2026, 22:00 – 01.01.2027, 02:00</span>",
        "<b>Ort</b><span>Garten</span>",
        "Raketen &lt;mitbringen&gt;",
    ] {
        assert!(page.contains(text), "{text}: {page}");
    }
}

#[gpui_kit::test]
fn prints_contacts(cx: &mut TestAppContext) {
    let (state, _) = offline();
    let (window, main) = open_main_window_with(cx, state);
    click(cx, window, "nav-contacts");
    let view = cx.update(|cx| main.read(cx).contacts_view().cloned().unwrap());
    cx.update(|cx| view.update(cx, |view, cx| view.select("ada", cx)));
    let page = printed(cx, |cx| press(cx, window, PRINT));
    assert!(page.contains("<h2>Ada Lovelace</h2>") && page.contains("Mag &lt;Tee&gt;"), "{page}");
    assert!(page.contains("<b>Privat</b><span>ada@example.org</span>") && !page.contains("Bea"), "{page}");

    cx.update(|cx| view.update(cx, |view, cx| view.select_all(cx)));
    let page = printed(cx, |cx| click(cx, window, "contacts-selection-print"));
    assert!(page.contains("<h1>Kontakte</h1>") && page.contains("<h2>Ada Lovelace</h2>"), "{page}");
    assert!(page.contains("<h2>Bea</h2>") && page.contains("+49 30 1234"), "{page}");
}

/// Where there is nothing to print, Kastell says so.
#[gpui_kit::test]
fn says_when_there_is_nothing_to_print(cx: &mut TestAppContext) {
    let (state, _) = offline();
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.compose(compose_view::ComposeMode::New, window, cx));
    })
    .unwrap();
    let toasts = toast_count(cx, window);
    press(cx, window, PRINT);
    assert_eq!(toast_count(cx, window), toasts + 1);
    assert_eq!(cx.opened_url(), None);
}
