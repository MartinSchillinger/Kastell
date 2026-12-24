//! Which rows of a list are chosen for an action on all of them.
//!
//! The mail list and the contact list share this, so that they answer to
//! clicks the same way: like the file list of Windows Explorer, except that
//! a plain click does not throw the choice away.

use gpui_kit::component::theme::Theme;
use gpui_kit::{App, Div, Modifiers, Rems, SharedString, Stateful, Styled, div, prelude::*};

use crate::text_size::sized;
use crate::theme;

/// The space at both ends of a row.
pub const ROW_PADDING: Rems = sized(16.);
/// The space between the checkbox or avatar of a row and its text.
pub const ROW_GAP: Rems = sized(12.);

/// The left end of a row, for the mouse only: a click there should count as
/// one on the row's checkbox, so that a near miss does not open the row. Add
/// it before the checkbox, to a row that is `relative()`.
pub fn check_area(row_id: &str, width: Rems) -> Stateful<Div> {
    div().id(SharedString::from(format!("check-area-{row_id}"))).absolute().left_0().top_0().bottom_0().w(width)
}

/// What the background of a row says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowMark {
    Plain,
    /// Chosen for an action on several rows.
    Checked,
    /// Its content is shown next to the list.
    Open,
}

impl RowMark {
    /// While rows are chosen, their number takes the place of the content of
    /// the open row. Its background would look as if it was chosen as well,
    /// so only its stripe stays.
    pub fn of(open: bool, id: &str, checked: &ListSelection) -> Self {
        match () {
            () if checked.contains(id) => Self::Checked,
            () if open && checked.is_empty() => Self::Open,
            () => Self::Plain,
        }
    }

    /// Marks a row that is `relative()`: with its background, and with a
    /// stripe if it is `open`.
    pub fn show<E: InteractiveElement + ParentElement + Styled>(self, row: E, open: bool, theme: &Theme) -> E {
        let row = match self {
            Self::Plain => row.hover(|row| row.bg(theme.list_hover)),
            Self::Checked => row.bg(theme.list_active),
            Self::Open => row.bg(theme::open_row(theme)),
        };
        row.children(
            open.then(|| {
                div().absolute().left_0().top_0().bottom_0().w(theme::OPEN_STRIPE).bg(theme.list_active_border)
            }),
        )
    }
}

/// A row of a list, in the order shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Tells the row apart from every other one.
    pub key: String,
    /// What is chosen with the row. Several rows share it when the list
    /// shows each message of a conversation on its own.
    pub id: String,
}

impl Row {
    /// A row that nothing shares its id with.
    pub fn of(id: String) -> Self {
        Self { key: id.clone(), id }
    }
}

/// Where a row was clicked, and with which keys held.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RowClick {
    /// On the checkbox (or beside it), not on the row.
    pub checkbox: bool,
    pub shift: bool,
    /// Ctrl, or Cmd on macOS.
    pub secondary: bool,
}

impl RowClick {
    pub fn row(modifiers: Modifiers, cx: &App) -> Self {
        Self { checkbox: false, shift: modifiers.shift, secondary: modifiers.secondary(cx) }
    }

    pub fn checkbox(modifiers: Modifiers, cx: &App) -> Self {
        Self { checkbox: true, ..Self::row(modifiers, cx) }
    }
}

/// The chosen rows of a list, in the order they were chosen.
#[derive(Debug, Clone, Default)]
pub struct ListSelection {
    ids: Vec<String>,
    /// The key of the row a Shift range starts at. Only set while anything
    /// is chosen; before that, a range starts at the open row.
    anchor: Option<String>,
}

