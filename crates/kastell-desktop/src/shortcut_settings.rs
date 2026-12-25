//! The user's own keyboard shortcuts, and the settings page to change them.
//!
//! Only what the user changed is saved, so a new version can bring other
//! defaults. A shortcut belongs to one command: what the user gave to one is
//! no longer a default of another.

use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    AnyElement, App, Context, Div, EventEmitter, FocusHandle, Global, IntoElement, Keystroke, NoAction,
    OperatingSystem, ParentElement, Render, Role, SharedString, Styled, Subscription, TestSupportExt, Window, div,
    prelude::*,
};
use serde_json::{Map, Value};

use crate::access_keys::AccessKeys as _;
use crate::account_settings::{settings_card, settings_page};
use crate::commands::{self, COMMANDS, CommandInfo, Group};
use crate::i18n::{t, t_args};
use crate::page_scroll::{FocusArea, PageScroll};
use crate::settings_change::track;
use crate::settings_file::{self, Section, Setting};

const OS: OperatingSystem = if cfg!(target_os = "macos") {
    OperatingSystem::Mac
} else if cfg!(target_os = "windows") {
    OperatingSystem::Windows
} else {
    OperatingSystem::Linux
};

/// The shortcuts the user chose, by the id of the command.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShortcutSettings {
    /// As in the file, with commands that only a newer Kastell knows.
    chosen: Map<String, Value>,
}

impl Global for ShortcutSettings {}

impl Setting for ShortcutSettings {
    const SECTION: &'static str = "shortcuts";

    fn read(section: &Section) -> Self {
        Self { chosen: section.map("keys").cloned().unwrap_or_default() }
    }

    fn write(&self, section: &mut Section) {
        section.set("keys", self.chosen.clone());
    }
}

/// A shortcut in the one spelling it is saved and compared in; `None` if it
/// is none, or would get in the way of typing.
fn spelled(keys: &str) -> Option<String> {
    let keystroke = Keystroke::parse_with_os(keys, OS).ok()?;
    // With a space it would be several keys, one after the other.
    (is_usable(&keystroke) && !keys.contains(char::is_whitespace)).then(|| keystroke.unparse(OS))
}

fn defaults(command: &CommandInfo) -> Vec<String> {
    command.keys.iter().filter_map(|keys| spelled(keys)).collect()
}

impl ShortcutSettings {
    /// What the user chose for a command, if they did.
    fn chosen(&self, command: &CommandInfo) -> Option<Vec<String>> {
        let keys = self.chosen.get(command.id)?.as_array()?;
        Some(keys.iter().filter_map(Value::as_str).filter_map(spelled).collect())
    }

    fn choose(&mut self, command: &CommandInfo, keys: Vec<String>) {
        if keys == defaults(command) {
            self.chosen.remove(command.id);
        } else {
            self.chosen.insert(command.id.to_owned(), keys.into());
        }
    }

    /// The shortcuts a command has now.
    pub fn keys(&self, command: &CommandInfo) -> Vec<String> {
        let chosen = self.chosen(command);
        // A shortcut that is given twice, by hand in the file, belongs to the
        // first command; one the user chose is no default of another.
        let others: Vec<String> = COMMANDS
            .iter()
            .take_while(|other| chosen.is_none() || other.id != command.id)
            .filter(|other| other.id != command.id)
            .filter_map(|other| self.chosen(other))
            .flatten()
            .collect();
        let mut keys = chosen.unwrap_or_else(|| defaults(command));
        keys.retain(|keys| !others.contains(keys));
        keys
    }

    /// The command a shortcut belongs to now.
    pub fn owner(&self, keys: &str) -> Option<&'static CommandInfo> {
        COMMANDS.iter().find(|command| self.keys(command).iter().any(|own| own == keys))
    }

    pub fn is_changed(&self, command: &CommandInfo) -> bool {
        self.keys(command) != defaults(command)
    }

    /// Gives a command one more shortcut, and takes it from the command that
    /// had it.
    pub fn add(&mut self, command: &CommandInfo, keys: &str) {
        self.take(keys, command);
        let mut all = self.keys(command);
        if !all.iter().any(|own| own == keys) {
            all.push(keys.to_owned());
        }
        self.choose(command, all);
    }

    pub fn remove(&mut self, command: &CommandInfo, keys: &str) {
        let mut all = self.keys(command);
        all.retain(|own| own != keys);
        self.choose(command, all);
    }

    /// Takes a shortcut from the other commands the user gave it to.
    fn take(&mut self, keys: &str, except: &CommandInfo) {
        for other in COMMANDS.iter().filter(|other| other.id != except.id) {
            if let Some(mut chosen) = self.chosen(other).filter(|chosen| chosen.iter().any(|own| own == keys)) {
                chosen.retain(|own| own != keys);
                self.choose(other, chosen);
            }
        }
    }

    /// The defaults of a command the user gave to other commands.
    fn given_away(&self, command: &CommandInfo) -> Vec<(String, &'static CommandInfo)> {
        let owner = |keys: String| {
            let owner = self.owner(&keys).filter(|owner| owner.id != command.id)?;
            Some((keys, owner))
        };
        defaults(command).into_iter().filter_map(owner).collect()
    }

    /// Back to the defaults, which other commands lose.
    pub fn reset(&mut self, command: &CommandInfo) {
        for keys in defaults(command) {
            self.take(&keys, command);
        }
        self.chosen.remove(command.id);
    }

    pub fn reset_all(&mut self) {
        self.chosen.retain(|id, _| commands::find(id).is_none());
    }
}

