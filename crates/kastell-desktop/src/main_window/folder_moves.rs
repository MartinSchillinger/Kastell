//! Moving folders in the sidebar: dragging them to another place or into
//! another folder, and the same from the context menu.

use kastell_core::model::{MailboxPlace, MailboxSpot, RenamedMailboxes, check_place, mailbox_tree, place_mailbox};
use kastell_core::service::ChangedMailboxes;
use kastell_core::{Error, NotAllowed};
use std::collections::HashSet;

use super::*;
use crate::state::CoreTask;
use gpui_kit::px;

/// How long a dragged folder has to stay on another one until that opens.
pub const OPEN_AFTER: Duration = Duration::from_millis(600);

/// How close to the edge of the sidebar a dragged folder makes it scroll.
const SCROLL_EDGE: Pixels = px(28.);
/// How often and how far it scrolls then.
const SCROLL_EVERY: Duration = Duration::from_millis(16);
const SCROLL_STEP: Pixels = px(7.);

/// A folder dragged in the sidebar.
#[derive(Debug, Clone)]
pub struct DraggedFolder {
    pub account: AccountId,
    pub id: String,
    pub name: SharedString,
}

/// The small card that follows the pointer. It stays below and to the right
/// of it, so that the rows under the pointer can be read.
pub(super) struct SidebarCard {
    pub icon: IconName,
    pub name: SharedString,
    /// Where on its row the folder or account was picked up.
    pub grabbed: gpui_kit::Point<Pixels>,
}

impl Render for SidebarCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().pl(self.grabbed.x + px(14.)).pt(self.grabbed.y + px(14.)).child(crate::mail_view::drag_card(
            self.icon,
            self.name.clone(),
            cx,
        ))
    }
}

/// The part of a folder's row the pointer is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RowPart {
    Above,
    Middle,
    Below,
}

/// A place for a dragged folder, and the part of the row that stands for it.
type DropPlace = (RowPart, MailboxPlace);

/// Where a dragged folder would go now, and how the sidebar shows it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FolderTarget {
    account: AccountId,
    /// The row the pointer is on; `None` below the last one.
    row: Option<String>,
    /// `None` where the folder cannot go.
    drop: Option<DropPlace>,
    /// How far the sidebar was scrolled then. Once it scrolls on, another
    /// row is under the pointer.
    scrolled: Pixels,
}

/// A folder on its way to another place.
#[derive(Debug, Clone)]
pub(super) struct FolderMove {
    account: AccountId,
    id: String,
    place: MailboxPlace,
}

/// How many changes to folders are being carried out.
#[derive(Default)]
struct Working(tokio::sync::watch::Sender<usize>);

impl gpui_kit::Global for Working {}

/// Quitting waits until this is dropped.
pub(super) struct WorkingGuard(tokio::sync::watch::Sender<usize>);

impl WorkingGuard {
    pub(super) fn new(cx: &mut App) -> Self {
        let working = cx.default_global::<Working>().0.clone();
        working.send_modify(|working| *working += 1);
        Self(working)
    }
}

impl Drop for WorkingGuard {
    fn drop(&mut self) {
        self.0.send_modify(|working| *working -= 1);
    }
}

/// Whether folders are still being moved or renamed.
pub fn is_working(cx: &App) -> bool {
    cx.try_global::<Working>().is_some_and(|working| *working.0.borrow() > 0)
}

/// Waits until every folder is moved.
pub fn finished(cx: &gpui_kit::AsyncApp) -> impl Future<Output = ()> + use<> {
    let mut working = cx.update(|cx| cx.default_global::<Working>().0.subscribe());
    async move {
        // An error means that Kastell is ending anyway.
        let _ = working.wait_for(|working| *working == 0).await;
    }
}

/// What is going on with folders that are dragged or on their way.
#[derive(Default)]
pub(super) struct FolderMoves {
    target: Option<FolderTarget>,
    /// The folder that opens if the pointer stays on it.
    opening: Option<(AccountId, String, Task<()>)>,
    scrolling: EdgeScroll,
    pub(super) scroll: ScrollHandle,
    /// The moves that are not done yet, in their order. The first one of
    /// each account is running. The sidebar shows them as done already.
    pending: Vec<FolderMove>,
}

