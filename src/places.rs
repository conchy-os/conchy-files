//! Боковая панель: «Места» (домашняя папка, XDG-папки, закладки GTK) и
//! «Устройства» (смонтированные разделы со свободным местом).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static BOOKMARK_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Dir(PathBuf),
    Trash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    pub target: Target,
    /// Имя иконки темы.
    pub icon: String,
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/".into())
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
}

/// Папки из `~/.config/user-dirs.dirs`: (ключ без `XDG_`/`_DIR`, путь).
pub fn user_dirs() -> Vec<(String, PathBuf)> {
    let Ok(s) = fs::read_to_string(config_dir().join("user-dirs.dirs")) else {
        return Vec::new();
    };
    parse_user_dirs(&s, &home())
}

fn parse_user_dirs(s: &str, home: &Path) -> Vec<(String, PathBuf)> {
    s.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            let key = k
                .trim()
                .strip_prefix("XDG_")?
                .strip_suffix("_DIR")?
                .to_string();
            let v = v.trim().trim_matches('"');
            let path = match v.strip_prefix("$HOME") {
                Some(rest) => home.join(rest.trim_start_matches('/')),
                None => PathBuf::from(v),
            };
            // Папка, совпадающая с домашней, по спецификации значит «не задана».
            (path != home).then_some((key, path))
        })
        .collect()
}

/// Путь к файлу закладок GTK (`~/.config/gtk-3.0/bookmarks`).
pub fn bookmarks_path() -> PathBuf {
    config_dir().join("gtk-3.0/bookmarks")
}

/// Закладки GTK (`~/.config/gtk-3.0/bookmarks`) — те же, что у Thunar и Nautilus.
pub fn bookmarks() -> Vec<Place> {
    let Ok(s) = fs::read_to_string(bookmarks_path()) else {
        return Vec::new();
    };
    parse_bookmarks(&s)
}

/// Проверяет, есть ли `path` в закладках GTK.
pub fn is_bookmarked(path: &Path) -> bool {
    is_bookmarked_in(&bookmarks_path(), path)
}

/// Добавляет папку в закладки GTK (без дубликатов, атомарная запись).
pub fn add_bookmark(path: &Path, label: Option<&str>) -> io::Result<()> {
    add_bookmark_in(&bookmarks_path(), path, label)
}

/// Удаляет папку из закладок GTK.
pub fn remove_bookmark(path: &Path) -> io::Result<()> {
    remove_bookmark_in(&bookmarks_path(), path)
}

/// Меняет подпись закладки (пустая строка сбрасывает на имя папки).
pub fn rename_bookmark(path: &Path, new_label: &str) -> io::Result<()> {
    rename_bookmark_in(&bookmarks_path(), path, new_label)
}

/// Сдвигает закладку вверх (`delta < 0`) или вниз (`delta > 0`).
pub fn move_bookmark(path: &Path, delta: isize) -> io::Result<()> {
    move_bookmark_in(&bookmarks_path(), path, delta)
}

fn normalize_bookmark_path(path: &Path) -> PathBuf {
    let s = path.as_os_str();
    if s == "/" {
        return PathBuf::from("/");
    }
    let trimmed = path.to_string_lossy();
    let trimmed = trimmed.trim_end_matches('/');
    if trimmed.is_empty() {
        PathBuf::from("/")
    } else {
        PathBuf::from(trimmed)
    }
}

fn encode_bookmark_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

fn sanitize_label(label: &str) -> Option<String> {
    let clean: String = label.chars().filter(|&c| c != '\r' && c != '\n').collect();
    let t = clean.trim();
    (!t.is_empty()).then(|| t.to_string())
}

#[derive(Debug, Clone)]
struct BookmarkEntry {
    raw: String,
    local_path: Option<PathBuf>,
}

impl BookmarkEntry {
    fn from_local(path: &Path, label: Option<&str>) -> Self {
        let norm = normalize_bookmark_path(path);
        let uri = encode_bookmark_uri(&norm);
        let raw = match label.and_then(sanitize_label) {
            Some(l) => format!("{uri} {l}"),
            None => uri,
        };
        BookmarkEntry {
            raw,
            local_path: Some(norm),
        }
    }
}

fn read_bookmark_entries(file: &Path) -> Vec<BookmarkEntry> {
    let Ok(text) = fs::read_to_string(file) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let uri = trimmed.split_once(' ').map_or(trimmed, |(u, _)| u);
        let local_path = uri.strip_prefix("file://").map(|rest| {
            let bytes = crate::percent_decode(rest);
            let decoded = String::from_utf8_lossy(&bytes);
            normalize_bookmark_path(Path::new(decoded.as_ref()))
        });
        out.push(BookmarkEntry {
            raw: trimmed.to_string(),
            local_path,
        });
    }
    out
}