/// Changes the shortcuts, at once and for the next start.
fn change(cx: &mut App, change: impl FnOnce(&mut ShortcutSettings)) {
    // Every combination is a change of its own.
    track::<ShortcutSettings>(
        None,
        |_, cx| commands::rebind_keys(cx),
        cx,
        |cx| {
            let saved = settings_file::update::<ShortcutSettings>(cx, change);
            commands::rebind_keys(cx);
            saved
        },
    );
}

/// Whether a key alone types nothing and moves nothing in fields and lists.
fn works_alone(key: &str) -> bool {
    let function_key = key.strip_prefix('f').is_some_and(|n| n.parse::<u8>().is_ok());
    function_key || matches!(key, "delete" | "insert" | "pageup" | "pagedown")
}

/// Whether a combination can be a shortcut without getting in the way of
/// typing.
fn is_usable(keystroke: &Keystroke) -> bool {
    let modifiers = &keystroke.modifiers;
    // AltGr arrives as Ctrl+Alt on Windows, and Option types characters on
    // macOS.
    let types = keystroke.key_char.as_deref().is_some_and(|text| !text.chars().any(char::is_control));
    if modifiers.platform || (modifiers.control && !modifiers.alt) {
        return true;
    }
    if modifiers.alt || modifiers.control {
        return !types;
    }
    works_alone(&keystroke.key)
}

/// How a shortcut looks on this system.
pub fn shown(keys: &str) -> Option<Kbd> {
    Keystroke::parse_with_os(keys, OS).ok().map(Kbd::new)
}

/// A shortcut as text.
pub fn text(keys: &str) -> String {
    Keystroke::parse_with_os(keys, OS).map(|keystroke| Kbd::format(&keystroke)).unwrap_or_default()
}

/// Waits for the combination the user wants for a command.
struct Recording {
    command: &'static CommandInfo,
    focus: FocusHandle,
    _keys: Subscription,
}

/// What the page wants to do once the user agrees.
#[derive(Clone)]
enum Change {
    /// Gives the command a combination that belongs to another one.
    Add(&'static CommandInfo, String),
    /// Takes back defaults that belong to other commands by now.
    Reset(&'static CommandInfo),
    ResetAll,
}

/// The question whether to go through with a change.
struct Question {
    change: Change,
    text: SharedString,
}

/// The list of all commands with their shortcuts.
pub struct ShortcutsView {
    recording: Option<Recording>,
    question: Option<Question>,
    /// Why the last combination was refused, and for which command.
    refused: Option<(&'static CommandInfo, SharedString)>,
    /// The "add" button of every command, to return to.
    add_buttons: HashMap<&'static str, FocusHandle>,
    scroll: PageScroll<()>,
}

/// The user is done with the list.
pub struct ShortcutsDone;

impl EventEmitter<ShortcutsDone> for ShortcutsView {}

impl ShortcutsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let add_buttons = COMMANDS.iter().map(|command| (command.id, cx.focus_handle())).collect();
        Self { recording: None, question: None, refused: None, add_buttons, scroll: PageScroll::default() }
    }

    /// The id of the command a combination is recorded for.
    pub fn recording(&self) -> Option<&'static str> {
        self.recording.as_ref().map(|recording| recording.command.id)
    }

