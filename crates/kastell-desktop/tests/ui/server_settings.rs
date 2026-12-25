//! Settings kept on the server: filters, the vacation reply and senders.
//! What the user has not seen must never be overwritten.

use std::sync::{Arc, Mutex};

use kastell_core::account::{Account, EmailAddress};
use kastell_desktop::account_settings::AccountSettingsView;
use kastell_desktop::mail_rules::Status;
use serde_json::{Value, json};
use wiremock::matchers::{path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::*;

const NEWS: &str = r#"[{"field":"from","value":"news@example.org","moveTo":null,"markRead":true,"flag":false}]"#;
const SHOP: &str = r#"[{"field":"from","value":"shop@example.org","moveTo":null,"markRead":true,"flag":false}]"#;

/// What the stand-in for a JMAP server keeps.
struct Settings {
    /// Kastell's filter script.
    script: String,
    vacation: Value,
    identity: Value,
    /// Goes up with every change.
    state: u32,
    /// Every request fails, as if the server had trouble.
    broken: bool,
    /// Another device changes this right before the next change arrives.
    race: Option<fn(&mut Settings)>,
}

impl Settings {
    fn change(&mut self, change: impl FnOnce(&mut Self)) {
        change(self);
        self.state += 1;
    }

    fn answer(&mut self, method: &str, args: &Value) -> (String, Value) {
        let (kind, action) = method.split_once('/').unwrap();
        if action == "set" {
            if let Some(race) = self.race.take() {
                self.change(race);
            }
            if args["ifInState"].as_str().is_some_and(|state| state != self.state.to_string()) {
                return ("error".into(), json!({"type": "stateMismatch"}));
            }
        }
        let patch = |kept: &mut Value, id: &str| {
            for (key, value) in args["update"][id].as_object().into_iter().flatten() {
                kept[key] = value.clone();
            }
        };
        let list = match (kind, action) {
            ("SieveScript", "get") => json!([{"id": "s", "name": "kastell", "blobId": "now", "isActive": true}]),
            ("VacationResponse", "get") => json!([self.vacation]),
            ("Identity", "get") => json!([self.identity]),
            ("Mailbox", "get") => json!([]),
            // The script itself arrived with the upload.
            ("SieveScript", "set") => {
                let text = args["update"]["s"]["blobId"].as_str().unwrap().to_owned();
                self.change(|settings| settings.script = text);
                Value::Null
            }
            ("VacationResponse", "set") => {
                self.change(|settings| patch(&mut settings.vacation, "singleton"));
                Value::Null
            }
            ("Identity", "set") => {
                self.change(|settings| patch(&mut settings.identity, "i"));
                Value::Null
            }
            _ => return ("error".into(), json!({"type": "unknownMethod"})),
        };
        (
            method.into(),
            json!({"accountId": "a", "state": self.state.to_string(), "newState": self.state.to_string(), "list": list}),
        )
    }
}

type Shared = Arc<Mutex<Settings>>;

/// An account on such a server.
fn account_with_rules() -> (AppState, Account, Shared, MockServer) {
    let state = AppState::in_memory();
    let core = state.core.clone();
    let settings = Arc::new(Mutex::new(Settings {
        script: format!("# kastell-rules: {NEWS}\nkeep;\n"),
        vacation: json!({"id": "singleton", "isEnabled": true, "subject": "Weg", "textBody": "Bin im Urlaub."}),
        identity: json!({"id": "i", "name": "Ada", "email": "ada@example.org", "textSignature": "Ada"}),
        state: 1,
        broken: false,
        race: None,
    }));
    let (account, server) = futures_block_on(state.run({
        let settings = settings.clone();
        async move {
            let server = MockServer::start().await;
            let uri = server.uri();
            let kinds = ["core", "mail", "submission", "sieve", "vacationresponse"];
            let kinds = kinds.map(|kind| format!("urn:ietf:params:jmap:{kind}"));
            let all = |value: Value| kinds.iter().map(|kind| (kind.clone(), value.clone())).collect::<Value>();
            let session = json!({
                "capabilities": all(json!({})),
                "accounts": {"a": {"name": "ada", "isPersonal": true, "isReadOnly": false,
                                   "accountCapabilities": all(json!({}))}},
                "primaryAccounts": all(json!("a")),
                "username": "ada", "apiUrl": format!("{uri}/api"),
                "downloadUrl": format!("{uri}/download/{{accountId}}/{{blobId}}/{{name}}?type={{type}}"),
                "uploadUrl": format!("{uri}/upload/{{accountId}}"), "eventSourceUrl": "", "state": "1"
            });
            Mock::given(path("/session"))
                .respond_with(ResponseTemplate::new(200).set_body_json(session))
                .mount(&server)
                .await;
            // The text of a script is the name of its blob here.
            Mock::given(path("/upload/a"))
                .respond_with(|request: &Request| {
                    let text = String::from_utf8(request.body.clone()).unwrap();
                    ResponseTemplate::new(200).set_body_json(json!({"blobId": text, "type": "", "size": 1}))
                })
                .mount(&server)
                .await;
            let shared = settings.clone();
            Mock::given(path_regex("^/download/a/now/"))
                .respond_with(move |_: &Request| {
                    ResponseTemplate::new(200).set_body_string(shared.lock().unwrap().script.clone())
                })
                .mount(&server)
                .await;
            Mock::given(path("/api"))
                .respond_with(move |request: &Request| {
                    let mut settings = settings.lock().unwrap();
                    if settings.broken {
                        return ResponseTemplate::new(500);
                    }
                    let body: Value = request.body_json().unwrap();
                    let answers = body["methodCalls"].as_array().unwrap().iter().map(|call| {
                        let (name, args) = settings.answer(call[0].as_str().unwrap(), &call[1]);
                        json!([name, args, call[2]])
                    });
                    let answers: Vec<Value> = answers.collect();
                    ResponseTemplate::new(200).set_body_json(json!({"methodResponses": answers, "sessionState": "1"}))
                })
                .mount(&server)
                .await;
            let email = EmailAddress::parse("ada@example.org").unwrap();
            let url = format!("{uri}/session").parse().unwrap();
            let password = uuid::Uuid::new_v4().to_string();
            (core.add_password_account(email, url, "ada".into(), password).await, server)
        }
    }));
    (state, account.unwrap(), settings, server)
}

fn view(main: &Entity<MainWindow>, cx: &gpui_kit::App) -> Entity<AccountSettingsView> {
    main.read(cx).settings_view().expect("account settings are open").clone()
}

fn open_page(cx: &mut TestAppContext, window: WindowHandle<Root>, account: &Account, page: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        show_account_page(window, account, page, cx);
    })
    .unwrap();
}

