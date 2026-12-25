//! Putting the accounts in another order: dragging them in the sidebar or in
//! the settings menu, and the same from their context menu.

use std::cell::RefCell;
use std::rc::Rc;

use super::folder_moves::{EdgeScroll, RowPart, SidebarCard};
use super::*;
use gpui_kit::{Div, DragMoveEvent, px, rems};

/// An account dragged in one of the lists.
#[derive(Debug, Clone)]
pub(super) struct DraggedAccount {
    id: AccountId,
}

/// The account that is dragged now. All accounts are folded meanwhile.
struct Dragging {
    id: AccountId,
    /// Room above the folded accounts, so that the dragged one stays under
    /// the pointer although the folders above it are gone.
    above: Pixels,
    /// How high the list was. It keeps its height, or it would scroll away.
    height: Pixels,
}

/// The list of accounts as it was drawn last.
#[derive(Default)]
struct Drawn {
    /// Where each account begins and ends, before scrolling.
    accounts: Vec<(AccountId, Pixels, Pixels)>,
    /// The height of an account's own row.
    row: Pixels,
    /// Whether it was folded for a dragged account.
    folded: bool,
    /// The account that has to be on the screen once the list is unfolded.
    reveal: Option<AccountId>,
}

/// Where the dragged account would go now.
#[derive(Debug, PartialEq)]
struct AccountPlace {
    before: Option<AccountId>,
    /// The account next to that place, and on which side of it that is.
    beside: (AccountId, RowPart),
}

#[derive(Default)]
pub(super) struct AccountMoves {
    dragging: Option<Dragging>,
    /// How far down the window the pointer is, while it is over the list.
    pointer: Option<Pixels>,
    scrolling: EdgeScroll,
    drawn: Rc<RefCell<Drawn>>,
    /// Where the settings menu is scrolled to.
    pub(super) settings_scroll: ScrollHandle,
}

/// The row of an account, which can be dragged and has a context menu.
pub(super) trait MovableRow:
    StatefulInteractiveElement + ContextMenuExt + Styled + IntoElement + 'static
{
}

impl<T: StatefulInteractiveElement + ContextMenuExt + Styled + IntoElement + 'static> MovableRow for T {}

/// The place for `dragged` at the height `y` of a list. `None` where it is
/// already.
fn place_at(accounts: &[(AccountId, Pixels, Pixels)], dragged: AccountId, y: Pixels) -> Option<AccountPlace> {
    let from = accounts.iter().position(|(id, ..)| *id == dragged)?;
    let others: Vec<_> = accounts.iter().filter(|(id, ..)| *id != dragged).collect();
    let to = others.iter().take_while(|(_, top, bottom)| (*top + *bottom) / 2. < y).count();
    if to == from {
        return None;
    }
    let before = others.get(to).map(|(id, ..)| *id);
    let beside = match before {
        Some(id) => (id, RowPart::Above),
        None => (others.last()?.0, RowPart::Below),
    };
    Some(AccountPlace { before, beside })
}

/// In front of which account the context menu moves one up or down; the
/// inner `None` is the end of the list.
fn menu_places(ids: &[AccountId], id: AccountId) -> [Option<Option<AccountId>>; 2] {
    let Some(at) = ids.iter().position(|other| *other == id) else { return [None, None] };
    let up = at.checked_sub(1).map(|above| Some(ids[above]));
    let down = (at + 1 < ids.len()).then(|| ids.get(at + 2).copied());
    [up, down]
}

impl MainWindow {
    /// The accounts in the list on the screen: the settings menu, which has
    /// all, or the sidebar, which has those with mail.
    fn listed_accounts(&self) -> Vec<AccountId> {
        let all = self.settings_page.is_some();
        self.accounts.iter().filter(|e| all || e.account.has_mail()).map(|e| e.account.id).collect()
    }

    /// What scrolls the list on the screen.
    fn account_scroll(&self) -> &ScrollHandle {
        if self.settings_page.is_some() { &self.account_moves.settings_scroll } else { &self.folder_moves.scroll }
    }

    /// Whether an account is being dragged, so that all are shown folded.
    pub(super) fn is_dragging_account(&self, cx: &App) -> bool {
        cx.has_active_drag() && self.account_moves.dragging.is_some()
    }

    /// Whatever ended the drag, the next one starts afresh.
    pub(super) fn forget_ended_account_drag(&mut self, cx: &App) {
        if !cx.has_active_drag() {
            self.account_moves.dragging = None;
            self.account_moves.pointer = None;
            self.account_moves.scrolling.stop();
        }
    }

