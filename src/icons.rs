//! Поиск иконок по спецификации freedesktop Icon Theme.
//!
//! Тема берётся из `~/.config/gtk-3.0/settings.ini` (`gtk-icon-theme-name`),
//! как у GTK-программ, иначе Adwaita. Цепочка наследования (`Inherits`)
//! заканчивается темой hicolor. Найденные пути кешируются.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

#[derive(Debug)]
struct SubDirSlot {
    dir: PathBuf,
    min: u32,
    max: u32,
    scalable: bool,
    /// Карта `имя_без_расширения -> "svg" | "png"`, заполняется лениво одним `read_dir`.
    files: OnceLock<HashMap<String, &'static str>>,
}

impl SubDirSlot {
    /// Лениво индексирует каталог целиком (один `read_dir`) и ищет иконку в памяти.
    /// Используется для каталогов точного размера, к которым идут сотни обращений.
    fn lookup_cached(&self, name: &str) -> Option<PathBuf> {
        let map = self.files.get_or_init(|| scan_dir(&self.dir));
        let ext = map.get(name)?;
        Some(self.dir.join(format!("{name}.{ext}")))
    }

    /// Быстрая точечная проверка для каталогов «не того» размера: если каталог уже
    /// проиндексирован — берёт из карты, иначе не читает десятки тысяч чужих файлов.
    fn lookup_probe(&self, name: &str) -> Option<PathBuf> {
        if let Some(map) = self.files.get() {
            let ext = map.get(name)?;
            return Some(self.dir.join(format!("{name}.{ext}")));
        }
        for ext in ["svg", "png"] {
            let p = self.dir.join(format!("{name}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }
}

fn scan_dir(dir: &Path) -> HashMap<String, &'static str> {
    let mut map = HashMap::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return map;
    };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        let (stem, ext) = if let Some(stem) = s.strip_suffix(".svg") {
            (stem, "svg")
        } else if let Some(stem) = s.strip_suffix(".png") {
            (stem, "png")
        } else {
            continue;
        };
        // Предпочитаем svg поверх png, если в одном каталоге есть оба файла.
        match map.get_mut(stem) {
            Some(existing) => {
                if ext == "svg" {
                    *existing = "svg";
                }
            }
            None => {
                map.insert(stem.to_string(), ext);
            }
        }
    }
    map
}

#[derive(Debug)]
struct Theme {
    slots: Vec<SubDirSlot>,
}

#[derive(Debug, Default)]
pub struct Icons {
    name: String,
    chain: Vec<Theme>,
    /// Иконки вне тем (`/usr/share/pixmaps`).
    fallback: Vec<PathBuf>,
    cache: Mutex<HashMap<(String, u32), Option<PathBuf>>>,
}

static CURRENT: RwLock<Option<Arc<Icons>>> = RwLock::new(None);

/// Текущая тема. При первом обращении — тема GTK пользователя.
pub fn icons() -> Arc<Icons> {
    if let Some(i) = CURRENT.read().unwrap().as_ref() {
        return i.clone();
    }
    let mut w = CURRENT.write().unwrap();
    w.get_or_insert_with(|| Arc::new(Icons::load(&user_theme_name(), &base_dirs())))
        .clone()
}

/// Меняет тему (из `files.kdl`). `None` — тема GTK пользователя. Возвращает `true`, если сменилась.
pub fn set_theme(name: Option<&str>) -> bool {
    let name = name.map(str::to_string).unwrap_or_else(user_theme_name);
    if CURRENT
        .read()
        .unwrap()
        .as_ref()
        .is_some_and(|i| i.name == name)
    {
        return false;
    }
    let mut w = CURRENT.write().unwrap();
    if w.as_ref().is_some_and(|i| i.name == name) {
        return false;
    }
    *w = Some(Arc::new(Icons::load(&name, &base_dirs())));
    true
}

fn base_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        v.push(home.join(".icons"));
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"));
        v.push(data.join("icons"));
    }
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let sys = if sys.is_empty() {
        "/usr/local/share:/usr/share".to_string()
    } else {
        sys
    };
    v.extend(
        sys.split(':')
            .filter(|s| !s.is_empty())
            .map(|d| PathBuf::from(d).join("icons")),
    );
    v
}

fn user_theme_name() -> String {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let conf = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    for f in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
        if let Ok(s) = fs::read_to_string(conf.join(f)) {
            for line in s.lines() {
                if let Some((k, v)) = line.split_once('=')
                    && k.trim() == "gtk-icon-theme-name"
                {
                    return v.trim().trim_matches('"').to_string();
                }
            }
        }
    }
    "Adwaita".into()
}