fn has(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) -> bool {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
    .unwrap()
}

/// Clicks a control, after scrolling to it if the window is too small.
fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &'static str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        for way in [-10_000., 10_000.] {
            let page = window.find("account-settings").bounds();
            if !page.contains(&window.find(id).bounds().center()) {
                window.scroll("account-settings", gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(way))), cx);
                window.render_frame(cx);
            }
        }
        window.click(id, cx);
        window.render_frame(cx);
    })
    .unwrap();
}

/// Presses "Save" if there is one, and waits for what comes of it.
fn try_to_save(cx: &mut TestAppContext, window: WindowHandle<Root>, main: &Entity<MainWindow>, id: &'static str) {
    if !has(cx, window, id) {
        return;
    }
    click(cx, window, id);
    let saving = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let view = view(main, cx);
            let view = view.read(cx);
            let filters = view.filters_view().is_some_and(|v| *v.read(cx).status() == Status::Saving);
            filters || view.vacation_view().is_some_and(|v| *v.read(cx).status() == Status::Saving) || view.is_busy()
        })
    };
    wait_until(cx, |cx| !saving(cx));
}

#[gpui_kit::test]
fn nothing_can_be_saved_while_the_rules_did_not_load(cx: &mut TestAppContext) {
    let (state, account, settings, _server) = account_with_rules();
    let (script, vacation) = {
        let settings = settings.lock().unwrap();
        (settings.script.clone(), settings.vacation.clone())
    };
    let (window, main) = open_main_window_with(cx, state);
    for (page, save, error, retry) in [
        ("filters", "filters-save", "filters-error", "filters-retry"),
        ("vacation", "vacation-save", "vacation-error", "vacation-retry"),
    ] {
        settings.lock().unwrap().broken = true;
        open_page(cx, window, &account, page);
        wait_until(cx, |cx| has(cx, window, error));
        // The connection is back, but the form shows nothing of the server.
        settings.lock().unwrap().broken = false;
        try_to_save(cx, window, &main, save);
        assert_eq!(settings.lock().unwrap().script, script);
        assert_eq!(settings.lock().unwrap().vacation, vacation);
        assert!(!has(cx, window, save), "no form without the server's version");
        click(cx, window, retry);
        wait_until(cx, |cx| has(cx, window, save));
        assert!(!has(cx, window, error));
    }
    let rules = cx.update(|cx| view(&main, cx).read(cx).filters_view().unwrap().read(cx).rules(cx).unwrap());
    assert_eq!(rules[0].value, "news@example.org");
    let shown = cx.update(|cx| view(&main, cx).read(cx).vacation_view().unwrap().read(cx).vacation(cx).unwrap());
    assert_eq!(shown.text_body.as_deref(), Some("Bin im Urlaub."));
}

/// For example those of a newer Kastell.
#[gpui_kit::test]
fn rules_kastell_cannot_read_stay_on_the_server(cx: &mut TestAppContext) {
    let (state, account, settings, _server) = account_with_rules();
    let newer =
        r#"# kastell-rules: [{"field":"from","value":"a@example.org","markRead":true,"forwardTo":"b@example.org"}]"#;
    settings.lock().unwrap().script = newer.into();
    let (window, main) = open_main_window_with(cx, state);
    open_page(cx, window, &account, "filters");
    wait_until(cx, |cx| has(cx, window, "filters-error") || has(cx, window, "filters-save"));
    try_to_save(cx, window, &main, "filters-save");
    assert_eq!(settings.lock().unwrap().script, newer);
    assert!(has(cx, window, "filters-error") && !has(cx, window, "filters-save"));
}