    /// Takes the next combination that is pressed for a command.
    pub fn record(&mut self, command: &'static CommandInfo, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let view = cx.weak_entity();
        // Before anything else sees them: the combination may be a shortcut.
        let _keys = cx.intercept_keystrokes({
            let focus = focus.clone();
            move |event, window, cx| {
                // The user went on to something else.
                if !focus.is_focused(window) {
                    view.update(cx, |this, cx| {
                        this.recording = None;
                        cx.notify();
                    })
                    .ok(); // the page is gone, and its recording with it
                    return;
                }
                cx.stop_propagation();
                view.update(cx, |this, cx| this.pressed(&event.keystroke, window, cx)).ok();
            }
        });
        self.recording = Some(Recording { command, focus, _keys });
        self.question = None;
        self.refused = None;
        cx.notify();
    }

    fn pressed(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        // Keys arrive one by one: Ctrl alone is the beginning of Ctrl+K.
        let Some(command) = self.recording.as_ref().map(|recording| recording.command) else { return };
        if keystroke.is_modifier_key() {
            return;
        }
        if keystroke.key == "escape" && !keystroke.modifiers.modified() {
            self.stop_recording(window, cx);
            return;
        }
        let keys = Keystroke { key_char: None, ..keystroke.clone() }.unparse(OS);
        // What is saved has to be what the same press matches later.
        let matches = commands::binding(&keys, Box::new(NoAction), cx)
            .is_some_and(|binding| binding.match_keystrokes(std::slice::from_ref(keystroke)) == Some(false));
        if !is_usable(keystroke) || !matches {
            self.refused = Some((command, t_args(cx, "shortcuts-refused", &[("keys", &text(&keys))])));
            cx.notify();
            return;
        }
        self.stop_recording(window, cx);
        match settings_file::get::<ShortcutSettings>(cx).owner(&keys) {
            Some(owner) if owner.id != command.id => {
                let args = [("keys", &*text(&keys)), ("command", &*owner.name(cx))];
                let text = t_args(cx, "shortcuts-taken", &args);
                self.question = Some(Question { change: Change::Add(command, keys), text });
            }
            _ => change(cx, |settings| settings.add(command, &keys)),
        }
    }