impl Icons {
    pub fn load(theme: &str, bases: &[PathBuf]) -> Self {
        let mut chain = Vec::new();
        let mut queue = vec![theme.to_string()];
        while let Some(name) = queue.first().cloned() {
            queue.remove(0);
            if chain.iter().any(|(n, _): &(String, Theme)| *n == name) {
                continue;
            }
            let Some((theme, inherits)) = load_theme(&name, bases) else {
                continue;
            };
            chain.push((name, theme));
            queue.extend(inherits);
        }
        if !chain.iter().any(|(n, _)| n == "hicolor")
            && let Some((t, _)) = load_theme("hicolor", bases)
        {
            chain.push(("hicolor".into(), t));
        }
        let fallback = bases
            .iter()
            .filter_map(|b| b.parent().map(|p| p.join("pixmaps")))
            .filter(|p| p.is_dir())
            .collect();
        Icons {
            name: theme.to_string(),
            chain: chain.into_iter().map(|(_, t)| t).collect(),
            fallback,
            cache: Mutex::default(),
        }
    }

    /// Первая найденная иконка из списка имён (от точного к общему) для размера `size`.
    pub fn lookup(&self, names: &[impl AsRef<str>], size: u32) -> Option<PathBuf> {
        let key = (
            names
                .iter()
                .map(|n| n.as_ref())
                .collect::<Vec<_>>()
                .join("|"),
            size,
        );
        if let Some(hit) = self.cache.lock().unwrap().get(&key) {
            return hit.clone();
        }
        let found = self.find(names, size);
        self.cache.lock().unwrap().insert(key, found.clone());
        found
    }