fn write_bookmark_entries(file: &Path, entries: &[BookmarkEntry]) -> io::Result<()> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut buf = String::new();
    for e in entries {
        buf.push_str(&e.raw);
        buf.push('\n');
    }
    let seq = BOOKMARK_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = file.with_extension(format!("tmp-{}-{seq}", std::process::id()));
    if let Err(e) = fs::write(&tmp, buf) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, file)
}

fn is_bookmarked_in(file: &Path, path: &Path) -> bool {
    let target = normalize_bookmark_path(path);
    read_bookmark_entries(file)
        .iter()
        .any(|e| e.local_path.as_deref() == Some(target.as_path()))
}

fn add_bookmark_in(file: &Path, path: &Path, label: Option<&str>) -> io::Result<()> {
    let target = normalize_bookmark_path(path);
    let mut entries = read_bookmark_entries(file);
    let mut seen = false;
    let mut deduped = Vec::with_capacity(entries.len() + 1);
    for e in entries.drain(..) {
        if e.local_path.as_deref() == Some(target.as_path()) {
            if !seen {
                seen = true;
                if label.is_some() {
                    deduped.push(BookmarkEntry::from_local(&target, label));
                } else {
                    deduped.push(e);
                }
            }
        } else {
            deduped.push(e);
        }
    }
    if !seen {
        deduped.push(BookmarkEntry::from_local(&target, label));
    }
    write_bookmark_entries(file, &deduped)
}

fn remove_bookmark_in(file: &Path, path: &Path) -> io::Result<()> {
    let target = normalize_bookmark_path(path);
    let mut entries = read_bookmark_entries(file);
    entries.retain(|e| e.local_path.as_deref() != Some(target.as_path()));
    write_bookmark_entries(file, &entries)
}

fn rename_bookmark_in(file: &Path, path: &Path, new_label: &str) -> io::Result<()> {
    let target = normalize_bookmark_path(path);
    let mut entries = read_bookmark_entries(file);
    for e in &mut entries {
        if e.local_path.as_deref() == Some(target.as_path()) {
            *e = BookmarkEntry::from_local(&target, Some(new_label));
            break;
        }
    }
    write_bookmark_entries(file, &entries)
}

fn move_bookmark_in(file: &Path, path: &Path, delta: isize) -> io::Result<()> {
    if delta == 0 {
        return Ok(());
    }
    let target = normalize_bookmark_path(path);
    let mut entries = read_bookmark_entries(file);
    let Some(idx) = entries
        .iter()
        .position(|e| e.local_path.as_deref() == Some(target.as_path()))
    else {
        return Ok(());
    };
    let max_idx = entries.len().saturating_sub(1) as isize;
    let new_idx = (idx as isize + delta).clamp(0, max_idx) as usize;
    if new_idx != idx {
        let item = entries.remove(idx);
        entries.insert(new_idx, item);
        write_bookmark_entries(file, &entries)?;
    }
    Ok(())
}

fn parse_bookmarks(s: &str) -> Vec<Place> {
    s.lines()
        .filter_map(|l| {
            let (uri, label) = match l.split_once(' ') {
                Some((u, n)) => (u, Some(n.trim().to_string())),
                None => (l.trim(), None),
            };
            let path = PathBuf::from(
                String::from_utf8_lossy(&crate::percent_decode(uri.strip_prefix("file://")?))
                    .into_owned(),
            );
            let name = label
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| display_name(&path));
            Some(Place {
                name,
                icon: folder_icon(&path),
                target: Target::Dir(path),
            })
        })
        .collect()
}

/// Список «Места»: как у Thunar по умолчанию, плюс закладки или XDG-папки.
/// «Файловая система» — первое из «Устройств» (см. [`mounts`]).
pub fn places() -> Vec<Place> {
    let home = home();
    let dirs = user_dirs();
    let get = |k: &str| {
        dirs.iter()
            .find(|(key, _)| key == k)
            .map(|(_, p)| p.clone())
    };
    let mut v = vec![Place {
        name: display_name(&home),
        target: Target::Dir(home.clone()),
        icon: "user-home".into(),
    }];
    if let Some(d) = get("DESKTOP").filter(|d| d.is_dir()) {
        v.push(Place {
            name: crate::language::tr("Desktop", "Рабочий стол").into(),
            target: Target::Dir(d),
            icon: "user-desktop".into(),
        });
    }
    v.push(Place {
        name: crate::language::tr("Trash", "Корзина").into(),
        target: Target::Trash,
        icon: "user-trash".into(),
    });
    let marks = bookmarks();
    if marks.is_empty() {
        // Закладок нет — показываем стандартные папки, как xdg-user-dirs-gtk делает при первом входе.
        for k in ["DOCUMENTS", "DOWNLOAD", "MUSIC", "PICTURES", "VIDEOS"] {
            if let Some(d) = get(k).filter(|d| d.is_dir()) {
                v.push(Place {
                    name: display_name(&d),
                    icon: folder_icon(&d),
                    target: Target::Dir(d),
                });
            }
        }
    } else {
        v.extend(marks);
    }
    v
}

