//! A recipient field (To, Cc or Bcc) of the compose pane.
//!
//! A finished address becomes a pill that can be removed as a whole. Its
//! color says whether the person is in the contacts. What is still being
//! typed, and whatever is no address, stays as text in the input after the
//! pills.
//!
//! The keyboard enters the pills from the empty input, with Backspace or the
//! left arrow, so that Tab goes from field to field and not through every
//! recipient. The up and down arrows choose among the suggested contacts,
//! and the focus stays in the input meanwhile.

use crate::access_keys::AccessKeys;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Backspace, Escape, Input, InputEvent, InputState, MoveDown, MoveLeft, MoveUp};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, IntoElement, KeyDownEvent, ParentElement, Render, Role, ScrollHandle, SharedString, Styled,
    Subscription, TestSupportExt, Window, div, prelude::*, px,
};
use kastell_core::compose::{last_address_start, parse_addresses, parse_valid_addresses, take_addresses};
use kastell_core::model::{Address, format_addresses};

use crate::a11y::Pressable;
use crate::i18n::{t, t_args};
use crate::state::AppState;
use crate::text_size::sized;
use crate::{theme, toast};

/// How many contacts are suggested while typing a recipient.
const SUGGESTIONS: usize = 6;

/// How long after leaving the field the typed address becomes a pill. A
/// click on a suggestion leaves the field too and has to land first.
pub const LEAVE_DELAY: Duration = Duration::from_millis(200);

/// The part of the text after the last separator, which the user is typing
/// now.
fn current_token(text: &str) -> &str {
    text[last_address_start(text)..].trim_start()
}

fn is_same(a: &Address, b: &Address) -> bool {
    a.email.eq_ignore_ascii_case(&b.email)
}

/// The recipients changed, or the text being typed did.
#[derive(Debug, Clone, Copy)]
pub struct RecipientsChanged;

struct Pill {
    address: Address,
    /// Whether the address is in the contacts. `None` when they could not be
    /// read.
    known: Option<bool>,
    focus: FocusHandle,
}

pub struct RecipientField {
    /// The element id of the input; pills and buttons derive theirs from it.
    id: &'static str,
    /// Translation key of the field's name.
    label: &'static str,
    pills: Vec<Pill>,
    input: Entity<InputState>,
    /// Contacts matching what is being typed.
    suggestions: Vec<Address>,
    /// The suggestion the arrow keys chose, until the text changes.
    chosen: Option<usize>,
    scroll: ScrollHandle,
    _subscription: Subscription,
}

impl EventEmitter<RecipientsChanged> for RecipientField {}

impl Focusable for RecipientField {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl RecipientField {
    pub fn new(id: &'static str, label: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&input, window, Self::on_input);
        Self {
            id,
            label,
            pills: Vec::new(),
            input,
            suggestions: Vec::new(),
            chosen: None,
            scroll: ScrollHandle::new(),
            _subscription: subscription,
        }
    }

    /// Everyone in the field, including a valid address that is not a pill
    /// yet.
    pub fn addresses(&self, cx: &App) -> Vec<Address> {
        let mut all: Vec<Address> = self.pills.iter().map(|pill| pill.address.clone()).collect();
        for typed in parse_valid_addresses(&self.input.read(cx).value()) {
            if !all.iter().any(|a| is_same(a, &typed)) {
                all.push(typed);
            }
        }
        all
    }

    /// What is typed in the field but is no address.
    pub fn invalid(&self, cx: &App) -> Vec<String> {
        parse_addresses(&self.input.read(cx).value()).err().unwrap_or_default()
    }

    /// The addresses shown as pills, and whether each is in the contacts.
    pub fn pills(&self) -> impl Iterator<Item = (&Address, Option<bool>)> {
        self.pills.iter().map(|pill| (&pill.address, pill.known))
    }

    /// Puts the recipients of a draft in front of what is there already.
    pub fn fill(&mut self, addresses: &[Address], cx: &mut Context<Self>) {
        let pills: Vec<Pill> = addresses.iter().map(|address| Self::pill(address.clone(), cx)).collect();
        self.pills.splice(0..0, pills);
        self.look_up(cx);
        cx.notify();
    }

    fn pill(address: Address, cx: &App) -> Pill {
        Pill { address, known: None, focus: cx.focus_handle().tab_stop(false) }
    }

