//! Tells the user about entries of the database that cannot be read and are
//! therefore missing on screen: what the server has too is on its way
//! again, the rest is still there but not shown.

use std::collections::BTreeSet;

use gpui_kit::{App, Context, Global, Task};
use kastell_core::store::DataKind;

use crate::i18n::{t, t_args};
use crate::main_window::MainWindow;
use crate::state::AppState;
use crate::toast;

/// What the user heard about already, also when the window was closed and
/// opened again meanwhile.
#[derive(Default)]
struct Reported(BTreeSet<DataKind>);

impl Global for Reported {}

/// Reports what is found, for as long as the window is there.
pub fn watch(cx: &mut Context<MainWindow>) -> Task<()> {
    let mut found = cx.global::<AppState>().core.unreadable();
    cx.spawn(async move |_, cx| {
        loop {
            let kinds = found.borrow_and_update().clone();
            cx.update(|cx| report(&kinds, cx));
            if found.changed().await.is_err() {
                return;
            }
        }
    })
}

fn report(kinds: &BTreeSet<DataKind>, cx: &mut App) {
    let reported = &mut cx.default_global::<Reported>().0;
    let new: Vec<DataKind> = kinds.iter().copied().filter(|kind| reported.insert(*kind)).collect();
    let (on_server, only_here): (Vec<_>, Vec<_>) = new.into_iter().partition(|kind| kind.is_on_server());
    for (key, kinds) in [("unreadable-on-server", on_server), ("unreadable-only-here", only_here)] {
        if !kinds.is_empty() {
            let names: Vec<String> = kinds.into_iter().map(|kind| t(cx, label_key(kind)).to_string()).collect();
            toast::notice(t_args(cx, key, &[("names", &names.join(", "))]), cx);
        }
    }
}

fn label_key(kind: DataKind) -> &'static str {
    match kind {
        DataKind::Accounts => "data-accounts",
        DataKind::Drafts => "data-drafts",
        DataKind::Requests => "data-requests",
        DataKind::Certificates => "data-certificates",
        DataKind::Folders => "data-folders",
        DataKind::Messages => "data-messages",
        DataKind::Contacts => "data-contacts",
        DataKind::Calendars => "data-calendars",
        DataKind::Files => "data-files",
        DataKind::Snoozed => "data-snoozed",
    }
}