/// Иконка папки: для XDG-папок — своя (`folder-download`), иначе обычная.
pub fn folder_icon(path: &Path) -> String {
    if path == home() {
        return "user-home".into();
    }
    let icon = user_dirs()
        .into_iter()
        .find(|(_, p)| p == path)
        .map(|(k, _)| match k.as_str() {
            "DESKTOP" => "user-desktop",
            "DOWNLOAD" => "folder-download",
            "DOCUMENTS" => "folder-documents",
            "MUSIC" => "folder-music",
            "PICTURES" => "folder-pictures",
            "VIDEOS" => "folder-videos",
            "TEMPLATES" => "folder-templates",
            "PUBLICSHARE" => "folder-publicshare",
            "PROJECTS" => "folder-projects",
            _ => "folder",
        });
    icon.unwrap_or("folder").into()
}

pub fn display_name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub device: String,
    pub mount_point: PathBuf,
    pub fs_type: String,
    pub name: String,
    pub total: u64,
    pub free: u64,
    pub removable: bool,
}

impl Mount {
    pub fn used_fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (1.0 - self.free as f64 / self.total as f64) as f32
        }
    }

    pub fn icon(&self) -> &'static str {
        if self.removable {
            "drive-removable-media"
        } else {
            "drive-harddisk"
        }
    }
}

/// «Устройства»: первой идёт «Файловая система» (корень), затем разделы по правилу GIO —
/// устройства `/dev/*`, смонтированные в `/media`, `/run/media`, `/mnt` или внутри домашней папки.
pub fn mounts() -> Vec<Mount> {
    let Ok(s) = fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    let home = home();
    let mut out: Vec<Mount> = Vec::new();
    let all = parse_mountinfo(&s);
    // У корня берём последнюю запись: она перекрывает ранние (initramfs и т. п.).
    if let Some(root) = all.iter().rev().find(|m| m.1 == Path::new("/")) {
        let (total, free) = statvfs(Path::new("/")).unwrap_or((0, 0));
        out.push(Mount {
            device: root.0.clone(),
            mount_point: "/".into(),
            fs_type: root.2.clone(),
            name: crate::language::tr("File system", "Файловая система").into(),
            total,
            free,
            removable: false,
        });
    }
    for m in all {
        let mp = &m.1;
        let visible = m.0.starts_with("/dev/")
            && (mp.starts_with("/media/")
                || mp.starts_with("/run/media/")
                || mp.starts_with("/mnt/")
                || (mp.starts_with(&home) && *mp != home));
        // btrfs и bind-монтирования дают одно устройство несколько раз — берём первое.
        if !visible || out.iter().any(|o| o.device == m.0) {
            continue;
        }
        let (total, free) = statvfs(mp).unwrap_or((0, 0));
        out.push(Mount {
            name: display_name(mp),
            removable: is_removable(&m.0),
            device: m.0,
            mount_point: m.1,
            fs_type: m.2,
            total,
            free,
        });
    }
    out
}

/// Раздел, на котором лежит `path`: (устройство, точка монтирования).
/// Берётся самая длинная подходящая точка монтирования.
pub fn mount_of(path: &Path) -> Option<(String, PathBuf)> {
    let s = fs::read_to_string("/proc/self/mountinfo").ok()?;
    parse_mountinfo(&s)
        .into_iter()
        .filter(|m| path.starts_with(&m.1))
        .max_by_key(|m| m.1.as_os_str().len())
        .map(|m| (m.0, m.1))
}

/// (устройство, точка монтирования, тип ФС) из `/proc/self/mountinfo`.
fn parse_mountinfo(s: &str) -> Vec<(String, PathBuf, String)> {
    s.lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let mp = left.split(' ').nth(4)?;
            let mut r = right.split(' ');
            let fs_type = r.next()?.to_string();
            let device = unescape_octal(r.next()?);
            Some((device, PathBuf::from(unescape_octal(mp)), fs_type))
        })
        .collect()
}