    pub fn stop_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(recording) = self.recording.take() {
            if let Some(button) = self.add_buttons.get(recording.command.id) {
                window.focus(button, cx);
            }
            self.refused = None;
            cx.notify();
        }
    }

    pub fn remove(&mut self, command: &'static CommandInfo, keys: &str, cx: &mut Context<Self>) {
        self.question = None;
        change(cx, |settings| settings.remove(command, keys));
        cx.notify();
    }

    pub fn reset(&mut self, command: &'static CommandInfo, cx: &mut Context<Self>) {
        let taken = settings_file::get::<ShortcutSettings>(cx).given_away(command);
        if taken.is_empty() {
            self.question = None;
            change(cx, |settings| settings.reset(command));
        } else {
            let list = |parts: Vec<String>| parts.join(", ");
            let keys = list(taken.iter().map(|(keys, _)| text(keys)).collect());
            let owners = list(taken.iter().map(|(_, owner)| owner.name(cx).to_string()).collect());
            let text = t_args(cx, "shortcuts-taken", &[("keys", &keys), ("command", &owners)]);
            self.question = Some(Question { change: Change::Reset(command), text });
        }
        cx.notify();
    }

    pub fn ask_reset_all(&mut self, cx: &mut Context<Self>) {
        let text = t(cx, "shortcuts-reset-all-question");
        self.question = Some(Question { change: Change::ResetAll, text });
        cx.notify();
    }

    /// Answers the open question.
    pub fn answer(&mut self, yes: bool, cx: &mut Context<Self>) {
        let Some(question) = self.question.take() else { return };
        if yes {
            change(cx, |settings| match question.change {
                Change::Add(command, keys) => settings.add(command, &keys),
                Change::Reset(command) => settings.reset(command),
                Change::ResetAll => settings.reset_all(),
            });
        }
        cx.notify();
    }

    fn render_question(&self, text: SharedString, yes: SharedString, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("shortcut-question")
                    .role(Role::Alert)
                    .test_support()
                    .aria_label(text.clone())
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.warning)
                    .child(text),
            )
            .child(
                Button::new("shortcut-question-no")
                    .ghost()
                    .small()
                    .label(t(cx, "dialog-cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.answer(false, cx)))
                    .access_key(t(cx, "dialog-cancel")),
            )
            .child(
                Button::new("shortcut-question-yes")
                    .primary()
                    .small()
                    .label(yes.clone())
                    .on_click(cx.listener(|this, _, _, cx| this.answer(true, cx)))
                    .access_key(yes),
            )
    }

    fn render_command(
        &self,
        command: &'static CommandInfo,
        settings: &ShortcutSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let name = command.name(cx);
        let id = |part: &str| SharedString::from(format!("shortcut-{part}-{}", command.id));
        let recording = self.recording.as_ref().filter(|recording| recording.command.id == command.id);
        let keys = settings.keys(command);
        let list = keys.iter().map(|text| self::text(text)).collect::<Vec<_>>().join(", ");
        let label = match list.is_empty() {
            true => t_args(cx, "shortcuts-command-none", &[("command", &name)]),
            false => t_args(cx, "shortcuts-command", &[("command", &name), ("keys", &list)]),
        };
        let mut row = div()
            .id(id("row"))
            .role(Role::ListItem)
            .test_support()
            .aria_label(label)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().child(name.clone()));
        if let Some(recording) = recording {
            let text = t(cx, "shortcuts-press");
            row = row
                .child(
                    div()
                        .id("shortcut-recording")
                        .track_focus(&recording.focus)
                        .key_context(crate::access_keys::TAKES_KEYS)
                        .role(Role::Status)
                        .test_support()
                        .aria_label(text.clone())
                        .px_2()
                        .py_1()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.primary)
                        .text_sm()
                        .child(text),
                )
                .child(
                    Button::new("shortcut-recording-cancel")
                        .ghost()
                        .small()
                        .label(t(cx, "dialog-cancel"))
                        .on_click(cx.listener(|this, _, window, cx| this.stop_recording(window, cx)))
                        .access_key(t(cx, "dialog-cancel")),
                );
        } else {
            for keys in keys {
                let remove = t_args(cx, "shortcuts-remove", &[("keys", &self::text(&keys)), ("command", &name)]);
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .pl_1()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .children(shown(&keys))
                        .child(
                            Button::new(id(&format!("remove-{keys}")))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .accessibility_label(remove.clone())
                                .tooltip(remove.clone())
                                .on_click(cx.listener(move |this, _, _, cx| this.remove(command, &keys, cx)))
                                .access_key(remove)
                                .minor(),
                        ),
                );
            }
            let add = t_args(cx, "shortcuts-add", &[("command", &name)]);
            row = row.child(
                Button::new(id("add"))
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .when_some(self.add_buttons.get(command.id), |button, focus| button.track_focus(focus))
                    .accessibility_label(add.clone())
                    .tooltip(add)
                    .on_click(cx.listener(move |this, _, window, cx| this.record(command, window, cx)))
                    .access_key(name.clone())
                    .minor(),
            );
        }
        // Always there, so that the buttons of all rows stand in one column.
        let reset = t_args(cx, "shortcuts-reset", &[("command", &name)]);
        row = row.child(
            Button::new(id("reset"))
                .ghost()
                .small()
                .icon(IconName::RotateCcw)
                .accessibility_label(reset.clone())
                .tooltip(reset.clone())
                .disabled(!settings.is_changed(command))
                .on_click(cx.listener(move |this, _, _, cx| this.reset(command, cx)))
                .access_key(reset)
                .minor()
                .available(settings.is_changed(command)),
        );
        let refused = self.refused.as_ref().filter(|(refused, _)| refused.id == command.id).map(|(_, text)| {
            div()
                .id("shortcut-refused")
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(theme.danger)
                .child(text.clone())
        });
        let asked = self.question.as_ref().filter(|question| match &question.change {
            Change::Add(asked, _) | Change::Reset(asked) => asked.id == command.id,
            Change::ResetAll => false,
        });
        let question = asked.map(|q| self.render_question(q.text.clone(), t(cx, "shortcuts-take"), cx));
        let row = div().flex().flex_col().gap_1().child(row).children(refused).children(question);
        FocusArea::new(id("row"), row).into_any_element()
    }
}

