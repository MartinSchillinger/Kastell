//! Translations with Project Fluent. Every user-visible text goes through
//! [`I18n::t`]; nothing is hard-coded in the views.

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use gpui_kit::component::input::InputState;
use gpui_kit::{Context, Window};
use unic_langid::LanguageIdentifier;

/// A language Kastell is translated into.
#[derive(Debug, PartialEq, Eq)]
pub struct Language {
    /// The language subtag, such as `de`, or one with a region, such as
    /// `pt-BR`, where that matters.
    pub id: &'static str,
    /// What the language calls itself, so that everyone finds their own.
    pub name: &'static str,
    /// The Fluent source.
    source: &'static str,
}

/// The languages Kastell ships, by the name they call themselves. A new one
/// also needs its way to write dates and numbers in `format.rs`.
pub const LANGUAGES: &[Language] = &[
    Language { id: "de", name: "Deutsch", source: include_str!("../locales/de/kastell.ftl") },
    Language { id: "en", name: "English", source: include_str!("../locales/en/kastell.ftl") },
    Language { id: "es", name: "Español", source: include_str!("../locales/es/kastell.ftl") },
    Language { id: "fr", name: "Français", source: include_str!("../locales/fr/kastell.ftl") },
    Language { id: "it", name: "Italiano", source: include_str!("../locales/it/kastell.ftl") },
    Language { id: "pl", name: "Polski", source: include_str!("../locales/pl/kastell.ftl") },
    Language { id: "pt-BR", name: "Português (Brasil)", source: include_str!("../locales/pt-BR/kastell.ftl") },
];

/// Used when the system language is not translated.
pub const FALLBACK: &str = "en";

pub struct I18n {
    language: &'static Language,
    bundle: FluentBundle<FluentResource>,
    fallback: FluentBundle<FluentResource>,
}

impl I18n {
    /// Picks the language from the operating system's locale.
    pub fn from_system() -> Self {
        Self::new(&sys_locale::get_locale().unwrap_or_default())
    }

    /// Picks the best shipped language for a locale such as `de-AT` or `de_DE.UTF-8`.
    pub fn new(locale: &str) -> Self {
        let language = select_language(locale);
        Self { language, bundle: bundle(language), fallback: bundle(select_language(FALLBACK)) }
    }

    /// The subtag of the language in use, such as `de`.
    pub fn language(&self) -> &'static str {
        self.language.id
    }

    /// What the language in use calls itself.
    pub fn language_name(&self) -> &'static str {
        self.language.name
    }

    /// The translation of `key`. Falls back to English, then to the key.
    pub fn t(&self, key: &str) -> String {
        self.format(key, None)
    }

    /// The translation of `key` with named arguments.
    pub fn t_args(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut fluent_args = FluentArgs::new();
        for (name, value) in args {
            // A count is a number, so that plural forms ("1 Kontakt") match.
            let value = match value.parse::<u64>() {
                Ok(number) if *name == "count" => FluentValue::from(number),
                _ => FluentValue::from(*value),
            };
            fluent_args.set(*name, value);
        }
        self.format(key, Some(&fluent_args))
    }

    fn format(&self, key: &str, args: Option<&FluentArgs>) -> String {
        for bundle in [&self.bundle, &self.fallback] {
            if let Some(pattern) = bundle.get_message(key).and_then(|m| m.value()) {
                let mut errors = Vec::new();
                let text = bundle.format_pattern(pattern, args, &mut errors);
                if errors.is_empty() {
                    return text.into_owned();
                }
                tracing::warn!(key, ?errors, "translation error");
            }
        }
        key.to_owned()
    }
}

/// The shipped language with exactly this subtag.
pub fn find_language(id: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|language| language.id == id)
}

/// The language itself matters, not the region: someone from Portugal reads
/// the Brazilian texts more easily than English ones.
fn select_language(locale: &str) -> &'static Language {
    let primary = |id: &str| id.split(['-', '_', '.']).next().unwrap_or_default().to_ascii_lowercase();
    let wanted = primary(locale);
    LANGUAGES
        .iter()
        .find(|language| primary(language.id) == wanted)
        .or_else(|| find_language(FALLBACK))
        .expect("the fallback is shipped")
}

fn bundle(language: &'static Language) -> FluentBundle<FluentResource> {
    let resource = FluentResource::try_new(language.source.to_owned()).expect("shipped translations parse");
    let langid: LanguageIdentifier = language.id.parse().expect("valid language id");
    let mut bundle = FluentBundle::new(vec![langid]);
    // Unicode isolation marks would show up as stray characters in GPUI.
    bundle.set_use_isolating(false);
    bundle.add_resource(resource).expect("no duplicate keys in shipped translations");
    bundle
}