#[gpui_kit::test]
fn filters_changed_elsewhere_are_not_overwritten(cx: &mut TestAppContext) {
    let (state, account, settings, _server) = account_with_rules();
    let (window, main) = open_main_window_with(cx, state);
    open_page(cx, window, &account, "filters");
    wait_until(cx, |cx| has(cx, window, "filters-save"));
    let theirs = format!("# kastell-rules: {SHOP}\n");
    settings.lock().unwrap().change(|settings| settings.script = theirs.clone());
    let marked = |cx: &mut TestAppContext| {
        cx.update(|cx| view(&main, cx).read(cx).filters_view().unwrap().read(cx).rows()[0].flag)
    };
    click(cx, window, "filter-flag-0");
    // Trying again changes nothing: the user has not seen it yet.
    for _ in 0..2 {
        try_to_save(cx, window, &main, "filters-save");
        assert_eq!(settings.lock().unwrap().script, theirs);
        assert!(marked(cx), "what the user chose is still there");
    }
    click(cx, window, "filters-load-current");
    wait_until(cx, |cx| !marked(cx));
    let rules = |cx: &mut TestAppContext| {
        cx.update(|cx| view(&main, cx).read(cx).filters_view().unwrap().read(cx).rules(cx).unwrap())
    };
    assert_eq!(rules(cx)[0].value, "shop@example.org");
    // Now it can be changed, several times in a row.
    for flag in [true, false] {
        click(cx, window, "filter-flag-0");
        try_to_save(cx, window, &main, "filters-save");
        assert!(settings.lock().unwrap().script.contains(&format!("\"flag\":{flag}")));
        assert!(!has(cx, window, "filters-load-current"));
    }
    // Another device is faster by a moment.
    settings.lock().unwrap().race = Some(|settings| settings.script = format!("# kastell-rules: {NEWS}\n"));
    click(cx, window, "filter-flag-0");
    try_to_save(cx, window, &main, "filters-save");
    assert!(settings.lock().unwrap().script.contains("news@example.org"));
    assert!(has(cx, window, "filters-load-current"));
}

#[gpui_kit::test]
fn a_vacation_reply_changed_elsewhere_is_not_overwritten(cx: &mut TestAppContext) {
    let (state, account, settings, _server) = account_with_rules();
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(620.)));
    open_page(cx, window, &account, "vacation");
    wait_until(cx, |cx| has(cx, window, "vacation-save"));
    // Something else changed on the server, which is no conflict.
    settings.lock().unwrap().race = Some(|_| {});
    click(cx, window, "vacation-enabled");
    try_to_save(cx, window, &main, "vacation-save");
    assert_eq!(settings.lock().unwrap().vacation["isEnabled"], false);

    settings.lock().unwrap().change(|settings| settings.vacation["textBody"] = json!("Bin bei Oma."));
    click(cx, window, "vacation-enabled");
    try_to_save(cx, window, &main, "vacation-save");
    assert_eq!(settings.lock().unwrap().vacation["textBody"], "Bin bei Oma.");
    assert_eq!(settings.lock().unwrap().vacation["isEnabled"], false);
    click(cx, window, "vacation-load-current");
    let text = |cx: &mut TestAppContext| {
        cx.update(|cx| view(&main, cx).read(cx).vacation_view().unwrap().read(cx).vacation(cx).unwrap().text_body)
    };
    wait_until(cx, |cx| text(cx).as_deref() == Some("Bin bei Oma."));
    click(cx, window, "vacation-enabled");
    try_to_save(cx, window, &main, "vacation-save");
    assert_eq!(settings.lock().unwrap().vacation["isEnabled"], true);
}

#[gpui_kit::test]
fn a_signature_changed_elsewhere_is_not_overwritten(cx: &mut TestAppContext) {
    let (state, account, settings, _server) = account_with_rules();
    let (window, main) = open_main_window_with(cx, state);
    open_page(cx, window, &account, "identities");
    wait_until(cx, |cx| has(cx, window, "identity-save-0"));
    settings.lock().unwrap().change(|settings| settings.identity["textSignature"] = json!("Ada, unterwegs"));
    try_to_save(cx, window, &main, "identity-save-0");
    assert_eq!(settings.lock().unwrap().identity["textSignature"], "Ada, unterwegs");
    click(cx, window, "identity-load-current-0");
    let signature =
        |cx: &mut TestAppContext| cx.update(|cx| view(&main, cx).read(cx).identities()[0].text_signature.clone());
    wait_until(cx, |cx| signature(cx).as_deref() == Some("Ada, unterwegs"));
    for name in ["Ada L.", "Ada Lovelace"] {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("identity-name-0", cx);
            window.press("ctrl-a", cx);
            window.press("cmd-a", cx);
            window.input(name, cx);
        })
        .unwrap();
        try_to_save(cx, window, &main, "identity-save-0");
        assert_eq!(settings.lock().unwrap().identity["name"], name);
    }
}