    /// Adds pills, each address once.
    fn add(&mut self, addresses: Vec<Address>, cx: &mut Context<Self>) {
        for address in addresses {
            if !self.pills.iter().any(|pill| is_same(&pill.address, &address)) {
                self.pills.push(Self::pill(address, cx));
            }
        }
        self.look_up(cx);
        self.scroll.scroll_to_bottom();
    }

    /// Looks up which recipients are in the contacts.
    fn look_up(&mut self, cx: &mut Context<Self>) {
        let addresses: Vec<Address> = self.pills.iter().map(|pill| pill.address.clone()).collect();
        let found = cx.global::<AppState>().core.addresses_in_contacts(&addresses);
        let found = toast::stored(found, cx);
        for pill in &mut self.pills {
            pill.known = found.as_ref().map(|found| found.contains(&pill.address.email.to_lowercase()));
        }
    }

    fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// Turns finished addresses into pills, with `all` also the one after the
    /// last separator. Returns whether there were any.
    fn take(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (taken, rest) = take_addresses(&self.input.read(cx).value(), all);
        if taken.is_empty() {
            return false;
        }
        self.add(taken, cx);
        self.set_text(rest, window, cx);
        true
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(RecipientsChanged);
        cx.notify();
    }

    fn on_input(&mut self, _: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                self.take(false, window, cx);
                self.update_suggestions(cx);
                self.changed(cx);
            }
            InputEvent::PressEnter { .. } => self.enter(window, cx),
            InputEvent::Blur => {
                let timer = cx.background_executor().timer(LEAVE_DELAY);
                cx.spawn_in(window, async move |this, cx| {
                    timer.await;
                    this.update_in(cx, |this, window, cx| {
                        if this.input.focus_handle(cx).is_focused(window) {
                            return;
                        }
                        this.close_suggestions();
                        if this.take(true, window, cx) {
                            cx.emit(RecipientsChanged);
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            _ => {}
        }
    }

    /// The suggestion that Enter takes: the one the arrow keys chose, else
    /// the best one, unless the user typed another address in full.
    fn highlighted(&self, cx: &App) -> Option<usize> {
        if self.chosen.is_some() {
            return self.chosen;
        }
        let text = self.input.read(cx).value();
        let token = current_token(&text).trim().to_lowercase();
        let typed_in_full = !parse_valid_addresses(&token).is_empty();
        let emails = || self.suggestions.iter().map(|a| a.email.to_lowercase());
        emails()
            .position(|email| email == token)
            .or_else(|| emails().position(|email| typed_in_full && email.starts_with(&token)))
            .or((!typed_in_full && !self.suggestions.is_empty()).then_some(0))
    }

    /// Moves the highlight one suggestion on or back, from either end to the
    /// other. Returns whether there are any.
    fn choose_next(&mut self, back: bool, cx: &mut Context<Self>) -> bool {
        let Some(last) = self.suggestions.len().checked_sub(1) else { return false };
        self.chosen = Some(match (self.highlighted(cx), back) {
            (Some(0) | None, true) => last,
            (Some(index), true) => index - 1,
            (Some(index), false) if index < last => index + 1,
            (_, false) => 0,
        });
        cx.notify();
        true
    }

    fn close_suggestions(&mut self) {
        self.suggestions.clear();
        self.chosen = None;
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.highlighted(cx) {
            Some(index) => self.accept_suggestion(index, window, cx),
            None => {
                if self.take(true, window, cx) {
                    self.close_suggestions();
                    self.changed(cx);
                }
            }
        }
    }

    /// Looks up contacts for the address being typed.
    fn update_suggestions(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        let token = current_token(&text);
        self.chosen = None;
        self.suggestions = if token.chars().count() < 2 || token.contains('<') {
            Vec::new()
        } else {
            // Those in the field already are left out below.
            let limit = SUGGESTIONS + self.pills.len();
            let found = cx.global::<AppState>().core.suggest_recipients(token, limit);
            let mut found = toast::stored(found, cx).unwrap_or_default();
            found.retain(|a| !self.pills.iter().any(|pill| is_same(&pill.address, a)));
            found.truncate(SUGGESTIONS);
            found
        };
    }

    /// Puts a suggested address in place of what is being typed.
    fn accept_suggestion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(address) = self.suggestions.get(index).cloned() else { return };
        self.close_suggestions();
        let text = self.input.read(cx).value();
        let before = text[..last_address_start(&text)].to_owned();
        self.add(vec![address], cx);
        self.set_text(before, window, cx);
        window.focus(&self.focus_handle(cx), cx);
        self.changed(cx);
    }

    /// Takes a pasted list apart at once. Returns whether it did; otherwise
    /// the text is pasted as usual.
    fn paste(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(text) = item.text() else { return false };
        if !self.input.read(cx).value().is_empty() {
            return false;
        }
        let list = text.lines().collect::<Vec<_>>().join(", ");
        let (taken, rest) = take_addresses(&list, true);
        if taken.is_empty() {
            return false;
        }
        self.add(taken, cx);
        self.set_text(rest, window, cx);
        self.close_suggestions();
        self.changed(cx);
        true
    }

    fn remove(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.pills.len() {
            return;
        }
        self.pills.remove(index);
        // The next pill, so that several can go in a row, else the input.
        self.focus_pill(index, window, cx);
        self.changed(cx);
    }

    /// Turns a pill back into text, to correct it.
    fn edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.pills.len() {
            return;
        }
        let address = self.pills.remove(index).address;
        // They belong to the text before.
        self.close_suggestions();
        self.take(true, window, cx);
        let mut text = self.input.read(cx).value().trim_end_matches([',', ';', ' ']).to_owned();
        if !text.is_empty() {
            text.push_str(", ");
        }
        text.push_str(&format_addresses(std::slice::from_ref(&address)));
        self.set_text(text, window, cx);
        window.focus(&self.focus_handle(cx), cx);
        self.changed(cx);
    }

    /// Focuses a pill, or the input after the last one.
    fn focus_pill(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.pills.get(index).map_or_else(|| self.focus_handle(cx), |pill| pill.focus.clone());
        window.focus(&focus, cx);
        // The input comes right after the pills.
        self.scroll.scroll_to_item(index.min(self.pills.len()));
        cx.notify();
    }

    /// From the empty input to the last pill. Returns whether there is one.
    fn enter_pills(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(last) = self.pills.len().checked_sub(1) else { return false };
        if !self.input.read(cx).value().is_empty() {
            return false;
        }
        self.focus_pill(last, window, cx);
        true
    }

    fn on_pill_key(&mut self, index: usize, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "backspace" | "delete" => self.remove(index, window, cx),
            "left" => self.focus_pill(index.saturating_sub(1), window, cx),
            "right" => self.focus_pill(index + 1, window, cx),
            "home" => self.focus_pill(0, window, cx),
            "end" | "escape" => self.focus_pill(self.pills.len(), window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_pill(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Pill { address, known, focus } = &self.pills[index];
        let color = match known {
            Some(true) => theme.primary,
            Some(false) => theme.warning,
            None => theme.muted_foreground,
        };
        let full = format_addresses(std::slice::from_ref(address));
        let about = match known {
            Some(true) => t_args(cx, "compose-recipient-known", &[("name", &full)]),
            Some(false) => t_args(cx, "compose-recipient-unknown", &[("name", &full)]),
            None => SharedString::from(full.clone()),
        };
        let name = address.name.as_deref().map(str::trim).filter(|name| !name.is_empty());
        let remove = t_args(cx, "compose-remove-recipient", &[("name", &full)]);
        let tooltip = about.clone();
        div()
            .id(SharedString::from(format!("{}-pill-{index}", self.id)))
            .pressable(cx)
            .track_focus(focus)
            .role(Role::ListItem)
            .test_support()
            .aria_label(about)
            .flex()
            .items_center()
            .gap_0p5()
            .h(sized(22.))
            .max_w_full()
            .min_w_0()
            .pl_2()
            .pr_0p5()
            .rounded_full()
            .border_1()
            .border_color(color.opacity(0.55))
            .bg(color.opacity(0.18))
            .hover(|el| el.bg(color.opacity(0.28)))
            .text_sm()
            .text_color(theme.foreground)
            .child(div().min_w_0().truncate().child(name.unwrap_or(&address.email).to_owned()))
            .child(
                Button::new(SharedString::from(format!("{}-remove-{index}", self.id)))
                    .ghost()
                    .xsmall()
                    .rounded_full()
                    .tab_stop(false)
                    .icon(Icon::new(IconName::Close))
                    .accessibility_label(remove)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.remove(index, window, cx);
                        // With the mouse the next thing is to type.
                        window.focus(&this.focus_handle(cx), cx);
                    })),
            )
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_key_down(cx.listener(move |this, event, window, cx| this.on_pill_key(index, event, window, cx)))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                // Enter, Space or a double click.
                if event.is_keyboard() || event.click_count() == 2 {
                    this.edit(index, window, cx);
                }
            }))
            .into_any_element()
    }

    fn render_suggestions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.suggestions.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let highlighted = self.highlighted(cx);
        let rows = self.suggestions.iter().enumerate().map(|(index, address)| {
            let is_highlighted = highlighted == Some(index);
            let (text, muted) = if is_highlighted {
                (theme::open_row_text(&theme), theme::open_row_muted(&theme))
            } else {
                (theme.foreground, theme.muted_foreground)
            };
            let name = address.name.clone().unwrap_or_default();
            div()
                .id(SharedString::from(format!("suggestion-{index}")))
                .pressable(cx)
                // The arrow keys get here. Tab goes on to the next field.
                .tab_stop(false)
                .role(Role::ListItem)
                .test_support()
                .aria_selected(is_highlighted)
                .aria_label(SharedString::from(format_addresses(std::slice::from_ref(address))))
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded(theme.radius)
                .cursor_pointer()
                .text_color(text)
                .map(|el| {
                    if is_highlighted { el.bg(theme::open_row(&theme)) } else { el.hover(|el| el.bg(theme.list_hover)) }
                })
                .child(crate::main_window::avatar(
                    if name.is_empty() { &address.email } else { &name },
                    &address.email,
                    sized(24.),
                    cx,
                ))
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(name))
                .child(div().text_sm().text_color(muted).truncate().child(address.email.clone()))
                .on_click(cx.listener(move |this, _, window, cx| this.accept_suggestion(index, window, cx)))
                .access_number(format!("suggestion-{index}"))
        });
        Some(
            div()
                .id("suggestions")
                .role(Role::List)
                .test_support()
                .aria_label(t(cx, "compose-suggestions"))
                .flex()
                .flex_col()
                .p_1()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_md()
                .children(rows)
                .into_any_element(),
        )
    }
}

