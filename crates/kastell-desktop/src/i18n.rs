//! Translations with Project Fluent. Every user-visible text goes through
//! [`I18n::t`]; nothing is hard-coded in the views.

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use gpui_kit::component::input::InputState;
use gpui_kit::{Context, Window};
use unic_langid::LanguageIdentifier;

/// A language Kastell is translated into.
#[derive(Debug, PartialEq, Eq)]
pub struct Language {
    /// The language subtag, such as `de`.
    pub id: &'static str,
    /// What the language calls itself, so that everyone finds their own.
    pub name: &'static str,
    /// The Fluent source.
    source: &'static str,
}

/// The languages Kastell ships.
pub const LANGUAGES: &[Language] = &[
    Language { id: "de", name: "Deutsch", source: include_str!("../locales/de/kastell.ftl") },
    Language { id: "en", name: "English", source: include_str!("../locales/en/kastell.ftl") },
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

fn select_language(locale: &str) -> &'static Language {
    let primary = locale.split(['-', '_', '.']).next().unwrap_or_default().to_ascii_lowercase();
    find_language(&primary).or_else(|| find_language(FALLBACK)).expect("the fallback is shipped")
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
    use gpui_kit::AppContext;
    use std::collections::BTreeSet;

    fn keys(source: &str) -> BTreeSet<String> {
        let resource = FluentResource::try_new(source.to_owned()).expect("parses");
        resource
            .entries()
            .filter_map(|entry| match entry {
                fluent_syntax::ast::Entry::Message(m) => Some(m.id.name.to_owned()),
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

    const ARGS: &[(&str, &str)] = &[
        ("count", "3"),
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
        ("command", "Archivieren"),
        ("keys", "Ctrl+E"),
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
        assert_eq!(I18n::new("fr-FR").language(), "en");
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
