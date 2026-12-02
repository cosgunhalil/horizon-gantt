//! Minimal translation layer.
//!
//! Every user-visible string goes through [`tr`], keyed by its English text (gettext
//! style). English needs no table; adding a language means adding a table of
//! `(english, translated)` pairs to [`table_for`] and a variant to [`Language`].
//! Missing entries fall back to English.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    English,
}

static CURRENT: RwLock<Language> = RwLock::new(Language::English);

#[allow(dead_code)]
pub fn set_language(lang: Language) {
    *CURRENT.write().expect("language lock") = lang;
}

fn table_for(lang: Language) -> &'static HashMap<&'static str, &'static str> {
    static EMPTY: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    match lang {
        Language::English => EMPTY.get_or_init(HashMap::new),
    }
}

/// Translates an English UI string into the current language.
pub fn tr(english: &'static str) -> &'static str {
    let lang = *CURRENT.read().expect("language lock");
    table_for(lang).get(english).copied().unwrap_or(english)
}
