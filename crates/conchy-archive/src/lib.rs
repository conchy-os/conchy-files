//! Conchy Archive — потоковая упаковка, просмотр и распаковка архивов.

mod create;
mod read;

pub use create::create_archive;
pub use read::{Entry, extract_archive, validate_archive_entries, visit_archive};

use anyhow::{Context, Result, bail};
use std::path::Path;

/// Поддерживаемые расширения архивов (составные идут раньше простых).
const EXTENSIONS: &[&str] = &[
    ".tar.gz", ".tar.xz", ".tar.zst", ".tar.bz2", ".tgz", ".txz", ".tzst", ".tbz2", ".tar", ".zip",
    ".7z",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Zip,
    Tar,
    TarGz,
    TarXz,
    TarZst,
    TarBz2,
    SevenZ,
}

fn detect_format(path: &Path) -> Option<(Format, usize)> {
    let name = path.file_name()?.to_str()?;
    let lower = name.to_ascii_lowercase();
    for ext in EXTENSIONS {
        if lower.ends_with(ext) {
            let fmt = match *ext {
                ".zip" => Format::Zip,
                ".tar" => Format::Tar,
                ".tar.gz" | ".tgz" => Format::TarGz,
                ".tar.xz" | ".txz" => Format::TarXz,
                ".tar.zst" | ".tzst" => Format::TarZst,
                ".tar.bz2" | ".tbz2" => Format::TarBz2,
                ".7z" => Format::SevenZ,
                _ => unreachable!(),
            };
            return Some((fmt, ext.len()));
        }
    }
    None
}

/// Является ли `path` поддерживаемым архивом (без учёта регистра расширения).
pub fn is_archive(path: &Path) -> bool {
    detect_format(path).is_some()
}

/// Имя архива без расширения (корректно снимает составные расширения вроде `.tar.gz`).
pub fn archive_stem(path: &Path) -> String {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return "archive".into();
    };
    if let Some((_, ext_len)) = detect_format(path) {
        let stem = &name[..name.len().saturating_sub(ext_len)];
        if matches!(stem, "." | "..") {
            return "archive".into();
        }
        if !stem.is_empty() {
            return stem.to_string();
        }
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(name)
        .to_string()
}

fn format(path: &Path) -> Result<Format> {
    detect_format(path)
        .map(|(fmt, _)| fmt)
        .with_context(|| format!("Неподдерживаемый формат архива: {}", path.display()))
}

fn validate_entry_path(entry: &str) -> Result<()> {
    let bytes = entry.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let has_parent = entry.split(['/', '\\']).any(|comp| comp == "..");
    if entry.contains('\0')
        || entry.starts_with('/')
        || entry.starts_with('\\')
        || has_drive_prefix
        || has_parent
    {
        bail!("Архив содержит небезопасный путь: {entry}");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