    fn find(&self, names: &[impl AsRef<str>], size: u32) -> Option<PathBuf> {
        // По спецификации: сначала все имена в теме, потом в родителях.
        for theme in &self.chain {
            for name in names {
                if let Some(p) = find_in_theme(theme, name.as_ref(), size) {
                    return Some(p);
                }
            }
        }
        for name in names {
            for dir in &self.fallback {
                for ext in ["svg", "png"] {
                    let p = dir.join(format!("{}.{ext}", name.as_ref()));
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
        None
    }
}

fn load_theme(name: &str, bases: &[PathBuf]) -> Option<(Theme, Vec<String>)> {
    let roots: Vec<PathBuf> = bases
        .iter()
        .map(|b| b.join(name))
        .filter(|p| p.is_dir())
        .collect();
    let index = roots
        .iter()
        .find_map(|r| fs::read_to_string(r.join("index.theme")).ok())?;
    let mut inherits = Vec::new();
    let mut listed = Vec::new();
    let mut sections: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut cur = String::new();
    for line in index.lines().map(str::trim) {
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            cur = s.to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if cur == "Icon Theme" {
            match k {
                "Inherits" => inherits = v.split(',').map(|s| s.trim().to_string()).collect(),
                "Directories" | "ScaledDirectories" => {
                    listed.extend(v.split(',').map(|s| s.trim().to_string()))
                }
                _ => {}
            }
        } else {
            sections
                .entry(cur.clone())
                .or_default()
                .insert(k.to_string(), v.to_string());
        }
    }
    let mut slots = Vec::new();
    for d in listed.into_iter().filter(|d| !d.is_empty()) {
        let Some(s) = sections.get(&d) else {
            continue;
        };
        if s.get("Scale").is_some_and(|v| v != "1") {
            continue;
        }
        let Some(size) = s.get("Size").and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        let kind = s.get("Type").map(String::as_str).unwrap_or("Threshold");
        let num = |k: &str, default: u32| s.get(k).and_then(|v| v.parse().ok()).unwrap_or(default);
        let (min, max) = match kind {
            "Fixed" => (size, size),
            "Scalable" => (num("MinSize", size), num("MaxSize", size)),
            _ => {
                let t = num("Threshold", 2);
                (size.saturating_sub(t), size + t)
            }
        };
        let scalable = kind == "Scalable";
        for root in &roots {
            let dir = root.join(&d);
            if dir.is_dir() {
                slots.push(SubDirSlot {
                    dir,
                    min,
                    max,
                    scalable,
                    files: OnceLock::new(),
                });
            }
        }
    }
    Some((Theme { slots }, inherits))
}

fn find_in_theme(theme: &Theme, name: &str, size: u32) -> Option<PathBuf> {
    // Первый проход: только каталоги, в диапазон которых попадает запрошенный размер.
    for slot in &theme.slots {
        if (slot.min..=slot.max).contains(&size)
            && let Some(p) = slot.lookup_cached(name)
        {
            return Some(p);
        }
    }
    // Второй проход: оставшиеся каталоги по минимальному расстоянию до `size`.
    let mut candidates: Vec<(u32, usize)> = theme
        .slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| !(slot.min..=slot.max).contains(&size))
        .map(|(idx, slot)| {
            let dist = if size < slot.min {
                slot.min - size
            } else {
                size.saturating_sub(slot.max)
            };
            // Вектор масштабируется без потерь: при равном расстоянии он лучше.
            let dist = if slot.scalable { dist / 2 } else { dist };
            (dist, idx)
        })
        .collect();
    candidates.sort_by_key(|&(dist, _)| dist);
    for (_, idx) in candidates {
        if let Some(p) = theme.slots[idx].lookup_probe(name) {
            return Some(p);
        }
    }
    None
}

/// Путь к символьной (одноцветной) иконке для кнопок: `go-previous` → `.../go-previous-symbolic.svg`.
pub fn symbolic(name: &str) -> Option<PathBuf> {
    icons().lookup(&[format!("{name}-symbolic")], 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_in_theme_and_parent() {
        let base = std::env::temp_dir().join(format!("conchy-icons-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mk = |theme: &str, index: &str, files: &[&str]| {
            let root = base.join(theme);
            fs::create_dir_all(&root).unwrap();
            fs::write(root.join("index.theme"), index).unwrap();
            for f in files {
                let p = root.join(f);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, "<svg/>").unwrap();
            }
        };
        mk(
            "Child",
            "[Icon Theme]\nInherits=Parent\nDirectories=16x16/places,scalable/places\n\
             [16x16/places]\nSize=16\nType=Fixed\n[scalable/places]\nSize=128\nMinSize=8\nMaxSize=512\nType=Scalable\n",
            &["scalable/places/folder.svg", "16x16/places/user-home.svg"],
        );
        mk(
            "Parent",
            "[Icon Theme]\nDirectories=48x48/mimetypes\n[48x48/mimetypes]\nSize=48\nType=Threshold\n",
            &["48x48/mimetypes/image-png.svg"],
        );
        let icons = Icons::load("Child", std::slice::from_ref(&base));
        let f = icons.lookup(&["folder"], 16).unwrap();
        assert!(f.ends_with("Child/scalable/places/folder.svg"));
        assert!(
            icons
                .lookup(&["user-home"], 16)
                .unwrap()
                .ends_with("16x16/places/user-home.svg")
        );
        assert!(
            icons
                .lookup(&["nope", "image-png"], 16)
                .unwrap()
                .ends_with("Parent/48x48/mimetypes/image-png.svg")
        );
        assert_eq!(icons.lookup(&["nope"], 16), None);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn prefers_exact_size_and_svg_over_png() {
        let base = std::env::temp_dir().join(format!("conchy-icons-exact-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("Theme");
        fs::create_dir_all(&root).unwrap();
        // 48x48 стоит раньше 16x16 в Directories, но для size=16 должен победить 16x16.
        fs::write(
            root.join("index.theme"),
            "[Icon Theme]\nDirectories=48x48/apps,16x16/apps,32x32/apps\n\
             [48x48/apps]\nSize=48\nType=Fixed\n\
             [16x16/apps]\nSize=16\nType=Fixed\n\
             [32x32/apps]\nSize=32\nType=Fixed\n",
        )
        .unwrap();
        for f in [
            "48x48/apps/app.png",
            "16x16/apps/app.png",
            "16x16/apps/both.png",
            "16x16/apps/both.svg",
            "32x32/apps/only32.png",
            "48x48/apps/only32.png",
        ] {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "data").unwrap();
        }

        let icons = Icons::load("Theme", std::slice::from_ref(&base));
        // Точное совпадение размера побеждает более ранний несовпадающий каталог.
        assert!(
            icons
                .lookup(&["app"], 16)
                .unwrap()
                .ends_with("16x16/apps/app.png")
        );
        // В одном каталоге svg предпочтительнее png.
        assert!(
            icons
                .lookup(&["both"], 16)
                .unwrap()
                .ends_with("16x16/apps/both.svg")
        );
        // Без точного совпадения выбирается ближайший размер (32 ближе к 16, чем 48).
        assert!(
            icons
                .lookup(&["only32"], 16)
                .unwrap()
                .ends_with("32x32/apps/only32.png")
        );
        fs::remove_dir_all(&base).unwrap();
    }
}