    /// The room to leave above the heading of the list, while the accounts
    /// are folded.
    pub(super) fn room_above_accounts(&self, cx: &App) -> Pixels {
        let dragging = self.account_moves.dragging.as_ref().filter(|_| self.is_dragging_account(cx));
        dragging.map_or(px(0.), |dragging| dragging.above)
    }

    /// The element for the list on the screen. It takes one child for each
    /// of [`Self::listed_accounts`], which starts with a row of height `row`.
    pub(super) fn account_list(&self, row: f32, cx: &App) -> Div {
        let folded = self.is_dragging_account(cx);
        let dragging = self.account_moves.dragging.as_ref().filter(|_| folded);
        let (ids, scroll) = (self.listed_accounts(), self.account_scroll().clone());
        let (drawn, row) = (self.account_moves.drawn.clone(), sized_px(row, cx));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .when_some(dragging, |el, dragging| el.min_h(dragging.height - dragging.above))
            .on_children_prepainted(move |bounds, window, cx| {
                let mut offset = scroll.offset();
                let mut drawn = drawn.borrow_mut();
                let places = bounds.iter().map(|b| (b.top() - offset.y, b.bottom() - offset.y));
                drawn.accounts = ids.iter().zip(places).map(|(id, (top, bottom))| (*id, top, bottom)).collect();
                drawn.row = row;
                drawn.folded = folded;
                if folded {
                    return;
                }
                let Some(reveal) = drawn.reveal.take() else { return };
                let Some((_, top, _)) = drawn.accounts.iter().find(|(id, ..)| *id == reveal) else { return };
                let view = scroll.bounds();
                let shown = (*top + offset.y).min(view.bottom() - row).max(view.top()) - *top;
                if shown != offset.y {
                    offset.y = shown;
                    scroll.set_offset(offset);
                    window.defer(cx, |window, _| window.refresh());
                }
            })
    }

    /// Lets the row of an account be dragged, and gives it the context menu
    /// that does the same.
    pub(super) fn movable_account(
        &self,
        row: impl MovableRow,
        account: &Account,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.listed_accounts().len() < 2 {
            return row.into_any_element();
        }
        let id = account.id;
        let name = SharedString::from(account.display_name.clone());
        let dragged = self.is_dragging_account(cx) && self.account_moves.dragging.as_ref().is_some_and(|d| d.id == id);
        let (taken, menu) = (cx.entity().downgrade(), cx.entity().downgrade());
        row.when(dragged, |el| el.opacity(0.4))
            .on_drag(DraggedAccount { id }, move |_, grabbed, _, cx| {
                taken.update(cx, |this, cx| this.take_account(id, cx)).ok();
                let name = name.clone();
                cx.new(|_| SidebarCard { icon: IconName::AtSign, name, grabbed })
            })
            .context_menu(move |popup, _, cx| account_menu(popup, &menu, id, cx))
            .into_any_element()
    }

    /// An account is dragged away from its place.
    fn take_account(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let dragging = {
            let drawn = self.account_moves.drawn.borrow();
            let Some(at) = drawn.accounts.iter().position(|(other, ..)| *other == id) else { return };
            let (first, last) = (drawn.accounts[0].1, drawn.accounts[drawn.accounts.len() - 1].2);
            let step = drawn.row + rems(0.25).to_pixels(cx.theme().font_size);
            #[allow(clippy::cast_precision_loss)]
            let folded = step * at as f32;
            Dragging { id, above: (drawn.accounts[at].1 - first - folded).max(px(0.)), height: last - first }
        };
        self.account_moves.dragging = Some(dragging);
        self.account_moves.pointer = None;
        cx.notify();
    }

    /// Follows a dragged account. Beside the list it has no place, and at
    /// the edges the list scrolls.
    pub(super) fn drag_account(&mut self, event: &DragMoveEvent<DraggedAccount>, cx: &mut Context<Self>) {
        let pointer = event.event.position;
        self.account_moves.pointer = event.bounds.contains(&pointer).then_some(pointer.y);
        let scroll = self.account_scroll().clone();
        self.account_moves.scrolling.follow(pointer, &scroll, |this| &mut this.account_moves.scrolling, |_| {}, cx);
        cx.notify();
    }

    fn account_place(&self) -> Option<AccountPlace> {
        let drawn = self.account_moves.drawn.borrow();
        let dragging = self.account_moves.dragging.as_ref().filter(|_| drawn.folded)?;
        let y = self.account_moves.pointer? - self.account_scroll().offset().y;
        place_at(&drawn.accounts, dragging.id, y)
    }

