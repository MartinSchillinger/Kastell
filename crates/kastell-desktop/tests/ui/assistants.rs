//! Access for AI assistants.

use super::*;

/// Opens the account to AI assistants in the settings and copies the setup
/// for Claude Desktop.
#[gpui_kit::test]
fn sets_assistant_access_per_account(cx: &mut TestAppContext) {
    use kastell_core::mcp::Access;
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state.clone());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("account-settings-{}", account.id)), cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| main.read(cx).settings_view().is_some_and(|v| !v.read(cx).is_busy())));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(format!("settings-nav-{}-assistants", account.id)), cx);
        window.render_frame(cx);
        assert_eq!(window.find("mcp-settings").label(), Some("Zugriff für Assistenten"));
        let description = window.find("mcp-access-description");
        assert_eq!(description.label(), Some("Assistenten sehen dieses Konto nicht."), "a new account is closed");
        window.click("mcp-access-read", cx);
        window.render_frame(cx);
        let description = window.find("mcp-access-description");
        assert_eq!(
            description.label(),
            Some("Assistenten dürfen Nachrichten, Termine, Kontakte und Dateien lesen und suchen.")
        );
        assert!(window.find("mcp-config").label().is_some_and(|c| c.contains("kastell-mcp")));
        window.click("mcp-access-draft", cx);
        window.render_frame(cx);
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-2000.)));
        window.scroll("account-settings", down, cx);
        window.render_frame(cx);
        window.click("mcp-copy-config", cx);
    })
    .unwrap();
    assert_eq!(state.core.mcp_access(account.id).unwrap(), Access::Draft);
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
    assert!(copied.contains("\"mcpServers\""), "{copied}");

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("mcp-access-off", cx);
        window.render_frame(cx);
        assert!(window.try_find("mcp-config").is_none(), "no setup help while off");
    })
    .unwrap();
    assert_eq!(state.core.mcp_access(account.id).unwrap(), Access::Off);
    cx.update(|cx| assert_eq!(main.read(cx).settings_view().unwrap().read(cx).mcp_access(), Access::Off));
}

/// An assistant asks to send and to delete; the user declines the first
/// and allows the second in the bar at the top of the window.
#[gpui_kit::test]
fn asks_before_an_assistant_sends_or_deletes(cx: &mut TestAppContext) {
    use kastell_core::mcp::{Action, RequestStatus};
    use kastell_desktop::main_window::MCP_POLL;
    let Some((state, account)) = stalwart_account() else { return };
    let (window, main) = open_main_window_with(cx, state.clone());
    let ask = |action: Action| {
        let core = state.core.clone();
        let id = account.id;
        state.run(async move { core.confirm(id, action, std::time::Duration::from_secs(60)).await.unwrap() })
    };
    let banner_shows = |cx: &mut TestAppContext, count: usize| {
        cx.executor().allow_parking();
        for _ in 0..100 {
            cx.executor().advance_clock(MCP_POLL);
            cx.run_until_parked();
            if cx.update(|cx| main.read(cx).mcp_requests().len()) == count {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("expected {count} request(s)");
    };

    let send = ask(Action::Send {
        draft_id: "d".into(),
        to: vec!["ada@example.com".into()],
        subject: "Hallo".into(),
        text: Some("Anbei die Zahlen.\n".repeat(60)),
        attachments: vec!["zahlen.pdf".into()],
    });
    banner_shows(cx, 1);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let banner = window.find("mcp-request");
        assert_eq!(banner.role(), Some(Role::Alert));
        let expected = format!("Ein KI-Assistent möchte „Hallo“ an ada@example.com senden ({}).", account.email);
        assert_eq!(banner.label(), Some(expected.as_str()));
        // The whole text is there to read, but it does not push the rest of
        // the window away.
        let id = gpui_kit::SharedString::from(format!("mcp-request-text-{}", main.read(cx).mcp_requests()[0].id));
        let text = window.find(id);
        assert_eq!(text.label().map(|text| text.lines().count()), Some(60));
        assert!(text.bounds().size.height <= px(160.), "{:?}", text.bounds());
        assert!(window.find("mcp-approve").visible());
        assert_eq!(window.find("mcp-request-attachments").label(), Some("Angehängt: zahlen.pdf"));
        window.click("mcp-deny", cx);
    })
    .unwrap();
    assert_eq!(futures_block_on(send), RequestStatus::Denied);

    let delete = ask(Action::Delete { thread_id: "t".into(), mailbox_id: "a".into(), subject: "Alt".into() });
    banner_shows(cx, 1);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let expected = format!("Ein KI-Assistent möchte „Alt“ löschen ({}).", account.email);
        assert_eq!(window.find("mcp-request").label(), Some(expected.as_str()));
        window.click("mcp-approve", cx);
        window.render_frame(cx);
        assert!(window.try_find("mcp-request").is_none(), "the bar is gone");
    })
    .unwrap();
    assert_eq!(futures_block_on(delete), RequestStatus::Approved);

    // The requests of 0.8.1 read as sentences too.
    let cases = [
        (
            Action::AnswerInvitation { message_id: "m".into(), title: "Planung".into(), answer: "tentative".into() },
            "Ein KI-Assistent möchte die Einladung „Planung“ beantworten: vielleicht",
        ),
        (
            Action::SetVacation { enabled: false, subject: String::new() },
            "Ein KI-Assistent möchte die Abwesenheitsnotiz ausschalten",
        ),
        (
            Action::DeleteFiles { names: vec!["a.txt".into(), "Akte".into()] },
            "Ein KI-Assistent möchte a.txt, Akte aus deinen Dateien löschen",
        ),
    ];
    for (action, expected) in cases {
        let asked = ask(action);
        banner_shows(cx, 1);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let label = window.find("mcp-request").label().unwrap_or_default().to_owned();
            assert!(label.starts_with(expected), "{label}");
            window.click("mcp-deny", cx);
        })
        .unwrap();
        assert_eq!(futures_block_on(asked), RequestStatus::Denied);
    }
}