/// Scrolls a list by itself while something is dragged at its edges.
#[derive(Default)]
pub(super) struct EdgeScroll(Option<(bool, Task<()>)>);

impl EdgeScroll {
    pub(super) fn stop(&mut self) {
        self.0 = None;
    }

    /// Follows the pointer over the list that `scroll` belongs to. `of`
    /// finds this again, and `scrolled` runs after every step.
    pub(super) fn follow(
        &mut self,
        pointer: gpui_kit::Point<Pixels>,
        scroll: &ScrollHandle,
        of: fn(&mut MainWindow) -> &mut Self,
        scrolled: fn(&mut MainWindow),
        cx: &mut Context<MainWindow>,
    ) {
        let view = scroll.bounds();
        let up = pointer.y < view.top() + SCROLL_EDGE;
        if !view.contains(&pointer) || !up && pointer.y < view.bottom() - SCROLL_EDGE {
            self.stop();
            return;
        }
        if self.0.as_ref().is_some_and(|(before, _)| *before == up) {
            return;
        }
        let scroll = scroll.clone();
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SCROLL_EVERY).await;
                let goes_on = this.update(cx, |this, cx| {
                    let mut offset = scroll.offset();
                    let before = offset.y;
                    let step = if up { SCROLL_STEP } else { -SCROLL_STEP };
                    offset.y = (offset.y + step).clamp(-scroll.max_offset().y, px(0.));
                    if !cx.has_active_drag() || offset.y == before {
                        of(this).stop();
                        return false;
                    }
                    scroll.set_offset(offset);
                    scrolled(this);
                    cx.notify();
                    true
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        });
        self.0 = Some((up, task));
    }
}

/// The place next to a folder, above or below its row.
fn place_beside(mailboxes: &[Mailbox], dragged: &str, row: &str, part: RowPart, open: bool) -> Option<MailboxPlace> {
    let beside = |parent: Option<&str>| -> Vec<&Mailbox> {
        kastell_core::model::mailbox_children(mailboxes, parent).into_iter().filter(|m| m.id != dragged).collect()
    };
    let before = |next: Option<&&Mailbox>| next.map_or(MailboxSpot::Last, |m| MailboxSpot::Before(m.id.clone()));
    // Below a folder that shows its subfolders is the first place in it.
    if part == RowPart::Below && open && row != dragged {
        return Some(MailboxPlace { parent: Some(row.to_owned()), spot: before(beside(Some(row)).first()) });
    }
    let mailbox = mailboxes.iter().find(|m| m.id == row)?;
    let parent = mailbox.parent_id.clone().filter(|parent| mailboxes.iter().any(|m| m.id == *parent));
    let siblings = beside(parent.as_deref());
    // On its own row the folder stays where it is.
    let at = siblings.iter().position(|m| m.id == row)?;
    let spot = if part == RowPart::Above { before(siblings.get(at)) } else { before(siblings.get(at + 1)) };
    Some(MailboxPlace { parent, spot })
}

/// Where a folder goes when it is dropped at `height` (0 to 1) of a row.
/// The middle puts it into the folder, the edges next to it. Where it cannot
/// go into the folder, the edges meet in the middle.
fn place_on_row(mailboxes: &[Mailbox], dragged: &str, row: &str, height: f32, open: bool) -> Option<DropPlace> {
    let inside = MailboxPlace::inside(Some(row));
    let fits = match check_place(mailboxes, dragged, &inside) {
        // Worth trying: the user hears what is in the way.
        Ok(()) | Err(Error::NotAllowed(NotAllowed::FolderNameTaken)) => true,
        Err(_) => false,
    };
    let part = match height {
        h if fits && (0.25..0.75).contains(&h) => return Some((RowPart::Middle, inside)),
        h if h < 0.5 => RowPart::Above,
        _ => RowPart::Below,
    };
    let place = place_beside(mailboxes, dragged, row, part, open)?;
    check_place(mailboxes, dragged, &place).is_ok().then_some((part, place))
}