impl Render for ShortcutsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = settings_file::get::<ShortcutSettings>(cx);
        let back = Button::new("shortcuts-done")
            .icon(Icon::new(IconName::ArrowLeft))
            .label(t(cx, "settings-go-back"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ShortcutsDone)))
            .access_key(t(cx, "settings-go-back"));
        let mut cards = vec![div().flex().child(back).into_any_element()];
        for (index, group) in Group::ALL.into_iter().enumerate() {
            let rows: Vec<AnyElement> =
                group.commands().map(|command| self.render_command(command, &settings, cx)).collect();
            let label = group.label(cx);
            let list = div()
                .id(("shortcut-list", index))
                .role(Role::List)
                .test_support()
                .aria_label(label.clone())
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .children(rows);
            let id = ["mail", "write", "go", "create", "calendar", "window"][index];
            cards.push(settings_card(id, label, None, list, cx).into_any_element());
        }
        let changed = COMMANDS.iter().any(|command| settings.is_changed(command));
        let reset = match &self.question {
            Some(Question { change: Change::ResetAll, text }) => {
                self.render_question(text.clone(), t(cx, "shortcuts-reset-all"), cx)
            }
            _ => div().flex().child(
                Button::new("shortcuts-reset-all")
                    .label(t(cx, "shortcuts-reset-all"))
                    .disabled(!changed)
                    .on_click(cx.listener(|this, _, _, cx| this.ask_reset_all(cx)))
                    .access_key(t(cx, "shortcuts-reset-all"))
                    .available(changed),
            ),
        };
        cards.push(reset.into_any_element());
        let title = t(cx, "shortcuts-title");
        settings_page(
            &self.scroll.clone(),
            "shortcut-list-page",
            title.clone(),
            title,
            Some(t(cx, "shortcuts-hint")),
            cards,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(id: &str) -> &'static CommandInfo {
        commands::find(id).unwrap()
    }

    fn keys(text: &str) -> String {
        spelled(text).unwrap()
    }

    #[test]
    fn every_default_is_a_usable_shortcut() {
        for command in COMMANDS {
            assert_eq!(defaults(command).len(), command.keys.len(), "{}", command.id);
            for keys in command.keys {
                assert!(is_usable(&Keystroke::parse(keys).unwrap()), "{keys} of {}", command.id);
            }
        }
    }

    #[test]
    fn a_shortcut_belongs_to_one_command() {
        let (archive, reply) = (command("archive"), command("reply"));
        let mut settings = ShortcutSettings::default();
        let (e, r) = (settings.keys(archive)[0].clone(), settings.keys(reply)[0].clone());
        assert_eq!(settings.owner(&r).unwrap().id, "reply");

        settings.add(archive, &r);
        assert_eq!(settings.keys(archive), [e.clone(), r.clone()]);
        assert_eq!(settings.keys(reply), [] as [String; 0], "a default another command got is gone");
        assert!(settings.is_changed(reply));

        // Taking it back takes it from the other one.
        assert_eq!(settings.given_away(reply)[0].1.id, "archive");
        settings.reset(reply);
        assert_eq!(settings.keys(reply), [r]);
        assert_eq!(settings.keys(archive), [e]);
        assert_eq!(settings, ShortcutSettings::default(), "nothing is left to save");
    }

    #[test]
    fn a_command_can_lose_all_shortcuts() {
        let palette = command("palette");
        let mut settings = ShortcutSettings::default();
        for keys in settings.keys(palette) {
            settings.remove(palette, &keys);
        }
        assert!(settings.keys(palette).is_empty());
        let mut section = Section::default();
        settings.write(&mut section);
        assert_eq!(ShortcutSettings::read(&section), settings);
        settings.reset_all();
        assert_eq!(settings, ShortcutSettings::default());
    }

    #[test]
    fn what_only_a_newer_version_knows_stays() {
        let mut section = Section::default();
        section.set(
            "keys",
            serde_json::json!({"teleport": ["ctrl-j"], "reply": ["ctrl-k ctrl-j", "j", "Shift-Ctrl-Y", 7]}),
        );
        let mut settings = ShortcutSettings::read(&section);
        assert_eq!(settings.keys(command("reply")), [keys("ctrl-shift-y")], "what makes no sense is left out");
        settings.reset_all();
        settings.write(&mut section);
        assert_eq!(section.map("keys"), serde_json::json!({"teleport": ["ctrl-j"]}).as_object());
    }

    #[test]
    fn a_shortcut_given_twice_by_hand_counts_once() {
        let mut section = Section::default();
        section.set("keys", serde_json::json!({"reply": ["ctrl-j"], "archive": ["ctrl-j"]}));
        let settings = ShortcutSettings::read(&section);
        assert_eq!(settings.keys(command("reply")), [keys("ctrl-j")]);
        assert_eq!(settings.keys(command("archive")), [] as [String; 0]);
    }

    #[test]
    fn typing_is_no_shortcut() {
        let usable = |keys: &'static str| is_usable(&Keystroke::parse(keys).unwrap());
        for keys in ["ctrl-j", "ctrl-shift-j", "alt-j", "f1", "shift-f12", "delete", "pageup", "ctrl-enter", "cmd-j"] {
            assert!(usable(keys), "{keys}");
        }
        for keys in ["j", "shift-j", "1", "space", "enter", "tab", "backspace", "up", "home", "f", "fn-j"] {
            assert!(!usable(keys), "{keys}");
        }
        assert!(!usable("ctrl-alt-q->@"), "AltGr+Q types @ on a German keyboard");
        assert!(!usable("alt-l->@"), "so does Option+L on macOS");
    }
}