    /// The side of an account on which the dragged one would go.
    pub(super) fn account_drop_part(&self, id: AccountId, cx: &App) -> Option<RowPart> {
        let place = self.is_dragging_account(cx).then(|| self.account_place()).flatten()?;
        (place.beside.0 == id).then_some(place.beside.1)
    }

    /// The dragged account was let go.
    pub(super) fn drop_account(&mut self, dragged: &DraggedAccount, cx: &mut Context<Self>) {
        let place = self.account_place();
        self.account_moves.dragging = None;
        self.account_moves.drawn.borrow_mut().reveal = Some(dragged.id);
        if let Some(place) = place {
            self.move_account(dragged.id, place.before, cx);
        }
        cx.notify();
    }

    /// Puts an account in front of another one, or at the end. If that
    /// cannot be saved, it stays where it is and the user hears why.
    pub fn move_account(&mut self, id: AccountId, before: Option<AccountId>, cx: &mut Context<Self>) {
        if let Err(error) = cx.global::<AppState>().core.move_account(id, before) {
            toast::failed("account-move-failed", &error, cx);
            return;
        }
        let Some(from) = self.accounts.iter().position(|e| e.account.id == id) else { return };
        let entry = self.accounts.remove(from);
        let to = before.and_then(|before| self.accounts.iter().position(|e| e.account.id == before));
        self.accounts.insert(to.unwrap_or(self.accounts.len()), entry);
        self.account_moves.drawn.borrow_mut().reveal = Some(id);
        let ids: Vec<AccountId> = self.accounts.iter().map(|e| e.account.id).collect();
        if let Some(calendar) = &self.calendar {
            calendar.update(cx, |view, cx| view.order_accounts(&ids, cx));
        }
        let choices = self.contact_accounts();
        if let Some((contacts, _)) = &self.contacts {
            contacts.update(cx, |view, cx| view.set_accounts(choices, cx));
        }
        cx.notify();
    }
}

fn account_menu(
    menu: PopupMenu,
    view: &gpui_kit::WeakEntity<MainWindow>,
    id: AccountId,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let ids = view.upgrade().map(|view| view.read(cx).listed_accounts()).unwrap_or_default();
    let [up, down] = menu_places(&ids, id);
    let entries = [("folder-move-up", IconName::ArrowUp, up), ("folder-move-down", IconName::ArrowDown, down)];
    entries.into_iter().fold(menu.accessibility_label(t(cx, "account-menu")), |menu, (key, icon, place)| {
        let view = view.clone();
        menu.item(PopupMenuItem::new(t(cx, key)).icon(Icon::new(icon)).disabled(place.is_none()).on_click(
            move |_, _, cx| {
                let Some(before) = place else { return };
                view.update(cx, |this, cx| this.move_account(id, before, cx)).ok();
            },
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_account_goes_between_the_others() {
        let [a, b, c] = [AccountId::new(), AccountId::new(), AccountId::new()];
        let list = [(a, px(100.), px(130.)), (b, px(134.), px(164.)), (c, px(168.), px(198.))];
        let at = |dragged, y: f32| place_at(&list, dragged, px(y)).map(|p| (p.before, p.beside));
        assert_eq!(at(b, 0.), Some((Some(a), (a, RowPart::Above))), "above the list is the first place");
        assert_eq!(at(b, 114.), Some((Some(a), (a, RowPart::Above))));
        for y in [116., 150., 182.] {
            assert_eq!(at(b, y), None, "it is there already");
        }
        assert_eq!(at(b, 184.), Some((None, (c, RowPart::Below))));
        assert_eq!(at(a, 160.), Some((Some(c), (c, RowPart::Above))));
        assert_eq!(at(a, 900.), Some((None, (c, RowPart::Below))));
        assert_eq!(place_at(&list[..1], b, px(0.)), None, "it is gone meanwhile");
    }

    #[test]
    fn the_menu_moves_by_one_place() {
        let ids = [AccountId::new(), AccountId::new(), AccountId::new()];
        let [a, b, c] = ids;
        assert_eq!(menu_places(&ids, a), [None, Some(Some(c))]);
        assert_eq!(menu_places(&ids, b), [Some(Some(a)), Some(None)]);
        assert_eq!(menu_places(&ids, c), [Some(Some(b)), None]);
        assert_eq!(menu_places(&ids, AccountId::new()), [None, None]);
    }
}