/// Where the context menu can move a folder.
pub(super) struct MenuPlaces {
    pub up: Option<MailboxPlace>,
    pub down: Option<MailboxPlace>,
    pub top: Option<MailboxPlace>,
    /// Other folders with their names, those above them included.
    pub into: Vec<(SharedString, Option<MailboxRole>, MailboxPlace)>,
}

/// `name` says what a folder is called in the interface. Up and down pass
/// the `hidden` folders, since a step among them would not be seen.
fn menu_places(
    mailboxes: &[Mailbox],
    id: &str,
    hidden: &HashSet<String>,
    name: impl Fn(&Mailbox) -> SharedString,
) -> MenuPlaces {
    let mut places = MenuPlaces { up: None, down: None, top: None, into: Vec::new() };
    let Some(mailbox) = mailboxes.iter().find(|m| m.id == id) else { return places };
    let parent = mailbox.parent_id.as_deref().filter(|parent| mailboxes.iter().any(|m| m.id == *parent));
    let siblings = kastell_core::model::mailbox_children(mailboxes, parent);
    let place = siblings.iter().position(|m| m.id == id).filter(|_| !hidden.contains(id));
    if let Some(at) = place {
        let seen = |at: &usize| !hidden.contains(&siblings[*at].id);
        let before = |m: &&Mailbox| MailboxSpot::Before(m.id.clone());
        let to = |spot| MailboxPlace { parent: parent.map(str::to_owned), spot };
        places.up = (0..at).rfind(seen).map(|above| to(before(&siblings[above])));
        places.down = (at + 1..siblings.len())
            .find(seen)
            .map(|below| to(siblings.get(below + 1).map_or(MailboxSpot::Last, before)));
    }
    let allowed = |place: &MailboxPlace| check_place(mailboxes, id, place).is_ok();
    places.top = parent.map(|_| MailboxPlace::inside(None)).filter(allowed);
    let mut path: Vec<SharedString> = Vec::new();
    for (target, depth) in mailbox_tree(mailboxes) {
        path.truncate(depth);
        path.push(name(target));
        let place = MailboxPlace::inside(Some(&target.id));
        if Some(target.id.as_str()) != parent && allowed(&place) {
            places.into.push((path.join(" / ").into(), target.role, place));
        }
    }
    places
}

impl MainWindow {
    /// The folders of an account as the sidebar shows them: with the moves
    /// that are still on their way to the server.
    pub fn shown_mailboxes(&self, entry: &AccountEntry) -> Vec<Mailbox> {
        let mut mailboxes = entry.mailboxes.clone();
        for change in self.folder_moves.pending.iter().filter(|m| m.account == entry.account.id) {
            place_mailbox(&mut mailboxes, &change.id, &change.place);
        }
        mailboxes
    }

    pub(super) fn menu_places(&self, account: AccountId, id: &str, cx: &App) -> Option<MenuPlaces> {
        let entry = self.accounts.iter().find(|e| e.account.id == account)?;
        let mailboxes = self.shown_mailboxes(entry);
        let hidden = sidebar_settings(cx).hidden_among(account, &mailboxes);
        Some(menu_places(&mailboxes, id, &hidden, |mailbox| folder_name(mailbox, &mailboxes, cx)))
    }

    /// Follows a dragged folder over a row of the sidebar.
    pub(super) fn drag_folder_over_row(
        &mut self,
        event: &gpui_kit::DragMoveEvent<DraggedFolder>,
        account: AccountId,
        row: &str,
        cx: &mut Context<Self>,
    ) {
        let pointer = event.event.position;
        // Rows that are scrolled away still have a place on the screen.
        if !event.bounds.contains(&pointer) || !self.folder_moves.scroll.bounds().contains(&pointer) {
            return;
        }
        let dragged = event.drag(cx).clone();
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account) else { return };
        let mailboxes = self.shown_mailboxes(entry);
        let hidden = sidebar_settings(cx).hidden_among(account, &mailboxes);
        let has_children = mailboxes.iter().any(|m| m.parent_id.as_deref() == Some(row) && !hidden.contains(&m.id));
        let open = has_children && sidebar_settings(cx).is_expanded(account, row);
        let height = (pointer.y - event.bounds.top()) / event.bounds.size.height;
        let drop =
            (dragged.account == account).then(|| place_on_row(&mailboxes, &dragged.id, row, height, open)).flatten();
        self.set_folder_target(Some((account, Some(row.to_owned()), drop)), cx);

