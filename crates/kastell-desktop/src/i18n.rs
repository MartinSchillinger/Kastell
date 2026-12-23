//! Translations with Project Fluent. Every user-visible text goes through
//! [`I18n::t`]; nothing is hard-coded in the views.

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use unic_langid::LanguageIdentifier;

/// Languages Kastell ships, with their Fluent source.
pub const LANGUAGES: &[(&str, &str)] =
    &[("de", include_str!("../locales/de/kastell.ftl")), ("en", include_str!("../locales/en/kastell.ftl"))];

/// Used when the system language is not translated.
pub const FALLBACK: &str = "en";

pub struct I18n {
    language: &'static str,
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
        Self { language, bundle: bundle(language), fallback: bundle(FALLBACK) }
    }

    pub fn language(&self) -> &'static str {
        self.language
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

fn select_language(locale: &str) -> &'static str {
    let primary = locale.split(['-', '_', '.']).next().unwrap_or_default().to_ascii_lowercase();
    LANGUAGES.iter().map(|(lang, _)| *lang).find(|lang| *lang == primary).unwrap_or(FALLBACK)
}

fn bundle(language: &'static str) -> FluentBundle<FluentResource> {
    let source = LANGUAGES.iter().find(|(lang, _)| *lang == language).map(|(_, src)| *src).unwrap_or_default();
    let resource = FluentResource::try_new(source.to_owned()).expect("shipped translations parse");
    let langid: LanguageIdentifier = language.parse().expect("valid language id");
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

#[cfg(test)]
mod tests {
    use super::*;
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
        let reference = keys(LANGUAGES[0].1);
        assert!(reference.len() > 20);
        for (lang, source) in LANGUAGES {
            assert_eq!(keys(source), reference, "keys of {lang} differ from {}", LANGUAGES[0].0);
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
    ];

    #[test]
    fn every_message_formats_without_errors() {
        for (lang, source) in LANGUAGES {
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
    }

    #[test]
    fn formats_arguments_and_falls_back_to_key() {
        let de = I18n::new("de");
        assert_eq!(de.t("add-account-title"), "Konto hinzufügen");
        assert_eq!(de.t_args("sidebar-unread", &[("count", "5")]), "5 ungelesen");
        assert_eq!(de.t("does-not-exist"), "does-not-exist");
    }
}