impl gpui_kit::Global for I18n {}

/// Shorthand for views: `t(cx, "key")`.
pub fn t(cx: &gpui_kit::App, key: &str) -> gpui_kit::SharedString {
    cx.global::<I18n>().t(key).into()
}

/// Shorthand for views with arguments.
pub fn t_args(cx: &gpui_kit::App, key: &str, args: &[(&str, &str)]) -> gpui_kit::SharedString {
    cx.global::<I18n>().t_args(key, args).into()
}

/// Gives a field a translated placeholder that follows when the user changes
/// the language, for fields that outlive a visit to the settings.
pub fn placeholder(
    input: InputState,
    key: &'static str,
    window: &mut Window,
    cx: &mut Context<InputState>,
) -> InputState {
    cx.observe_global_in::<I18n>(window, move |input, window, cx| {
        let text = t(cx, key);
        input.set_placeholder(text, window, cx);
    })
    .detach();
    input.placeholder(t(cx, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluent_syntax::ast;
    use gpui_kit::AppContext;
    use std::collections::{BTreeMap, BTreeSet};

    fn keys(source: &str) -> BTreeSet<String> {
        let resource = FluentResource::try_new(source.to_owned()).expect("parses");
        resource
            .entries()
            .filter_map(|entry| match entry {
                ast::Entry::Message(m) => Some(m.id.name.to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn all_languages_have_the_same_keys() {
        let reference = keys(LANGUAGES[0].source);
        assert!(reference.len() > 20);
        for Language { id, source, .. } in LANGUAGES {
            assert_eq!(keys(source), reference, "keys of {id} differ from {}", LANGUAGES[0].id);
        }
    }

    /// Collects the variables of a pattern, also those inside plural forms,
    /// and the names of the plural forms.
    fn look_into(pattern: &ast::Pattern<&str>, variables: &mut BTreeSet<String>, forms: &mut BTreeSet<String>) {
        for element in &pattern.elements {
            let ast::PatternElement::Placeable { expression } = element else { continue };
            let inline = match expression {
                ast::Expression::Inline(inline) => inline,
                ast::Expression::Select { selector, variants } => {
                    for variant in variants {
                        if let ast::VariantKey::Identifier { name } = variant.key {
                            forms.insert(name.to_owned());
                        }
                        look_into(&variant.value, variables, forms);
                    }
                    selector
                }
            };
            if let ast::InlineExpression::VariableReference { id } = inline {
                variables.insert(id.name.to_owned());
            }
        }
    }

    /// The variables and the plural forms of every message.
    fn contents(source: &str) -> BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> {
        let resource = FluentResource::try_new(source.to_owned()).expect("parses");
        let messages = resource.entries().filter_map(|entry| match entry {
            ast::Entry::Message(message) => Some(message),
            _ => None,
        });
        messages
            .map(|message| {
                let (mut variables, mut forms) = Default::default();
                look_into(message.value.as_ref().expect("has a text"), &mut variables, &mut forms);
                (message.id.name.to_owned(), (variables, forms))
            })
            .collect()
    }

    #[test]
    fn no_translation_loses_a_variable_or_a_plural_form() {
        let reference = contents(find_language(FALLBACK).unwrap().source);
        for Language { id, source, .. } in LANGUAGES {
            let needed: &[&str] = if *id == "pl" { &["one", "few", "many"] } else { &["one", "other"] };
            for (key, (variables, forms)) in contents(source) {
                assert_eq!(variables, reference[&key].0, "{id}: variables of {key}");
                // Where English has forms, a language may still do with one text.
                if !forms.is_empty() {
                    assert_eq!(forms, needed.iter().map(|&form| form.to_owned()).collect(), "{id}: forms of {key}");
                }
            }
        }
    }

    #[test]
    fn counts_take_the_plural_form_of_the_language() {
        let text = |language: &str, count: &str| I18n::new(language).t_args("notify-many", &[("count", count)]);
        assert_eq!(text("pl", "1"), "1 nowa wiadomość");
        assert_eq!(text("pl", "3"), "3 nowe wiadomości");
        assert_eq!(text("pl", "5"), "5 nowych wiadomości");
        assert_eq!(text("pl", "12"), "12 nowych wiadomości");
        assert_eq!(text("pl", "22"), "22 nowe wiadomości");
        assert_eq!(text("fr", "0"), "0 nouveau message", "French counts 0 as one");
        assert_eq!(text("pt-BR", "1"), "1 nova mensagem", "a language with a region has plural forms, too");
        assert_eq!(text("pt-BR", "2"), "2 novas mensagens");
    }

    const ARGS: &[(&str, &str)] = &[
        ("count", "3"),
        ("month", "3"),
        ("year", "2026"),
        ("domain", "example.org"),
        ("host", "h"),
        ("details", "d"),
        ("name", "n"),
        ("date", "1.1."),
        ("addresses", "a"),
        ("account", "a@b.c"),
        ("subject", "s"),
        ("recipients", "r"),
        ("version", "1.2.3"),
        ("folder", "f"),
        ("number", "1"),
        ("signer", "x@y.z"),
        ("path", "/tmp/k.asc"),
        ("source", "wkd"),
        ("issuer", "CA"),
        ("expires", "1.1.2030"),
        ("used", "1 MB"),
        ("limit", "1 GB"),
        ("percent", "0"),
        ("key", "OpenPGP"),
        ("fingerprint", "ABCD"),
        ("owner", "o@p.q"),
        ("theme", "Monokai"),
        ("value", "v"),
        ("names", "Monokai"),
        ("answer", "ja"),
        ("size", "4 MB"),
        ("sender", "Ada"),
        ("target", "bea@example.com"),
        ("type", "exe"),
        ("action", "Löschen"),
        ("provider", "GMX"),
        ("done", "500"),
        ("total", "620"),
        ("file", "settings.damaged.json"),
        ("kind", "E-Mails"),
        ("command", "Archivieren"),
        ("keys", "Ctrl+E"),
        ("time", "08:00"),
    ];

    #[test]
    fn every_message_formats_without_errors() {
        for Language { id: lang, source, .. } in LANGUAGES {
            let i18n = I18n::new(lang);
            for key in keys(source) {
                let text = i18n.t_args(&key, ARGS);
                assert_ne!(text, key, "{lang}: {key} did not format");
                assert!(!text.contains('\u{2068}'), "no isolation marks");
            }
        }
    }

    #[test]
    fn selects_language_from_locale() {
        assert_eq!(I18n::new("de-AT").language(), "de");
        assert_eq!(I18n::new("de_DE.UTF-8").language(), "de");
        assert_eq!(I18n::new("en-US").language(), "en");
        assert_eq!(I18n::new("fr-CA").language(), "fr");
        assert_eq!(I18n::new("es_MX.UTF-8").language(), "es");
        assert_eq!(I18n::new("pt-BR").language(), "pt-BR");
        assert_eq!(I18n::new("pt_PT.UTF-8").language(), "pt-BR");
        assert_eq!(I18n::new("pl").language(), "pl");
        assert_eq!(I18n::new("ja-JP").language(), "en");
        assert_eq!(I18n::new("").language(), "en");
        // Linux without a language set.
        assert_eq!(I18n::new("C").language(), "en");
        assert_eq!(I18n::new("POSIX").language(), "en");
    }

    #[test]
    fn formats_arguments_and_falls_back_to_key() {
        let de = I18n::new("de");
        assert_eq!(de.t("add-account-title"), "Konto hinzufügen");
        assert_eq!(de.t_args("sidebar-unread", &[("count", "5")]), "5 ungelesen");
        assert_eq!(de.t("does-not-exist"), "does-not-exist");
    }

    #[test]
    fn a_placeholder_follows_the_language() {
        let mut app = gpui_kit::TestAppContext::single();
        app.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(I18n::new("de"));
        });
        let window = app.add_empty_window();
        let input = window.update(|window, cx| {
            cx.new(|cx| placeholder(InputState::new(window, cx).default_value("Ada"), "search-placeholder", window, cx))
        });
        let shown = |cx: &gpui_kit::App| input.read(cx).presentation().placeholder().clone();
        window.update(|_, cx| {
            assert_eq!(shown(cx), t(cx, "search-placeholder"));
            cx.set_global(I18n::new("en"));
        });
        window.run_until_parked();
        window.update(|_, cx| {
            assert_eq!(shown(cx).as_ref(), I18n::new("en").t("search-placeholder"));
            assert_ne!(shown(cx).as_ref(), I18n::new("de").t("search-placeholder"));
            assert_eq!(input.read(cx).value().as_ref(), "Ada", "what was typed stays");
        });
    }
}