impl ListSelection {
    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|chosen| chosen == id)
    }

    pub fn clear(&mut self) {
        self.ids.clear();
        self.anchor = None;
    }

    /// Takes out what `keep` refuses, such as deleted rows.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.ids.retain(|id| keep(id));
        if self.ids.is_empty() {
            self.anchor = None;
        }
    }

    pub fn select_all(&mut self, rows: &[Row]) {
        self.ids.clear();
        self.add(rows);
        self.anchor = rows.first().map(|row| row.key.clone());
    }

    /// Applies a click on the row `clicked`. `open` is the key of the row
    /// whose content is shown. Returns `true` if the click chooses nothing
    /// and should open the row instead.
    ///
    /// - Shift chooses the rows from the last chosen one to this one, and
    ///   nothing else; together with Ctrl it adds them.
    /// - Ctrl adds the row or takes it out. The open row joins a new choice.
    /// - The checkbox adds the row or takes it out, and so does a plain
    ///   click while anything is chosen: a click beside the checkbox must
    ///   not lose the choice.
    #[must_use]
    pub fn click(&mut self, clicked: &Row, click: RowClick, rows: &[Row], open: Option<&str>) -> bool {
        let position = |key: &str| rows.iter().position(|row| row.key == key);
        let open = open.and_then(position);
        if click.shift {
            let start = self.anchor.as_deref().and_then(position).or(open);
            if let (Some(start), Some(end)) = (start, position(&clicked.key)) {
                if !click.secondary {
                    self.ids.clear();
                }
                self.add(&rows[start.min(end)..=start.max(end)]);
                // The next range starts at the same row, so that Shift can
                // make this one longer or shorter.
                self.anchor = Some(rows[start].key.clone());
                return false;
            }
        } else if !click.secondary && !click.checkbox && self.ids.is_empty() {
            return true;
        }
        if click.secondary
            && !click.checkbox
            && self.ids.is_empty()
            && let Some(open) = open
            && rows[open].id != clicked.id
        {
            self.ids.push(rows[open].id.clone());
        }
        self.toggle(clicked);
        false
    }

    fn toggle(&mut self, row: &Row) {
        if self.contains(&row.id) {
            self.ids.retain(|id| *id != row.id);
        } else {
            self.ids.push(row.id.clone());
        }
        self.anchor = (!self.ids.is_empty()).then(|| row.key.clone());
    }

    fn add(&mut self, rows: &[Row]) {
        for row in rows {
            if !self.contains(&row.id) {
                self.ids.push(row.id.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: RowClick = RowClick { checkbox: false, shift: false, secondary: false };
    const CTRL: RowClick = RowClick { secondary: true, ..PLAIN };
    const SHIFT: RowClick = RowClick { shift: true, ..PLAIN };
    const CTRL_SHIFT: RowClick = RowClick { shift: true, ..CTRL };
    const CHECK: RowClick = RowClick { checkbox: true, ..PLAIN };
    const SHIFT_CHECK: RowClick = RowClick { shift: true, ..CHECK };

    #[test]
    fn only_one_background_says_what_an_action_works_on() {
        let mut checked = ListSelection::default();
        assert_eq!(RowMark::of(true, "a", &checked), RowMark::Open);
        assert_eq!(RowMark::of(false, "b", &checked), RowMark::Plain);
        checked.select_all(&[row("b")]);
        assert_eq!(RowMark::of(true, "a", &checked), RowMark::Plain, "open, but not chosen");
        assert_eq!(RowMark::of(false, "b", &checked), RowMark::Checked);
        assert_eq!(RowMark::of(true, "b", &checked), RowMark::Checked);
    }

    fn row(name: &str) -> Row {
        Row::of(name.into())
    }

    fn rows(names: &str) -> Vec<Row> {
        names.chars().map(|c| row(&c.to_string())).collect()
    }

    /// Clicks rows of the list `a` to `h` and returns what is chosen.
    fn clicks(open: Option<&str>, clicks: &[(&str, RowClick)]) -> String {
        let mut selection = ListSelection::default();
        for (name, click) in clicks {
            assert!(!selection.click(&row(name), *click, &rows("abcdefgh"), open), "{name} must not open");
        }
        selection.ids().concat()
    }

    #[test]
    fn shift_on_a_checkbox_chooses_everything_in_between() {
        assert_eq!(clicks(None, &[("b", CHECK), ("e", SHIFT_CHECK)]), "bcde");
        assert_eq!(clicks(None, &[("e", CHECK), ("b", SHIFT_CHECK)]), "bcde");
        assert_eq!(clicks(None, &[("b", CHECK), ("e", SHIFT)]), "bcde");
    }

    #[test]
    fn shift_moves_the_end_of_the_range_and_replaces_the_rest() {
        assert_eq!(clicks(None, &[("c", CHECK), ("f", SHIFT), ("d", SHIFT)]), "cd");
        assert_eq!(clicks(None, &[("c", CHECK), ("f", SHIFT), ("a", SHIFT)]), "abc");
        assert_eq!(clicks(None, &[("a", CHECK), ("d", CTRL), ("f", SHIFT)]), "def");
    }

    #[test]
    fn ctrl_and_shift_add_a_range() {
        assert_eq!(clicks(None, &[("a", CHECK), ("d", CTRL), ("f", CTRL_SHIFT)]), "adef");
    }

    #[test]
    fn a_range_starts_at_the_open_row() {
        assert_eq!(clicks(Some("b"), &[("d", SHIFT)]), "bcd");
        assert_eq!(clicks(Some("b"), &[("d", SHIFT_CHECK)]), "bcd");
        // Without a row to start from, only the clicked one is chosen.
        assert_eq!(clicks(None, &[("d", SHIFT)]), "d");
        assert_eq!(clicks(Some("gone"), &[("d", SHIFT)]), "d");
    }

    #[test]
    fn ctrl_takes_the_open_row_along_and_the_checkbox_does_not() {
        assert_eq!(clicks(Some("b"), &[("d", CTRL)]), "bd");
        assert_eq!(clicks(Some("b"), &[("b", CTRL)]), "b");
        assert_eq!(clicks(Some("gone"), &[("d", CTRL)]), "d");
        assert_eq!(clicks(Some("b"), &[("d", CHECK)]), "d");
    }

    #[test]
    fn a_plain_click_keeps_the_choice() {
        assert_eq!(clicks(None, &[("b", CHECK), ("d", PLAIN)]), "bd");
        assert_eq!(clicks(None, &[("b", CHECK), ("d", PLAIN), ("b", PLAIN)]), "d");
        // The clicked row is also where the next range starts.
        assert_eq!(clicks(None, &[("b", CHECK), ("d", PLAIN), ("f", SHIFT)]), "def");
    }

    #[test]
    fn a_plain_click_opens_when_nothing_is_chosen() {
        let list = rows("abc");
        let mut selection = ListSelection::default();
        assert!(selection.click(&row("a"), PLAIN, &list, None));
        assert!(selection.is_empty());

        // Taking out the last row ends the choice: the next click opens,
        // and a range starts at the open row again, not at the old one.
        assert!(!selection.click(&row("c"), CHECK, &list, None));
        assert!(!selection.click(&row("c"), PLAIN, &list, None));
        assert!(selection.click(&row("b"), PLAIN, &list, None));
        assert!(!selection.click(&row("a"), SHIFT, &list, Some("b")));
        assert_eq!(selection.ids().concat(), "ab");
    }

    #[test]
    fn a_range_reaches_rows_loaded_later() {
        let mut selection = ListSelection::default();
        assert!(!selection.click(&row("b"), CHECK, &rows("abc"), None));
        assert!(!selection.click(&row("e"), SHIFT_CHECK, &rows("nabcdef"), None));
        assert_eq!(selection.ids().concat(), "bcde");
    }

    #[test]
    fn a_range_follows_the_clicked_message_of_a_conversation() {
        // The first and the last message are of the same conversation.
        let list: Vec<Row> = [("1", "x"), ("2", "a"), ("3", "b"), ("4", "x")]
            .map(|(key, id)| Row { key: key.into(), id: id.into() })
            .into();
        let mut selection = ListSelection::default();
        assert!(!selection.click(&list[2], CHECK, &list, None));
        assert!(!selection.click(&list[3], SHIFT, &list, None));
        assert_eq!(selection.ids().concat(), "bx");
    }

    #[test]
    fn removed_rows_leave_the_choice() {
        let list = rows("abc");
        let mut selection = ListSelection::default();
        selection.select_all(&list);
        assert_eq!(selection.ids().concat(), "abc");
        selection.retain(|id| id == "c");
        assert_eq!(selection.ids().concat(), "c");
        selection.retain(|_| false);
        assert!(!selection.click(&row("c"), SHIFT, &list, None));
        assert_eq!(selection.ids().concat(), "c", "no range from a removed choice");
    }
}
