//! The interface language is fixed at login, like the child process environment.
use std::sync::LazyLock;

pub fn russian() -> bool {
    static RU: LazyLock<bool> = LazyLock::new(|| {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty())
            .is_some_and(|s| s.split(['_', '.', '@']).next() == Some("ru"))
    });
    *RU
}

pub fn tr(en: &'static str, ru: &'static str) -> &'static str {
    if russian() { ru } else { en }
}