        let opens = dragged.account == account && has_children && !open && dragged.id != row;
        if !opens {
            self.folder_moves.opening = None;
        } else if self.folder_moves.opening.as_ref().is_none_or(|(a, id, _)| (*a, id.as_str()) != (account, row)) {
            let id = row.to_owned();
            let timer = cx.background_executor().timer(OPEN_AFTER);
            let task = cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| {
                    if cx.has_active_drag() && !sidebar_settings(cx).is_expanded(account, &id) {
                        this.toggle_folder_expanded(account, &id, cx);
                    }
                    this.folder_moves.opening = None;
                })
                .ok();
            });
            self.folder_moves.opening = Some((account, row.to_owned(), task));
        }
    }

    /// Follows a dragged folder over the strip below an account's folders,
    /// which is the last place at the top.
    pub(super) fn drag_folder_over_end(
        &mut self,
        event: &gpui_kit::DragMoveEvent<DraggedFolder>,
        account: AccountId,
        cx: &mut Context<Self>,
    ) {
        if !event.bounds.contains(&event.event.position) || event.drag(cx).account != account {
            return;
        }
        let dragged = event.drag(cx).id.clone();
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account) else { return };
        let place = MailboxPlace { parent: None, spot: MailboxSpot::Last };
        let allowed = check_place(&self.shown_mailboxes(entry), &dragged, &place).is_ok();
        self.folder_moves.opening = None;
        self.set_folder_target(Some((account, None, allowed.then_some((RowPart::Above, place)))), cx);
    }

    /// Follows a dragged folder anywhere: outside the folders it has no
    /// target, and at the edges of the sidebar the folders scroll.
    pub(super) fn drag_folder(&mut self, event: &gpui_kit::DragMoveEvent<DraggedFolder>, cx: &mut Context<Self>) {
        let pointer = event.event.position;
        if !event.bounds.contains(&pointer) {
            self.folder_moves.opening = None;
            self.folder_moves.scrolling.stop();
            self.set_folder_target(None, cx);
            return;
        }
        let scroll = self.folder_moves.scroll.clone();
        self.folder_moves.scrolling.follow(
            pointer,
            &scroll,
            |this| &mut this.folder_moves.scrolling,
            |this| this.folder_moves.opening = None,
            cx,
        );
    }

    fn set_folder_target(
        &mut self,
        target: Option<(AccountId, Option<String>, Option<DropPlace>)>,
        cx: &mut Context<Self>,
    ) {
        let scrolled = self.folder_moves.scroll.offset().y;
        let target = target.map(|(account, row, drop)| FolderTarget { account, row, drop, scrolled });
        if self.folder_moves.target != target {
            self.folder_moves.target = target;
            cx.notify();
        }
    }

    /// Where the dragged folder would go now.
    fn folder_target(&self, cx: &App) -> Option<&FolderTarget> {
        let target = self.folder_moves.target.as_ref()?;
        (cx.has_active_drag() && target.scrolled == self.folder_moves.scroll.offset().y).then_some(target)
    }

    /// How a row (`None`: the strip below the last one) shows that the
    /// dragged folder would go there.
    pub(super) fn drop_part(&self, account: AccountId, row: Option<&str>, cx: &App) -> Option<RowPart> {
        let target = self.folder_target(cx).filter(|t| t.account == account && t.row.as_deref() == row)?;
        target.drop.as_ref().map(|(part, _)| *part)
    }

    /// Whether a folder is being dragged over the account's folders.
    pub(super) fn is_folder_over(&self, account: AccountId, cx: &App) -> bool {
        cx.has_active_drag() && self.folder_moves.target.as_ref().is_some_and(|t| t.account == account)
    }

    /// The dragged folder was let go.
    pub(super) fn drop_folder(&mut self, dragged: &DraggedFolder, cx: &mut Context<Self>) {
        let scrolled = self.folder_moves.scroll.offset().y;
        let target = self.folder_moves.target.take().filter(|t| t.account == dragged.account && t.scrolled == scrolled);
        self.folder_moves.opening = None;
        self.folder_moves.scrolling.stop();
        if let Some((_, place)) = target.and_then(|t| t.drop) {
            self.move_folder(dragged.account, dragged.id.clone(), place, cx);
        }
        cx.notify();
    }

    /// Moves a folder. The sidebar shows it there at once; if that fails,
    /// it goes back and the user hears why.
    pub fn move_folder(&mut self, account: AccountId, id: String, place: MailboxPlace, cx: &mut Context<Self>) {
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account) else { return };
        let before = self.shown_mailboxes(entry);
        if let Err(error) = check_place(&before, &id, &place) {
            toast::failed("folder-move-failed", &error, cx);
            return;
        }
        let mut after = before.clone();
        place_mailbox(&mut after, &id, &place);
        if before == after {
            return;
        }
        let waits = self.folder_moves.pending.iter().any(|m| m.account == account);
        self.folder_moves.pending.push(FolderMove { account, id, place });
        if !waits {
            self.run_folder_move(account, cx);
        }
        cx.notify();
    }

    /// Starts the next move of an account.
    fn run_folder_move(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let Some(next) = self.folder_moves.pending.iter().find(|m| m.account == id).cloned() else { return };
        let Some(account) = self.account(id) else {
            // The account was removed meanwhile.
            self.folder_moves.pending.retain(|m| m.account != id);
            return;
        };
        let working = WorkingGuard::new(cx);
        cx.core_task(
            move |core| async move { core.move_mailbox(&account, &next.id, &next.place).await },
            move |this, result, cx| {
                // Until the next move and the filter rules have theirs.
                let _working = working;
                if let Some(done) = this.folder_moves.pending.iter().position(|m| m.account == id) {
                    this.folder_moves.pending.remove(done);
                }
                match result {
                    Ok(changed) => this.folders_changed(id, changed, cx),
                    Err(error) => {
                        toast::failed("folder-move-failed", &error, cx);
                        // The folders may look different on the server.
                        this.request_sync(id, SyncPart::Mail, cx);
                    }
                }
                this.run_folder_move(id, cx);
                cx.notify();
            },
        );
    }

    /// Shows the folders of an account after one was moved or renamed.
    /// Where that gave folders new ids, everything that knows them by the
    /// old ones follows.
    pub(super) fn folders_changed(&mut self, id: AccountId, changed: ChangedMailboxes, cx: &mut Context<Self>) {
        let ChangedMailboxes { mailboxes, ids } = changed;
        if !ids.is_empty() {
            self.follow_folder_ids(id, &ids, cx);
        }
        self.mailboxes_changed(id, mailboxes, cx);
        self.request_sync(id, SyncPart::Mail, cx);
    }

    fn follow_folder_ids(&mut self, id: AccountId, ids: &RenamedMailboxes, cx: &mut Context<Self>) {
        update_sidebar_settings(cx, |settings| settings.rename_folders(id, ids));
        let follow = |folder: &mut String| {
            if let Some(new) = ids.get(folder) {
                folder.clone_from(new);
            }
        };
        for change in self.folder_moves.pending.iter_mut().filter(|m| m.account == id) {
            follow(&mut change.id);
            change.place.parent.iter_mut().for_each(follow);
            if let MailboxSpot::Before(next) = &mut change.place.spot {
                follow(next);
            }
        }
        if let Some((selected, mailbox)) = &mut self.selected
            && *selected == id
        {
            follow(mailbox);
        }
        if let Some((view, _)) = &self.mail_view
            && view.read(cx).account().id == id
        {
            view.update(cx, |view, cx| view.follow_mailbox(ids, cx));
        }
        self.follow_deleted(id, ids);
        let Some(account) = self.account(id) else { return };
        let ids = ids.clone();
        let working = WorkingGuard::new(cx);
        cx.core_try(
            move |core| async move { core.follow_in_filters(&account, &ids).await },
            "folder-rules-failed",
            move |_, (), _| drop(working),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders() -> Vec<Mailbox> {
        let list = serde_json::json!([
            {"id": "i", "name": "Inbox", "role": "inbox"},
            {"id": "t", "name": "Trash", "role": "trash"},
            {"id": "a", "name": "Alpha"},
            {"id": "b", "name": "Beta", "parentId": "a"},
            {"id": "c", "name": "Clients", "parentId": "a"},
            {"id": "z", "name": "Zeta"},
        ]);
        serde_json::from_value(list).unwrap()
    }

    fn at(parent: Option<&str>, before: Option<&str>) -> MailboxPlace {
        let spot = before.map_or(MailboxSpot::Last, |id| MailboxSpot::Before(id.into()));
        MailboxPlace { parent: parent.map(Into::into), spot }
    }

    #[test]
    fn a_row_has_a_place_above_in_and_below() {
        let list = folders();
        let on = |dragged: &str, row: &str, height: f32, open: bool| place_on_row(&list, dragged, row, height, open);
        assert_eq!(on("z", "a", 0.1, false), Some((RowPart::Above, at(None, Some("a")))));
        assert_eq!(on("z", "a", 0.5, false), Some((RowPart::Middle, MailboxPlace::inside(Some("a")))));
        assert_eq!(on("b", "a", 0.9, false), Some((RowPart::Below, at(None, Some("z")))));
        assert_eq!(on("z", "a", 0.9, false), Some((RowPart::Below, at(None, None))), "it does not count itself");
        assert_eq!(on("z", "a", 0.9, true), Some((RowPart::Below, at(Some("a"), Some("b")))), "first in the open one");
        assert_eq!(on("b", "c", 0.9, false), Some((RowPart::Below, at(Some("a"), None))));
        // Nothing goes into the trash, so its row has only two halves.
        assert_eq!(on("z", "t", 0.4, false), Some((RowPart::Above, at(None, Some("t")))));
        assert_eq!(on("z", "t", 0.6, false), Some((RowPart::Below, at(None, Some("a")))));
        // Not into itself, and system folders only next to their own kind.
        assert_eq!(on("a", "b", 0.5, false), None);
        assert_eq!(on("a", "a", 0.5, true), None);
        assert_eq!(on("i", "b", 0.5, false), None);
        assert_eq!(on("i", "z", 0.5, false), Some((RowPart::Below, at(None, None))));
    }

    #[test]
    fn the_menu_offers_only_places_that_work() {
        let list = folders();
        let names = |places: &MenuPlaces| places.into.iter().map(|(name, ..)| name.to_string()).collect::<Vec<_>>();
        let none = HashSet::new();
        let menu_places = |id| menu_places(&list, id, &none, |mailbox| mailbox.name.clone().into());
        let places = menu_places("z");
        assert_eq!(
            (places.up.clone(), places.down.clone(), places.top.clone()),
            (Some(at(None, Some("a"))), None, None)
        );
        assert_eq!(names(&places), ["Inbox", "Alpha", "Alpha / Beta", "Alpha / Clients"]);
        let places = menu_places("b");
        assert_eq!((places.up.clone(), places.down.clone()), (None, Some(at(Some("a"), None))));
        assert_eq!(places.top, Some(MailboxPlace::inside(None)));
        assert_eq!(names(&places), ["Inbox", "Alpha / Clients", "Zeta"], "not where it is already");
        let places = menu_places("i");
        assert!(places.up.is_none() && places.down == Some(at(None, Some("a"))) && places.into.is_empty());
    }

    #[test]
    fn up_and_down_pass_hidden_folders() {
        let list = folders();
        let hidden = HashSet::from(["t".to_owned(), "z".to_owned()]);
        let menu_places = |id| menu_places(&list, id, &hidden, |mailbox| mailbox.name.clone().into());
        let places = menu_places("a");
        assert_eq!((places.up, places.down), (Some(at(None, Some("i"))), None));
        assert_eq!(menu_places("i").down, Some(at(None, Some("z"))), "below the next one that shows");
        let places = menu_places("z");
        assert!(places.up.is_none() && places.down.is_none() && !places.into.is_empty());
    }
}
