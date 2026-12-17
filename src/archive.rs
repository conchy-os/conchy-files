//! Работа с архивами: распознавание, распаковка и упаковка через системные утилиты
//! (`tar`, `bsdtar`, `unzip`, `zip`, `7z`).

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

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

fn which(cmd: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(cmd))
        .find(|p| p.is_file())
}

fn seven_zip_bin() -> Option<&'static str> {
    ["7z", "7zz", "7za"]
        .into_iter()
        .find(|c| which(c).is_some())
}

fn absolutize(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn run_capture(mut cmd: Command, tool: &str) -> Result<String> {
    let out = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("не удалось запустить {tool}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        bail!(
            "{tool} завершился с ошибкой{}",
            if msg.is_empty() {
                String::new()
            } else {
                format!(": {msg}")
            }
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn run_checked(cmd: Command, tool: &str) -> Result<()> {
    run_capture(cmd, tool).map(|_| ())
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

fn parse_seven_zip_slt_paths(output: &str) -> Vec<&str> {
    let mut in_entries = false;
    let mut paths = Vec::new();
    for line in output.lines() {
        if !in_entries {
            if line.starts_with("----------") {
                in_entries = true;
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("Path = ") {
            paths.push(path);
        }
    }
    paths
}

/// Проверяет все пути внутри архива до распаковки (защита от zip-slip / path traversal).
pub fn validate_archive_entries(archive: &Path) -> Result<()> {
    let (fmt, _) = detect_format(archive)
        .with_context(|| format!("неподдерживаемый формат архива: {}", archive.display()))?;
    let abs_archive = absolutize(archive)?;

    let (output, is_slt) = match fmt {
        Format::Tar | Format::TarGz | Format::TarXz | Format::TarZst | Format::TarBz2 => {
            if which("bsdtar").is_some() {
                let mut cmd = Command::new("bsdtar");
                cmd.arg("-tf").arg(&abs_archive);
                (run_capture(cmd, "bsdtar")?, false)
            } else if which("tar").is_some() {
                let mut cmd = Command::new("tar");
                cmd.args(["--force-local", "-tf"]).arg(&abs_archive);
                (run_capture(cmd, "tar")?, false)
            } else {
                bail!("не установлен tar или bsdtar");
            }
        }
        Format::Zip => {
            if which("bsdtar").is_some() {
                let mut cmd = Command::new("bsdtar");
                cmd.arg("-tf").arg(&abs_archive);
                (run_capture(cmd, "bsdtar")?, false)
            } else if which("unzip").is_some() {
                let mut cmd = Command::new("unzip");
                cmd.args(["-Z1", "--"]).arg(&abs_archive);
                (run_capture(cmd, "unzip")?, false)
            } else if let Some(bin) = seven_zip_bin() {
                let mut cmd = Command::new(bin);
                cmd.args(["l", "-slt", "--"]).arg(&abs_archive);
                (run_capture(cmd, bin)?, true)
            } else {
                bail!("не установлен unzip, bsdtar или 7z");
            }
        }
        Format::SevenZ => {
            if let Some(bin) = seven_zip_bin() {
                let mut cmd = Command::new(bin);
                cmd.args(["l", "-slt", "--"]).arg(&abs_archive);
                (run_capture(cmd, bin)?, true)
            } else if which("bsdtar").is_some() {
                let mut cmd = Command::new("bsdtar");
                cmd.arg("-tf").arg(&abs_archive);
                (run_capture(cmd, "bsdtar")?, false)
            } else {
                bail!("не установлен 7z или bsdtar");
            }
        }
    };

    if is_slt {
        for entry in parse_seven_zip_slt_paths(&output) {
            validate_entry_path(entry)?;
        }
    } else {
        for line in output.lines() {
            if line.is_empty() {
                continue;
            }
            validate_entry_path(line)?;
        }
    }
    Ok(())
}

/// Распаковывает `archive` внутрь `dest_dir` (создавая `dest_dir`, если нужно).
pub fn extract_archive(archive: &Path, dest_dir: &Path) -> Result<()> {
    let (fmt, _) = detect_format(archive)
        .with_context(|| format!("неподдерживаемый формат архива: {}", archive.display()))?;
    let abs_archive = absolutize(archive)?;
    validate_archive_entries(&abs_archive)?;
    let abs_dest = absolutize(dest_dir)?;
    fs::create_dir_all(&abs_dest)
        .with_context(|| format!("не удалось создать папку {}", abs_dest.display()))?;

    match fmt {
        Format::Tar | Format::TarGz | Format::TarXz | Format::TarZst | Format::TarBz2 => {
            if which("bsdtar").is_some() {
                let mut cmd = Command::new("bsdtar");
                cmd.arg("-xf").arg(&abs_archive).arg("-C").arg(&abs_dest);
                run_checked(cmd, "bsdtar")
            } else if which("tar").is_some() {
                let mut cmd = Command::new("tar");
                cmd.args(["--force-local", "--no-same-owner", "-xf"])
                    .arg(&abs_archive)
                    .arg("-C")
                    .arg(&abs_dest);
                run_checked(cmd, "tar")
            } else {
                bail!("не установлен tar или bsdtar");
            }
        }
        Format::Zip => {
            if which("bsdtar").is_some() {
                let mut cmd = Command::new("bsdtar");
                cmd.arg("-xf").arg(&abs_archive).arg("-C").arg(&abs_dest);
                run_checked(cmd, "bsdtar")
            } else if which("unzip").is_some() {
                let mut cmd = Command::new("unzip");
                cmd.args(["-o", "-q", "-d"])
                    .arg(&abs_dest)
                    .arg("--")
                    .arg(&abs_archive);
                run_checked(cmd, "unzip")
            } else if let Some(bin) = seven_zip_bin() {
                let mut out_flag = OsString::from("-o");
                out_flag.push(abs_dest.as_os_str());
                let mut cmd = Command::new(bin);
                cmd.args(["x", "-y"])
                    .arg(out_flag)
                    .arg("--")
                    .arg(&abs_archive);
                run_checked(cmd, bin)
            } else {
                bail!("не установлен unzip, bsdtar или 7z");
            }
        }
        Format::SevenZ => {
            if let Some(bin) = seven_zip_bin() {
                let mut out_flag = OsString::from("-o");
                out_flag.push(abs_dest.as_os_str());
                let mut cmd = Command::new(bin);
                cmd.args(["x", "-y"])
                    .arg(out_flag)
                    .arg("--")
                    .arg(&abs_archive);
                run_checked(cmd, bin)
            } else if which("bsdtar").is_some() {
                let mut cmd = Command::new("bsdtar");
                cmd.arg("-xf").arg(&abs_archive).arg("-C").arg(&abs_dest);
                run_checked(cmd, "bsdtar")
            } else {
                bail!("не установлен 7z или bsdtar");
            }
        }
    }
}

fn common_parent(paths: &[PathBuf]) -> Option<PathBuf> {
    let first = paths.first()?.parent()?;
    let mut base = first.to_path_buf();
    for p in &paths[1..] {
        while !p.starts_with(&base) {
            if !base.pop() {
                return None;
            }
        }
    }
    Some(base)
}

/// Упаковывает `sources` в архив `dest_archive` (`.zip`, `.tar.gz`, `.tar.zst`, `.7z` и др.).
pub fn create_archive(sources: &[PathBuf], dest_archive: &Path) -> Result<()> {
    if sources.is_empty() {
        bail!("не указаны файлы для упаковки");
    }
    let (fmt, _) = detect_format(dest_archive)
        .with_context(|| format!("неподдерживаемый формат архива: {}", dest_archive.display()))?;
    let abs_dest = absolutize(dest_archive)?;
    if let Some(parent) = abs_dest.parent() {
        fs::create_dir_all(parent)?;
    }

    let abs_sources: Vec<PathBuf> = sources
        .iter()
        .map(|s| absolutize(s))
        .collect::<Result<_>>()?;
    let base = common_parent(&abs_sources).unwrap_or_else(|| PathBuf::from("/"));
    let rel_sources: Vec<PathBuf> = abs_sources
        .iter()
        .map(|s| s.strip_prefix(&base).unwrap_or(s).to_path_buf())
        .collect();

    match fmt {
        Format::Tar | Format::TarGz | Format::TarXz | Format::TarZst | Format::TarBz2 => {
            if which("tar").is_none() {
                bail!("не установлен tar");
            }
            let mut cmd = Command::new("tar");
            cmd.current_dir(&base).arg("--force-local");
            match fmt {
                Format::Tar => {
                    cmd.arg("-cf");
                }
                Format::TarGz => {
                    cmd.arg("-czf");
                }
                Format::TarXz => {
                    cmd.arg("-cJf");
                }
                Format::TarZst => {
                    cmd.args(["--zstd", "-cf"]);
                }
                Format::TarBz2 => {
                    cmd.arg("-cjf");
                }
                _ => unreachable!(),
            }
            cmd.arg(&abs_dest).arg("--").args(&rel_sources);
            run_checked(cmd, "tar")
        }
        Format::Zip => {
            if which("zip").is_some() {
                let mut cmd = Command::new("zip");
                cmd.current_dir(&base)
                    .args(["-r", "-q"])
                    .arg(&abs_dest)
                    .arg("--")
                    .args(&rel_sources);
                run_checked(cmd, "zip")
            } else if which("bsdtar").is_some() {
                let mut cmd = Command::new("bsdtar");
                cmd.current_dir(&base)
                    .args(["-a", "-cf"])
                    .arg(&abs_dest)
                    .arg("--")
                    .args(&rel_sources);
                run_checked(cmd, "bsdtar")
            } else if let Some(bin) = seven_zip_bin() {
                let mut cmd = Command::new(bin);
                cmd.current_dir(&base)
                    .args(["a", "-tzip", "-y", "--"])
                    .arg(&abs_dest)
                    .args(&rel_sources);
                run_checked(cmd, bin)
            } else {
                bail!("не установлен zip, bsdtar или 7z");
            }
        }
        Format::SevenZ => {
            let Some(bin) = seven_zip_bin() else {
                bail!("не установлен 7z");
            };
            let mut cmd = Command::new(bin);
            cmd.current_dir(&base)
                .args(["a", "-y", "--"])
                .arg(&abs_dest)
                .args(&rel_sources);
            run_checked(cmd, bin)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_archives_case_insensitively() {
        for name in [
            "a.zip",
            "A.ZIP",
            "pkg.tar",
            "pkg.tar.gz",
            "pkg.TAR.GZ",
            "pkg.tgz",
            "pkg.tar.xz",
            "pkg.txz",
            "pkg.tar.zst",
            "pkg.tzst",
            "pkg.tar.bz2",
            "pkg.tbz2",
            "backup.7z",
            "BACKUP.7Z",
        ] {
            assert!(is_archive(Path::new(name)), "{name} должен быть архивом");
        }
        for name in ["readme.txt", "photo.png", "archive.gz", "noext"] {
            assert!(!is_archive(Path::new(name)), "{name} не архив");
        }
    }

    #[test]
    fn strips_compound_and_simple_extensions() {
        assert_eq!(
            archive_stem(Path::new("/tmp/release-1.0.tar.gz")),
            "release-1.0"
        );
        assert_eq!(archive_stem(Path::new("/tmp/DATA.TAR.ZST")), "DATA");
        assert_eq!(archive_stem(Path::new("/tmp/backup.tar.bz2")), "backup");
        assert_eq!(archive_stem(Path::new("/tmp/photos.zip")), "photos");
        assert_eq!(archive_stem(Path::new("/tmp/docs.7z")), "docs");
        assert_eq!(archive_stem(Path::new("/tmp/pkg.tgz")), "pkg");
    }

    #[test]
    fn tar_gz_roundtrip_create_and_extract() {
        let base = std::env::temp_dir().join(format!("conchy-archive-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        fs::create_dir_all(src_dir.join("nested")).unwrap();
        fs::write(src_dir.join("hello.txt"), "привет, архив").unwrap();
        fs::write(src_dir.join("nested/data.bin"), [1u8, 2, 3, 4]).unwrap();

        let archive_path = base.join("bundle.tar.gz");
        create_archive(
            &[src_dir.join("hello.txt"), src_dir.join("nested")],
            &archive_path,
        )
        .unwrap();
        assert!(archive_path.is_file());

        let out_dir = base.join("out");
        extract_archive(&archive_path, &out_dir).unwrap();
        assert_eq!(
            fs::read_to_string(out_dir.join("hello.txt")).unwrap(),
            "привет, архив"
        );
        assert_eq!(
            fs::read(out_dir.join("nested/data.bin")).unwrap(),
            vec![1u8, 2, 3, 4]
        );

        fs::remove_dir_all(&base).unwrap();
    }

    fn build_single_entry_tar(name: &str, content: &[u8]) -> Vec<u8> {
        let mut hdr = [0u8; 512];
        let name_bytes = name.as_bytes();
        hdr[..name_bytes.len()].copy_from_slice(name_bytes);
        hdr[100..107].copy_from_slice(b"0000644");
        hdr[108..115].copy_from_slice(b"0000000");
        hdr[116..123].copy_from_slice(b"0000000");
        let size_str = format!("{:011o}", content.len());
        hdr[124..135].copy_from_slice(size_str.as_bytes());
        hdr[136..147].copy_from_slice(b"00000000000");
        hdr[148..156].fill(b' ');
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let chksum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
        let chksum_str = format!("{chksum:06o}\0 ");
        hdr[148..156].copy_from_slice(chksum_str.as_bytes());

        let mut buf = Vec::with_capacity(512 + 512 + 1024);
        buf.extend_from_slice(&hdr);
        buf.extend_from_slice(content);
        let rem = content.len() % 512;
        if rem != 0 {
            buf.resize(buf.len() + (512 - rem), 0);
        }
        buf.resize(buf.len() + 1024, 0);
        buf
    }

    #[test]
    fn rejects_zip_slip_traversal_entries() {
        for safe in [
            "hello.txt",
            "dir/file.txt",
            "./rel/path",
            "a..b/c",
            "dir/..hidden",
        ] {
            assert!(
                validate_entry_path(safe).is_ok(),
                "{safe} должен быть разрешён"
            );
        }
        for bad in [
            "../escape.txt",
            "a/../../escape.txt",
            "/tmp/evil",
            "\\windows\\evil",
            "C:\\Windows\\win.ini",
            "C:/evil.txt",
            "bad\0name.txt",
            "a\\..\\escape.txt",
        ] {
            let err = validate_entry_path(bad).unwrap_err().to_string();
            assert!(
                err.contains("Архив содержит небезопасный путь"),
                "{bad}: {err}"
            );
        }

        let base = std::env::temp_dir().join(format!("conchy-zipslip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let evil_tar = base.join("evil.tar");
        fs::write(&evil_tar, build_single_entry_tar("../escape.txt", b"pwned")).unwrap();

        let out_dir = base.join("out");
        let err = extract_archive(&evil_tar, &out_dir)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Архив содержит небезопасный путь"),
            "ожидалась ошибка zip-slip, получили: {err}"
        );
        assert!(!base.join("escape.txt").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn handles_colon_in_archive_filename() {
        let base = std::env::temp_dir().join(format!("conchy-colon-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(src_dir.join("note.txt"), "colon-ok").unwrap();

        let archive_path = base.join("backup-10:30.tar.gz");
        create_archive(&[src_dir.join("note.txt")], &archive_path).unwrap();
        assert!(archive_path.is_file());

        let out_dir = base.join("out");
        extract_archive(&archive_path, &out_dir).unwrap();
        assert_eq!(
            fs::read_to_string(out_dir.join("note.txt")).unwrap(),
            "colon-ok"
        );
        fs::remove_dir_all(&base).unwrap();
    }
}