/// В mountinfo пробелы и прочее записаны как `\040`.
fn unescape_octal(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Съёмное ли устройство: `/sys/block/<диск>/removable` или USB в пути устройства.
fn is_removable(dev: &str) -> bool {
    let Ok(real) = fs::canonicalize(dev) else {
        return false;
    };
    let Some(name) = real.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let sys = PathBuf::from("/sys/class/block").join(name);
    let disk = match fs::read_link(&sys) {
        // Для раздела (`sda1`) родитель в sysfs — сам диск (`sda`).
        Ok(link) if sys.join("partition").exists() => link
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_owned()),
        Ok(_) => Some(name.into()),
        Err(_) => None,
    };
    let Some(disk) = disk else { return false };
    let base = PathBuf::from("/sys/block").join(&disk);
    let removable = fs::read_to_string(base.join("removable")).is_ok_and(|s| s.trim() == "1");
    let usb = fs::canonicalize(&base).is_ok_and(|p| p.to_string_lossy().contains("/usb"));
    removable || usb
}

/// (всего, свободно для пользователя) в байтах.
pub fn statvfs(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let f = st.f_frsize as u64;
    Some((st.f_blocks as u64 * f, st.f_bavail as u64 * f))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_files() {
        let home = Path::new("/home/u");
        let dirs = parse_user_dirs(
            "# c\nXDG_DESKTOP_DIR=\"$HOME/Рабочий стол\"\nXDG_DOWNLOAD_DIR=\"/data/dl\"\nXDG_MUSIC_DIR=\"$HOME/\"\n",
            home,
        );
        assert_eq!(
            dirs,
            vec![
                ("DESKTOP".into(), PathBuf::from("/home/u/Рабочий стол")),
                ("DOWNLOAD".into(), PathBuf::from("/data/dl")),
            ]
        );

        let b = parse_bookmarks(
            "file:///home/u/%D0%9F%D1%80%D0%BE%D0%B5%D0%BA%D1%82%D1%8B\nfile:///srv/x Сервер\nsftp://host/\n",
        );
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].name, "Проекты");
        assert_eq!(b[1].name, "Сервер");
        assert_eq!(b[1].target, Target::Dir("/srv/x".into()));
    }

    #[test]
    fn parses_mountinfo() {
        let s = "36 35 0:31 / / rw - btrfs /dev/nvme0n1p2 rw\n\
                 90 36 8:17 / /run/media/u/My\\040Disk rw,nosuid - exfat /dev/sdb1 rw\n";
        let m = parse_mountinfo(s);
        assert_eq!(
            m[1],
            (
                "/dev/sdb1".into(),
                PathBuf::from("/run/media/u/My Disk"),
                "exfat".into()
            )
        );
        assert!(statvfs(Path::new("/")).is_some_and(|(t, _)| t > 0));
    }

    #[test]
    fn bookmarks_crud_roundtrip() {
        let d = std::env::temp_dir().join(format!("conchy-bookmarks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let file = d.join("gtk-3.0/bookmarks");

        let p1 = Path::new("/home/u/Мои проекты");
        let p2 = Path::new("/srv/data");
        let p3 = Path::new("/tmp/work");

        assert!(!is_bookmarked_in(&file, p1));
        add_bookmark_in(&file, p1, None).unwrap();
        add_bookmark_in(&file, p2, Some("Сервер")).unwrap();
        // Повторное добавление не создаёт дубликат.
        add_bookmark_in(&file, p1, None).unwrap();
        add_bookmark_in(&file, p3, None).unwrap();

        assert!(is_bookmarked_in(&file, p1));
        assert!(is_bookmarked_in(&file, Path::new("/home/u/Мои проекты/")));
        let parsed = parse_bookmarks(&fs::read_to_string(&file).unwrap());
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].name, "Мои проекты");
        assert_eq!(parsed[0].target, Target::Dir(p1.to_path_buf()));
        assert_eq!(parsed[1].name, "Сервер");
        assert_eq!(parsed[2].name, "work");

        // Переименование.
        rename_bookmark_in(&file, p2, "Хранилище").unwrap();
        let parsed = parse_bookmarks(&fs::read_to_string(&file).unwrap());
        assert_eq!(parsed[1].name, "Хранилище");

        // Перемещение вверх.
        move_bookmark_in(&file, p3, -2).unwrap();
        let parsed = parse_bookmarks(&fs::read_to_string(&file).unwrap());
        assert_eq!(parsed[0].target, Target::Dir(p3.to_path_buf()));

        // Удаление.
        remove_bookmark_in(&file, p2).unwrap();
        assert!(!is_bookmarked_in(&file, p2));
        let parsed = parse_bookmarks(&fs::read_to_string(&file).unwrap());
        assert_eq!(parsed.len(), 2);

        fs::remove_dir_all(&d).unwrap();
    }
}