impl Render for RecipientField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = t(cx, self.label);
        let pills: Vec<AnyElement> = (0..self.pills.len()).map(|index| self.render_pill(index, cx)).collect();
        let suggestions = self.render_suggestions(cx);
        let this = cx.entity().downgrade();
        let theme = cx.theme();
        let focused = self.input.focus_handle(cx).is_focused(window);
        let input = Input::new(&self.input)
            .id(self.id)
            .aria_label(label.clone())
            .small()
            .appearance(false)
            .on_paste(move |item, window, cx| this.update(cx, |this, cx| this.paste(item, window, cx)).unwrap_or(false))
            .access_field(label.clone());
        // Next to the first row of pills.
        let name = div()
            .w(sized(80.))
            .h(sized(28.))
            .flex()
            .items_center()
            .flex_none()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(label.clone());
        let recipients = div()
            .id(SharedString::from(format!("{}-recipients", self.id)))
            .role(Role::List)
            .test_support()
            .aria_label(label)
            .flex_1()
            .min_w_0()
            .min_h(sized(28.))
            // A long list scrolls, so that the text below keeps its room.
            .max_h(sized(106.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_1()
            .py(px(2.))
            .rounded(theme.radius)
            .border_1()
            .border_color(if focused { theme.ring } else { theme.input })
            .bg(theme.input_background())
            .cursor_text()
            .on_click(cx.listener(|this, _, window, cx| window.focus(&this.focus_handle(cx), cx)))
            .capture_action(cx.listener(|this, _: &Backspace, window, cx| {
                if this.enter_pills(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveLeft, window, cx| {
                if this.enter_pills(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.choose_next(false, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.choose_next(true, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if !this.suggestions.is_empty() {
                    this.close_suggestions();
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .children(pills)
            .child(div().flex_1().min_w(sized(140.)).child(input));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().items_start().gap_2().child(name).child(recipients))
            .children(suggestions.map(|list| div().ml(sized(88.)).child(list)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_token_being_typed() {
        assert_eq!(current_token("eri"), "eri");
        assert_eq!(current_token("a@b.de, Eri"), "Eri");
        assert_eq!(current_token("a@b.de; "), "");
        assert_eq!(current_token("\"Tews, Elena\" <e@b.de>, Eri"), "Eri");
    }
}
