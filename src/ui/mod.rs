//! Окно conchy-files в стиле Thunar: панель пути, боковая панель «Места»
//! и «Устройства», список файлов и строка состояния.

mod actions;
mod appchooser;
mod devices;
mod dialogs;
mod dnd;
mod field;
mod grid;
mod network;
mod openwith;
mod panel;
mod picker;
mod search;
mod view;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use conchy_files::dir::{self, Entry, Sort, SortKey, TrashInfo};
use conchy_files::model::human_size;
use conchy_files::places::{self, Mount, Place, Target};
use conchy_files::settings::{FilesConfig, FolderSize, Settings, SortBy};
use conchy_files::{icons, mime, trash, watch};
use futures::StreamExt;
use gpui::{
    App, Context, FocusHandle, KeyBinding, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent,
    NavigationDirection, ScrollStrategy, Task, Timer, UniformListScrollHandle, Window, actions,
    div, prelude::*, px, rgb,
};

pub use appchooser::{cancel_app_chooser, open_app_chooser, update_app_choices};
pub use picker::{cancel_pick, open_picker};

use actions::{Clip, Job};
use dialogs::{Dialog, Menu};
use field::TextField;

actions!(
    conchy_files,
    [
        SelectNext,
        SelectPrev,
        ExtendNext,
        ExtendPrev,
        SelectFirst,
        SelectLast,
        PageDown,
        PageUp,
        OpenSelected,
        GoBack,
        GoForward,
        GoUp,
        GoHome,
        EditLocation,
        ToggleHidden,
        Reload,
        CloseWindow,
        SelectAll,
        Escape,
        CutFiles,
        CopyFiles,
        PasteFiles,
        RenameItem,
        NewFolder,
        TrashFiles,
        DeleteFiles,
        Undo,
        TogglePanel,
        ShowPanel,
        StartSearch,
        Redo,
        ViewIcons,
        ViewList,
        ViewCompact,
        SelectLeft,
        SelectRight,
        NewTab,
        CloseTab,
        NextTab,
        PrevTab,
        ToggleBookmark
    ]
);

const CTX: &str = "FilesView";
/// Пока вводится текст (диалог или путь), привязки окна не срабатывают.
const CTX_TEXT: &str = "FilesText";

/// Клавиши Thunar 4.20.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, Some(CTX)),
        KeyBinding::new("up", SelectPrev, Some(CTX)),
        KeyBinding::new("shift-down", ExtendNext, Some(CTX)),
        KeyBinding::new("shift-up", ExtendPrev, Some(CTX)),
        KeyBinding::new("home", SelectFirst, Some(CTX)),
        KeyBinding::new("end", SelectLast, Some(CTX)),
        KeyBinding::new("pagedown", PageDown, Some(CTX)),
        KeyBinding::new("pageup", PageUp, Some(CTX)),
        KeyBinding::new("enter", OpenSelected, Some(CTX)),
        KeyBinding::new("backspace", GoBack, Some(CTX)),
        KeyBinding::new("alt-left", GoBack, Some(CTX)),
        KeyBinding::new("alt-right", GoForward, Some(CTX)),
        KeyBinding::new("alt-up", GoUp, Some(CTX)),
        KeyBinding::new("alt-home", GoHome, Some(CTX)),
        KeyBinding::new("ctrl-l", EditLocation, Some(CTX)),
        KeyBinding::new("alt-d", EditLocation, Some(CTX)),
        KeyBinding::new("ctrl-h", ToggleHidden, Some(CTX)),
        KeyBinding::new("f5", Reload, Some(CTX)),
        KeyBinding::new("ctrl-r", Reload, Some(CTX)),
        KeyBinding::new("ctrl-q", CloseWindow, Some(CTX)),
        KeyBinding::new("ctrl-w", CloseTab, Some(CTX)),
        KeyBinding::new("ctrl-t", NewTab, Some(CTX)),
        KeyBinding::new("ctrl-tab", NextTab, Some(CTX)),
        KeyBinding::new("ctrl-shift-tab", PrevTab, Some(CTX)),
        KeyBinding::new("ctrl-d", ToggleBookmark, Some(CTX)),
        KeyBinding::new("ctrl-a", SelectAll, Some(CTX)),
        KeyBinding::new("escape", Escape, Some(CTX)),
        KeyBinding::new("ctrl-x", CutFiles, Some(CTX)),
        KeyBinding::new("ctrl-c", CopyFiles, Some(CTX)),
        KeyBinding::new("ctrl-insert", CopyFiles, Some(CTX)),
        KeyBinding::new("ctrl-v", PasteFiles, Some(CTX)),
        KeyBinding::new("shift-insert", PasteFiles, Some(CTX)),
        KeyBinding::new("f2", RenameItem, Some(CTX)),
        KeyBinding::new("ctrl-shift-n", NewFolder, Some(CTX)),
        KeyBinding::new("delete", TrashFiles, Some(CTX)),
        KeyBinding::new("shift-delete", DeleteFiles, Some(CTX)),
        KeyBinding::new("ctrl-z", Undo, Some(CTX)),
        // Нижняя панель: анализ места и свойства (в Thunar Alt+Enter — «Свойства»).
        KeyBinding::new("ctrl-i", TogglePanel, Some(CTX)),
        KeyBinding::new("alt-enter", ShowPanel, Some(CTX)),
        KeyBinding::new("ctrl-f", StartSearch, Some(CTX)),
        KeyBinding::new("ctrl-shift-z", Redo, Some(CTX)),
        KeyBinding::new("ctrl-y", Redo, Some(CTX)),
        KeyBinding::new("ctrl-1", ViewIcons, Some(CTX)),
        KeyBinding::new("ctrl-2", ViewList, Some(CTX)),
        KeyBinding::new("ctrl-3", ViewCompact, Some(CTX)),
        KeyBinding::new("left", SelectLeft, Some(CTX)),
        KeyBinding::new("right", SelectRight, Some(CTX)),
    ]);
}

// Палитра (Tokyo Night, как в стандартных конфигах Conchy).
const BG: u32 = 0x000000;
const PANEL: u32 = 0x101012;
const BORDER: u32 = 0x303034;
const TEXT: u32 = 0xefedeb;
const DIM: u32 = 0xaaa8a6;
const ACCENT: u32 = 0xe0bda6;
const SEL_BG: u32 = 0x392d26;
const DANGER: u32 = 0xeb9289;

/// Строка списка: запись и заранее подготовленные подписи (готовятся в фоне).
pub(crate) struct Row {
    pub entry: Entry,
    pub icon: Option<PathBuf>,
    pub kind: String,
    pub size: String,
    pub date: String,
    pub link_target: Option<String>,
}

impl AsRef<Entry> for Row {
    fn as_ref(&self) -> &Entry {
        &self.entry
    }
}

/// Состояние вкладки: текущее место, история переходов и заголовок.
#[derive(Clone)]
pub(crate) struct TabState {
    pub location: Target,
    pub back: Vec<Target>,
    pub forward: Vec<Target>,
    pub title: String,
}

impl TabState {
    fn new(location: Target) -> Self {
        let title = target_title(&location);
        Self {
            location,
            back: Vec::new(),
            forward: Vec::new(),
            title,
        }
    }
}

pub(crate) fn target_title(target: &Target) -> String {
    match target {
        Target::Dir(p) if p.parent().is_none() => {
            conchy_files::language::tr("File system", "Файловая система").into()
        }
        Target::Dir(p) => places::display_name(p),
        Target::Trash => conchy_files::language::tr("Trash", "Корзина").into(),
    }
}

pub struct FilesWindow {
    glass: bool,
    focus: FocusHandle,
    location: Target,
    back: Vec<Target>,
    forward: Vec<Target>,
    tabs: Vec<TabState>,
    active_tab: usize,

    /// Всё содержимое папки (отсортировано) и индексы видимых строк (без скрытых).
    rows: Vec<Row>,
    visible: Vec<usize>,
    /// Кэш суммы размеров всех строк (для колонки «% от папки» без пересчёта на каждый кадр).
    rows_total_bytes: u64,
    sort: Sort,
    show_hidden: bool,
    loading: bool,
    load_error: Option<String>,
    load_gen: u64,
    _load_task: Option<Task<()>>,
    /// (всего, свободно) на разделе текущей папки.
    space: Option<(u64, u64)>,
    /// Кэш `st_dev` текущей папки (вычисляется в фоне при загрузке, не в `render()`).
    location_dev: Option<u64>,

    /// Выделение по путям: переживает перечитывание папки.
    selected: HashSet<PathBuf>,
    deferred_click: Option<PathBuf>,
    marquee: Option<view::Marquee>,
    cursor: Option<PathBuf>,
    anchor: Option<PathBuf>,
    list_scroll: UniformListScrollHandle,
    typeahead: (String, Instant),

    location_edit: Option<TextField>,
    places: Vec<Place>,
    mounts: Vec<Mount>,
    /// Разделы из UDisks2 (флешки, неподключённые диски, образы).
    volumes: Vec<conchy_files::devices::Volume>,
    /// Кэш `statvfs` (всего, свободно) по `volume.object`, обновляется в фоне.
    volume_spaces: HashMap<String, Option<(u64, u64)>>,
    /// UDisks2 доступен; иначе «Устройства» — только по таблице монтирования.
    udisks: bool,
    /// Устройства, которые сейчас подключаются или извлекаются.
    device_busy: HashSet<String>,
    /// Подключённые сетевые папки (точки монтирования FUSE).
    remotes: Vec<PathBuf>,
    /// Папка закладки, для которой открыто контекстное меню в боковой панели.
    menu_place: Option<PathBuf>,
    /// Установленные программы для «Открыть с помощью» (читаются в фоне).
    apps: Option<Arc<openwith::AppsIndex>>,
    /// Программы, показанные в открытом контекстном меню.
    menu_apps: Vec<conchy_files::apps::App>,
    /// Пользовательские действия из `files.kdl` и пути, к которым откроется действие из меню.
    custom: Vec<conchy_files::uca::CustomAction>,
    menu_targets: Vec<PathBuf>,
    /// Идёт поиск (`Ctrl+F`): в списке находки, а не содержимое папки.
    search: Option<search::SearchState>,
    view_mode: grid::ViewMode,
    /// Плиток в ряду в виде значков (для стрелок вверх-вниз).
    grid_cols: usize,
    thumbs: grid::Thumbs,
    /// Особые иконки XDG-папок (`folder-download` и т. п.).
    special_icons: HashMap<PathBuf, String>,
    _watch: Option<watch::Watch>,
    title: String,

    /// Канал `files` единого конфига Conchy (`~/.config/conchy/files.kdl`).
    settings: Arc<Settings>,
    config: FilesConfig,
    _config_watch: Option<watch::Watch>,
    panel: panel::PanelState,

    clipboard: Option<Arc<Clip>>,
    undo: Vec<conchy_files::ops::Record>,
    redo: Vec<conchy_files::ops::Record>,
    job: Option<Job>,
    dialog: Option<Dialog>,
    menu: Option<Menu>,
    notice: Option<(String, Instant)>,
    /// Режим пикера файлов (портал FileChooser); `None` — обычный файловый менеджер.
    pick: Option<picker::PickState>,
}

impl FilesWindow {
    /// `select_item` — открыть папку, где лежит `start`, и выделить его («Показать в папке»).
    /// Для файла это происходит всегда, как `thunar файл`.
    pub fn new(
        start: PathBuf,
        select_item: bool,
        settings: Arc<Settings>,
        config: FilesConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        dnd::init(window, cx);
        let focus = cx.focus_handle();
        focus.focus(window);
        icons::set_theme(config.icon_theme.as_deref());
        let special_icons = places::user_dirs()
            .into_iter()
            .map(|(_, p)| {
                let icon = places::folder_icon(&p);
                (p, icon)
            })
            .chain([(places::home(), "user-home".to_string())])
            .collect();
        let (location, select) = if start.is_dir() && !select_item {
            (Target::Dir(start), Vec::new())
        } else {
            let parent = start
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(places::home);
            (Target::Dir(parent), vec![start])
        };
        let mut this = Self {
            glass: settings.glass(),
            focus,
            location: location.clone(),
            back: Vec::new(),
            forward: Vec::new(),
            tabs: vec![TabState::new(location.clone())],
            active_tab: 0,
            rows: Vec::new(),
            visible: Vec::new(),
            rows_total_bytes: 0,
            sort: sort_from(&config),
            show_hidden: config.show_hidden,
            loading: false,
            load_error: None,
            load_gen: 0,
            _load_task: None,
            space: None,
            location_dev: None,
            selected: HashSet::new(),
            deferred_click: None,
            marquee: None,
            cursor: None,
            anchor: None,
            list_scroll: UniformListScrollHandle::new(),
            typeahead: (String::new(), Instant::now()),
            location_edit: None,
            places: places::places(),
            mounts: Vec::new(),
            volumes: Vec::new(),
            volume_spaces: HashMap::new(),
            udisks: false,
            device_busy: HashSet::new(),
            remotes: Vec::new(),
            menu_place: None,
            apps: None,
            menu_apps: Vec::new(),
            custom: Vec::new(),
            menu_targets: Vec::new(),
            search: None,
            view_mode: Default::default(),
            grid_cols: 1,
            thumbs: Default::default(),
            special_icons,
            _watch: None,
            title: String::new(),
            settings,
            config,
            _config_watch: None,
            panel: Default::default(),
            clipboard: None,
            undo: Vec::new(),
            redo: Vec::new(),
            job: None,
            dialog: None,
            menu: None,
            notice: None,
            pick: None,
        };
        this.configure_cache(cx);
        this.custom = this.settings.actions();
        // Окно закрывают — дописываем на диск то, что ещё не записано.
        cx.on_release(|this, _| this.flush_cache_now()).detach();
        this.set_location(location, select, cx);
        this.poll_mounts(cx);
        this.watch_devices(cx);
        this.load_apps(cx);
        this.watch_config(cx);
        this
    }

    /// Следит за `~/.config/conchy`: правки руками, `conchy-config set files …` и записи
    /// демона применяются сразу, без перезапуска.
    fn watch_config(&mut self, cx: &mut Context<Self>) {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let Ok(w) = self.settings.watch(move || {
            let _ = tx.unbounded_send(());
        }) else {
            return;
        };
        self._config_watch = Some(w);
        cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                if this.update(cx, |this, cx| this.reload_config(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn reload_config(&mut self, cx: &mut Context<Self>) {
        match self.settings.load() {
            Ok(c) => {
                self.glass = self.settings.glass();
                self.custom = self.settings.actions();
                self.apply_config(c, cx)
            }
            // Ошибка в файле: оставляем прежние настройки и говорим, где искать.
            Err(e) => {
                let first = e.lines().next().unwrap_or_default().to_string();
                self.notice(format!("files.kdl не применён: {first}"), cx);
            }
        }
    }

    fn apply_config(&mut self, c: FilesConfig, cx: &mut Context<Self>) {
        if c == self.config {
            return;
        }
        let old = std::mem::replace(&mut self.config, c);
        let mut reload = old.folder_size != self.config.folder_size;
        let cache_cfg = |c: &FilesConfig| (c.cache_enabled, c.cache_max_mb, c.cache_max_age_days);
        if cache_cfg(&old) != cache_cfg(&self.config) {
            self.configure_cache(cx);
        }
        if old.icon_theme != self.config.icon_theme
            && icons::set_theme(self.config.icon_theme.as_deref())
        {
            reload = true;
        }
        let sort = sort_from(&self.config);
        if sort != self.sort {
            self.sort = sort;
            dir::sort(&mut self.rows, sort);
        }
        if self.config.show_hidden != self.show_hidden {
            self.show_hidden = self.config.show_hidden;
            let hidden: HashSet<PathBuf> = self
                .rows
                .iter()
                .filter(|r| r.entry.is_hidden())
                .map(|r| r.entry.path.clone())
                .collect();
            if !self.show_hidden {
                self.selected.retain(|p| !hidden.contains(p));
            }
        }
        self.rebuild_visible();
        if reload {
            self.reload(cx);
        }
        self.sync_panel(cx);
        self.notice(
            conchy_files::language::tr(
                "Applied files.kdl settings",
                "Настройки из files.kdl применены",
            ),
            cx,
        );
        cx.notify();
    }

    /// Запоминает значения в `files.kdl` (в фоне: запись идёт через D-Bus или файл).
    fn save_settings(&mut self, values: Vec<(&'static str, String)>, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        cx.background_executor()
            .spawn(async move {
                for (k, v) in values {
                    let _ = settings.set(k, &v);
                }
            })
            .detach();
    }

    /// Перечитывает текущее место в фоне. `select` — что выделить после загрузки.
    fn load(&mut self, select: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.load_gen += 1;
        let generation = self.load_gen;
        self.loading = true;
        let target = self.location.clone();
        let tops: Vec<PathBuf> = self.mounts.iter().map(|m| m.mount_point.clone()).collect();
        let sort = self.sort;
        let special = self.special_icons.clone();
        let count_items = self.config.folder_size == FolderSize::Items;
        let job = cx.background_executor().spawn(async move {
            let dev = match &target {
                Target::Dir(p) => {
                    use std::os::unix::fs::MetadataExt;
                    std::fs::metadata(p).ok().map(|m| m.dev())
                }
                Target::Trash => None,
            };
            let rows = read_location(&target, &tops, sort, count_items, &special);
            (rows, dev)
        });
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let (res, dev) = job.await;
            let _ = this.update(cx, |this, cx| {
                if this.load_gen == generation {
                    this.apply_load(res, dev, select);
                    this.apply_deep_sizes();
                    this.refine_types(cx);
                    cx.notify();
                }
            });
        }));
    }

    /// Уточняет в фоне типы файлов без говорящего имени (по первым байтам):
    /// список уже показан, а `/usr/bin` на холодном диске читался бы секунды.
    fn refine_types(&mut self, cx: &mut Context<Self>) {
        let generation = self.load_gen;
        let todo: Vec<(PathBuf, String)> = self
            .rows
            .iter()
            .filter(|r| !r.entry.is_dir && !r.entry.broken && mime::needs_sniff(&r.entry.mime))
            .map(|r| (r.entry.path.clone(), r.entry.mime.clone()))
            .collect();
        if todo.is_empty() {
            return;
        }
        let job = cx.background_executor().spawn(async move {
            todo.into_iter()
                .filter_map(|(p, old)| {
                    let m = mime::sniff(&p);
                    (m != old).then(|| (p, m.to_string()))
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let found = job.await;
            let _ = this.update(cx, |this, cx| {
                if this.load_gen != generation || found.is_empty() {
                    return;
                }
                let found: HashMap<PathBuf, String> = found.into_iter().collect();
                for r in &mut this.rows {
                    if let Some(m) = found.get(&r.entry.path) {
                        r.entry.mime = m.clone();
                        let (icon, kind) = icon_and_kind(&r.entry, &this.special_icons);
                        r.icon = icon;
                        r.kind = kind;
                    }
                }
                // Тип уточнился — фильтр пикера мог измениться.
                if this.pick.is_some() {
                    this.rebuild_visible();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        // Во время поиска в списке находки: изменения в папке их не заменяют.
        if self.search.is_some() {
            return;
        }
        self.load(Vec::new(), cx);
    }

    fn apply_load(
        &mut self,
        res: Result<Vec<Row>, String>,
        dev: Option<u64>,
        select: Vec<PathBuf>,
    ) {
        self.loading = false;
        self.location_dev = dev;
        match res {
            Ok(rows) => {
                self.rows = rows;
                self.load_error = None;
            }
            Err(e) => {
                self.rows.clear();
                self.load_error = Some(e);
            }
        }
        self.space = match &self.location {
            Target::Dir(p) => places::statvfs(p),
            Target::Trash => None,
        };
        self.recompute_total_bytes();
        self.rebuild_visible();
        let present: HashSet<&Path> = self
            .visible
            .iter()
            .map(|&i| self.rows[i].entry.path.as_path())
            .collect();
        if !select.is_empty() {
            self.selected = select
                .iter()
                .filter(|p| present.contains(p.as_path()))
                .cloned()
                .collect();
            let first = self
                .visible
                .iter()
                .map(|&i| &self.rows[i].entry.path)
                .find(|p| self.selected.contains(*p))
                .cloned();
            if let Some(first) = first {
                self.cursor = Some(first);
                self.anchor = self.cursor.clone();
                self.scroll_to_cursor();
            }
        } else {
            self.selected.retain(|p| present.contains(p.as_path()));
            if self
                .cursor
                .as_ref()
                .is_some_and(|c| !present.contains(c.as_path()))
            {
                self.cursor = None;
            }
        }
    }

    pub(crate) fn recompute_total_bytes(&mut self) {
        self.rows_total_bytes = self
            .rows
            .iter()
            .map(|r| r.entry.deep_size.unwrap_or(r.entry.size))
            .sum();
    }

    fn rebuild_visible(&mut self) {
        let hidden = self.show_hidden;
        self.visible = (0..self.rows.len())
            .filter(|&i| {
                (hidden || !self.rows[i].entry.is_hidden()) && !self.pick_hides(&self.rows[i].entry)
            })
            .collect();
    }

    pub(crate) fn resort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        if self.sort.key == key {
            self.sort.ascending = !self.sort.ascending;
        } else {
            self.sort.key = key;
            self.sort.ascending = true;
        }
        dir::sort(&mut self.rows, self.sort);
        self.rebuild_visible();
        self.scroll_to_cursor();
        // Как Thunar: последняя сортировка запоминается.
        self.config.sort_by = match key {
            SortKey::Name => SortBy::Name,
            SortKey::Size => SortBy::Size,
            SortKey::Type => SortBy::Type,
            SortKey::Modified => SortBy::Modified,
        };
        self.config.sort_ascending = self.sort.ascending;
        let order = if self.sort.ascending {
            "ascending"
        } else {
            "descending"
        };
        self.save_settings(
            vec![
                ("view.sort-by", self.config.sort_by.as_str().into()),
                ("view.sort-order", order.into()),
            ],
            cx,
        );
        cx.notify();
    }

    /// Раз в 2 секунды обновляет «Устройства» (флешку вставили или извлекли).
    /// Первый тик идёт сразу в фоне, чтобы не задерживать первую отрисовку окна.
    fn poll_mounts(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let (mounts, remotes) = cx
                    .background_executor()
                    .spawn(async { (places::mounts(), conchy_files::remote::mounted()) })
                    .await;
                let alive = this
                    .update(cx, |this, cx| {
                        // Сравниваем с точностью до мегабайта, чтобы не перерисовывать из-за логов.
                        let key = |m: &[Mount]| {
                            m.iter()
                                .map(|x| (x.device.clone(), x.free >> 20))
                                .collect::<Vec<_>>()
                        };
                        if key(&this.mounts) != key(&mounts) {
                            this.mounts = mounts;
                            cx.notify();
                        }
                        if this.remotes != remotes {
                            this.remotes = remotes;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
                Timer::after(Duration::from_secs(2)).await;
            }
        })
        .detach();
    }

    pub(crate) fn navigate(&mut self, target: Target, cx: &mut Context<Self>) {
        if target == self.location {
            self.reload(cx);
            return;
        }
        self.back.push(self.location.clone());
        self.forward.clear();
        self.set_location(target, Vec::new(), cx);
    }

    fn set_location(&mut self, target: Target, mut select: Vec<PathBuf>, cx: &mut Context<Self>) {
        // Поднялись выше — выделяем папку, из которой пришли (как Thunar).
        if select.is_empty()
            && let (Target::Dir(old), Target::Dir(new)) = (&self.location, &target)
            && let Some(child) = old.ancestors().find(|a| a.parent() == Some(new.as_path()))
        {
            select.push(child.to_path_buf());
        }
        self.marquee = None;
        self.location = target;
        self.location_dev = None;
        self.sync_active_tab();
        self.rows.clear();
        self.visible.clear();
        self.rows_total_bytes = 0;
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.location_edit = None;
        self.menu = None;
        if let Some(s) = self.search.take() {
            s.stop();
        }
        self.thumbs.clear();
        self.load_error = None;
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.start_watch(cx);
        self.load(select, cx);
        cx.notify();
    }

    fn start_watch(&mut self, cx: &mut Context<Self>) {
        self._watch = None;
        let dirs: Vec<PathBuf> = match &self.location {
            Target::Dir(p) => vec![p.clone()],
            Target::Trash => {
                let home = std::env::var_os("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| places::home().join(".local/share"))
                    .join("Trash");
                vec![home.join("files"), home.join("info")]
            }
        };
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        let Ok(w) = watch::watch(&refs, move || {
            let _ = tx.unbounded_send(());
        }) else {
            return;
        };
        self._watch = Some(w);
        cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                if this.update(cx, |this, cx| this.reload(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn sync_active_tab(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.location = self.location.clone();
            tab.back = self.back.clone();
            tab.forward = self.forward.clone();
            tab.title = target_title(&self.location);
        }
    }

    pub(crate) fn new_tab(&mut self, cx: &mut Context<Self>) {
        if self.pick.is_some() {
            return;
        }
        self.sync_active_tab();
        let loc = self.location.clone();
        let idx = self.active_tab + 1;
        self.tabs.insert(idx, TabState::new(loc.clone()));
        self.active_tab = idx;
        self.back.clear();
        self.forward.clear();
        self.set_location(loc, Vec::new(), cx);
    }

    pub(crate) fn switch_tab(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() || idx == self.active_tab {
            return;
        }
        self.sync_active_tab();
        self.active_tab = idx;
        let tab = self.tabs[idx].clone();
        self.back = tab.back;
        self.forward = tab.forward;
        self.set_location(tab.location, Vec::new(), cx);
    }

    pub(crate) fn close_tab_at(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 {
            window.remove_window();
            return;
        }
        if idx >= self.tabs.len() {
            return;
        }
        self.sync_active_tab();
        self.tabs.remove(idx);
        if idx < self.active_tab {
            self.active_tab -= 1;
            cx.notify();
        } else if idx == self.active_tab {
            let new_idx = idx.min(self.tabs.len() - 1);
            self.active_tab = new_idx;
            let tab = self.tabs[new_idx].clone();
            self.back = tab.back;
            self.forward = tab.forward;
            self.set_location(tab.location, Vec::new(), cx);
        } else {
            cx.notify();
        }
    }

    fn next_tab(&mut self, cx: &mut Context<Self>) {
        if self.tabs.len() > 1 {
            let next = (self.active_tab + 1) % self.tabs.len();
            self.switch_tab(next, cx);
        }
    }

    fn prev_tab(&mut self, cx: &mut Context<Self>) {
        if self.tabs.len() > 1 {
            let prev = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
            self.switch_tab(prev, cx);
        }
    }

    pub(crate) fn go_back(&mut self, _: &GoBack, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.back.pop() {
            self.forward.push(self.location.clone());
            self.set_location(prev, Vec::new(), cx);
        }
    }

    pub(crate) fn go_forward(&mut self, _: &GoForward, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(next) = self.forward.pop() {
            self.back.push(self.location.clone());
            self.set_location(next, Vec::new(), cx);
        }
    }

    pub(crate) fn go_up(&mut self, _: &GoUp, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = self.current_dir().and_then(Path::parent) {
            let parent = parent.to_path_buf();
            self.navigate(Target::Dir(parent), cx);
        }
    }

    pub(crate) fn go_home(&mut self, _: &GoHome, _: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Target::Dir(places::home()), cx);
    }

    pub(crate) fn current_dir(&self) -> Option<&Path> {
        match &self.location {
            Target::Dir(p) => Some(p),
            Target::Trash => None,
        }
    }

    pub(crate) fn in_trash(&self) -> bool {
        self.location == Target::Trash
    }

    /// Открывает строку: папку — в этом окне, файл — программой по умолчанию.
    pub(crate) fn open_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.in_trash() {
            return self.notice(
                conchy_files::language::tr(
                    "Restore the file from Trash before opening it",
                    "Чтобы открыть файл из корзины, сначала восстановите его",
                ),
                cx,
            );
        }
        if self.pick_open_row(ix, cx) {
            return;
        }
        let e = &self.rows[ix].entry;
        if e.is_dir {
            let p = e.path.clone();
            self.navigate(Target::Dir(p), cx);
        } else if e.broken {
            let msg = format!("Ссылка «{}» никуда не ведёт", e.name);
            self.notice(msg, cx);
        } else {
            let p = e.path.clone();
            self.open_files(vec![p], cx);
        }
    }

    fn open_selected(&mut self, _: &OpenSelected, _: &mut Window, cx: &mut Context<Self>) {
        self.open_selection(cx);
    }

    /// Среди выделенного есть папка — переходим в неё; иначе открываем все файлы разом
    /// (одна программа получает все свои файлы одним запуском, даже разных типов).
    pub(crate) fn open_selection(&mut self, cx: &mut Context<Self>) {
        if self.pick.is_some() {
            return self.pick_enter(cx);
        }
        let rows = self.selected_rows();
        if let Some(&dir_ix) = rows.iter().find(|&&i| self.rows[i].entry.is_dir) {
            return self.open_row(dir_ix, cx);
        }
        if self.in_trash() {
            return self.notice(
                conchy_files::language::tr(
                    "Restore the file from Trash before opening it",
                    "Чтобы открыть файл из корзины, сначала восстановите его",
                ),
                cx,
            );
        }
        let files: Vec<PathBuf> = rows
            .iter()
            .filter(|&&i| !self.rows[i].entry.broken)
            .map(|&i| self.rows[i].entry.path.clone())
            .collect();
        if !files.is_empty() {
            self.open_files(files, cx);
        }
    }

    /// Индексы `rows` выделенных строк в порядке показа.
    pub(crate) fn selected_rows(&self) -> Vec<usize> {
        self.visible
            .iter()
            .copied()
            .filter(|&i| self.selected.contains(&self.rows[i].entry.path))
            .collect()
    }

    /// Шаг стрелок вверх-вниз: строка в списке, ряд плиток в сетке.
    fn row_step(&self) -> isize {
        if self.view_mode == grid::ViewMode::List {
            1
        } else {
            self.grid_cols.max(1) as isize
        }
    }

    fn cursor_pos(&self) -> Option<usize> {
        let c = self.cursor.as_ref()?;
        self.visible
            .iter()
            .position(|&i| self.rows[i].entry.path == *c)
    }

    pub(crate) fn scroll_index(&self, pos: usize) -> usize {
        if self.view_mode == grid::ViewMode::List {
            pos
        } else {
            pos / self.grid_cols.max(1)
        }
    }

    fn scroll_to_cursor(&mut self) {
        if let Some(pos) = self.cursor_pos() {
            let idx = self.scroll_index(pos);
            self.list_scroll.scroll_to_item(idx, ScrollStrategy::Center);
        }
    }

    /// Нажатие на строку `pos` (позиция в видимом списке) с учётом Ctrl и Shift.
    pub(crate) fn click_row(&mut self, pos: usize, m: Modifiers) {
        // Пикер без мультивыбора: Ctrl и Shift не расширяют выделение.
        let m = if self.pick_single_only() {
            Modifiers::default()
        } else {
            m
        };
        self.pick_clicked(self.visible[pos]);
        let path = self.rows[self.visible[pos]].entry.path.clone();
        if m.shift {
            self.select_range(pos);
        } else if m.control {
            if !self.selected.remove(&path) {
                self.selected.insert(path.clone());
            }
            self.anchor = Some(path.clone());
        } else {
            self.selected.clear();
            self.selected.insert(path.clone());
            self.anchor = Some(path.clone());
        }
        self.cursor = Some(path);
        self.menu = None;
        self.location_edit = None;
    }

    fn select_range(&mut self, to: usize) {
        let from = self
            .anchor
            .as_ref()
            .and_then(|a| {
                self.visible
                    .iter()
                    .position(|&i| self.rows[i].entry.path == *a)
            })
            .unwrap_or(to);
        let (a, b) = (from.min(to), from.max(to));
        self.selected = self.visible[a..=b]
            .iter()
            .map(|&i| self.rows[i].entry.path.clone())
            .collect();
    }

    fn move_cursor(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let last = self.visible.len() as isize - 1;
        let pos = match self.cursor_pos() {
            Some(p) => (p as isize).saturating_add(delta).clamp(0, last) as usize,
            None if delta < 0 => last as usize,
            None => 0,
        };
        let path = self.rows[self.visible[pos]].entry.path.clone();
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor.clone().unwrap_or_else(|| path.clone()));
            }
            self.select_range(pos);
        } else {
            self.selected.clear();
            self.selected.insert(path.clone());
            self.anchor = Some(path.clone());
        }
        self.cursor = Some(path);
        let idx = self.scroll_index(pos);
        self.list_scroll.scroll_to_item(idx, ScrollStrategy::Top);
        cx.notify();
    }

    /// Клавиши без привязок: ввод текста (диалог, путь) или поиск по первым буквам,
    /// как в списке Thunar (набранное сбрасывается через секунду).
    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() {
            return self.on_dialog_key(ev, window, cx);
        }
        if self.on_pick_key(ev, cx) {
            return;
        }
        if self.search.as_ref().is_some_and(|s| s.editing) {
            return self.on_search_key(ev, cx);
        }
        if self.location_edit.is_some() {
            return self.on_location_key(ev, cx);
        }
        let ks = &ev.keystroke;
        let m = &ks.modifiers;
        let Some(ch) = ks
            .key_char
            .clone()
            .filter(|c| !m.control && !m.alt && !m.platform && !c.chars().any(char::is_control))
        else {
            return;
        };
        if self.typeahead.1.elapsed() > Duration::from_secs(1) {
            self.typeahead.0.clear();
        }
        if ch.trim().is_empty() && self.typeahead.0.is_empty() {
            return;
        }
        self.typeahead.0.push_str(&ch);
        self.typeahead.1 = Instant::now();
        let prefix = self.typeahead.0.to_lowercase();
        if let Some(pos) = self
            .visible
            .iter()
            .position(|&i| self.rows[i].entry.name.to_lowercase().starts_with(&prefix))
        {
            self.click_row(pos, Modifiers::default());
            let idx = self.scroll_index(pos);
            self.list_scroll.scroll_to_item(idx, ScrollStrategy::Top);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn edit_location(&mut self, _: &EditLocation, _: &mut Window, cx: &mut Context<Self>) {
        self.start_location_edit(cx);
    }

    pub(crate) fn start_location_edit(&mut self, cx: &mut Context<Self>) {
        let text = match &self.location {
            Target::Dir(p) => p.display().to_string(),
            Target::Trash => "trash:///".into(),
        };
        let len = text.len();
        self.location_edit = Some(TextField::new(text, 0..len));
        cx.notify();
    }

    fn on_location_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        cx.stop_propagation();
        match ks.key.as_str() {
            "escape" => self.location_edit = None,
            "enter" => {
                let text = self
                    .location_edit
                    .take()
                    .map(|f| f.text)
                    .unwrap_or_default();
                self.go_to_typed(text.trim(), cx);
            }
            "tab" => {
                if let Some(f) = &mut self.location_edit
                    && let Some(done) = complete_path(&f.text)
                {
                    let len = done.len();
                    *f = TextField::new(done, len..len);
                }
            }
            _ => {
                if let Some(f) = &mut self.location_edit {
                    f.handle_key(ks, false, cx);
                }
            }
        }
        cx.notify();
    }

    /// Переход по введённому адресу: папка, файл (открыть его папку и выделить), `~`, `trash:///`.
    fn go_to_typed(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.starts_with("trash:") {
            return self.navigate(Target::Trash, cx);
        }
        let text = text.strip_prefix("file://").unwrap_or(text);
        if text.contains("://") {
            return match conchy_files::remote::Remote::parse(text) {
                Some(r) => self.mount_remote(r, None, cx),
                None => self.notice(
                    conchy_files::language::tr(
                        "Supports sftp://, smb://, ftp://, dav:// and davs://",
                        "Поддерживаются sftp://, smb://, ftp://, dav:// и davs://",
                    ),
                    cx,
                ),
            };
        }
        let path = match text.strip_prefix('~') {
            Some(rest) => places::home().join(rest.trim_start_matches('/')),
            None => match self.current_dir() {
                Some(cur) if !text.starts_with('/') => cur.join(text),
                _ => PathBuf::from(text),
            },
        };
        match std::fs::metadata(&path) {
            Ok(m) if m.is_dir() => self.navigate(Target::Dir(path), cx),
            Ok(_) => {
                let Some(parent) = path.parent().map(Path::to_path_buf) else {
                    return;
                };
                if Target::Dir(parent.clone()) != self.location {
                    self.back.push(self.location.clone());
                    self.forward.clear();
                }
                self.set_location(Target::Dir(parent), vec![path], cx);
            }
            Err(_) => self.notice(format!("Не найдено: {}", path.display()), cx),
        }
    }

    fn escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        self.marquee = None;
        if self.menu.take().is_none() {
            if self.search.is_none() && self.job.is_none() && self.pick_escape(cx) {
                return;
            }
            if self.job.is_some() {
                self.cancel_job();
            } else if self.search.is_some() {
                return self.exit_search(cx);
            } else {
                self.selected.clear();
            }
        }
        cx.notify();
    }

    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected = self
            .visible
            .iter()
            .map(|&i| self.rows[i].entry.path.clone())
            .collect();
        cx.notify();
    }

    pub(crate) fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = !self.show_hidden;
        self.rebuild_visible();
        let present: HashSet<PathBuf> = self
            .visible
            .iter()
            .map(|&i| self.rows[i].entry.path.clone())
            .collect();
        self.selected.retain(|p| present.contains(p));
        self.scroll_to_cursor();
        self.config.show_hidden = self.show_hidden;
        self.save_settings(vec![("view.show-hidden", self.show_hidden.to_string())], cx);
        let state = if self.show_hidden {
            "показаны"
        } else {
            "скрыты"
        };
        self.notice(format!("Скрытые файлы {state} (Ctrl+H)"), cx);
    }

    pub(crate) fn location_title(&self) -> String {
        target_title(&self.location)
    }

    fn update_title(&mut self, window: &mut Window) {
        let title = match self.pick_title() {
            Some(t) => t,
            None => self.location_title(),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
    }
}

/// Читает папку или корзину и готовит строки (в фоне).
fn read_location(
    target: &Target,
    tops: &[PathBuf],
    sort: Sort,
    count_items: bool,
    special: &HashMap<PathBuf, String>,
) -> Result<Vec<Row>, String> {
    let entries = match target {
        Target::Dir(p) => dir::list(p, count_items).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => {
                conchy_files::language::tr("Access denied", "Нет доступа к этой папке").to_string()
            }
            std::io::ErrorKind::NotFound => {
                conchy_files::language::tr("Folder does not exist", "Папка не существует")
                    .to_string()
            }
            _ => e.to_string(),
        })?,
        Target::Trash => trash::list(tops)
            .into_iter()
            .filter_map(|l| {
                let mut e = Entry::from_path(&l.item.file).ok()?;
                e.name = places::display_name(&l.item.original);
                e.mime = mime::db().guess(&l.item.file, &e.name, e.is_dir);
                e.trash = Some(TrashInfo {
                    original: l.item.original,
                    deleted: l.deleted,
                    info: l.item.info,
                });
                Some(e)
            })
            .collect(),
    };
    let mut rows: Vec<Row> = entries
        .into_iter()
        .map(|e| {
            let (icon, kind) = icon_and_kind(&e, special);
            make_row(e, icon, kind)
        })
        .collect();
    dir::sort(&mut rows, sort);
    Ok(rows)
}

fn sort_from(c: &FilesConfig) -> Sort {
    let key = match c.sort_by {
        SortBy::Name => SortKey::Name,
        SortBy::Size => SortKey::Size,
        SortBy::Type => SortKey::Type,
        SortBy::Modified => SortKey::Modified,
    };
    Sort {
        key,
        ascending: c.sort_ascending,
        folders_first: c.folders_first,
    }
}

/// Строка списка: подписи размера и даты готовятся сразу, чтобы отрисовка была дешёвой.
fn make_row(e: Entry, icon: Option<PathBuf>, kind: String) -> Row {
    let now = unsafe { libc::time(std::ptr::null_mut()) } as i64;
    let size = match e.items {
        Some(n) if e.is_dir => items_label(n),
        _ if e.is_dir => "—".into(),
        _ => human_size(e.size),
    };
    let date = match &e.trash {
        Some(t) if t.deleted > 0 => dir::format_date(t.deleted, now),
        Some(_) => "—".into(),
        None => dir::format_date(e.mtime, now),
    };
    let link_target = if e.is_symlink {
        std::fs::read_link(&e.path)
            .ok()
            .map(|t| t.display().to_string())
    } else {
        None
    };
    Row {
        entry: e,
        icon,
        kind,
        size,
        date,
        link_target,
    }
}

/// Иконка и подпись колонки «Тип» (в корзине — исходная папка).
fn icon_and_kind(e: &Entry, special: &HashMap<PathBuf, String>) -> (Option<PathBuf>, String) {
    let db = mime::db();
    let names: Vec<String> = match special.get(&e.path) {
        Some(icon) if e.is_dir => vec![icon.clone(), "folder".into()],
        _ if e.is_dir => vec!["folder".into()],
        _ => db.icon_names(&e.mime),
    };
    let icon = icons::icons().lookup(&names, 16);
    let kind = match &e.trash {
        Some(t) => t
            .original
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        None if e.broken => conchy_files::language::tr("Broken link", "Битая ссылка").into(),
        None if e.is_symlink => format!("Ссылка: {}", db.describe(&e.mime)),
        None => db.describe(&e.mime),
    };
    (icon, kind)
}

/// «1 элемент», «3 элемента», «7 элементов».
pub(crate) fn items_label(n: u64) -> String {
    if !conchy_files::language::russian() {
        return format!("{n} {}", if n == 1 { "item" } else { "items" });
    }
    russian_items_label(n)
}
fn russian_items_label(n: u64) -> String {
    let word = match (n % 10, n % 100) {
        (_, 11..=14) => "элементов",
        (1, _) => "элемент",
        (2..=4, _) => "элемента",
        _ => "элементов",
    };
    format!("{n} {word}")
}

/// Дополнение пути по Tab: общее начало подходящих имён в папке.
fn complete_path(text: &str) -> Option<String> {
    let expanded = match text.strip_prefix('~') {
        Some(rest) => format!("{}{}", places::home().display(), rest),
        None => text.to_string(),
    };
    let i = expanded.rfind('/')?;
    let (dir, prefix) = (&expanded[..=i], &expanded[i + 1..]);
    let mut names: Vec<(String, bool)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            // Скрытые предлагаем, только если пользователь сам начал с точки.
            let ok = n.starts_with(prefix) && (prefix.starts_with('.') || !n.starts_with('.'));
            ok.then(|| (n, e.path().is_dir()))
        })
        .collect();
    names.sort();
    let first = names.first()?.0.clone();
    let common: String = names.iter().fold(first, |acc, (n, _)| {
        acc.chars()
            .zip(n.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a)
            .collect()
    });
    let mut out = format!("{dir}{common}");
    if names.len() == 1 && names[0].1 {
        out.push('/');
    }
    (out != expanded).then_some(out)
}

impl Render for FilesWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_title(window);
        self.pick_frame_drawn();
        self.sync_panel(cx);
        let panel = if self.pick.is_some() {
            None
        } else {
            self.render_panel(cx)
        };
        let pick_bar = self.render_pick_bar(cx);
        let sidebar = self.render_sidebar(cx).into_any_element();
        let list = self.render_list(window, cx).into_any_element();
        let typing = self.dialog.is_some()
            || self.location_edit.is_some()
            || self.search.as_ref().is_some_and(|s| s.editing)
            || self.pick.as_ref().is_some_and(|p| p.name_focus);
        let menu = self.render_menu(window, cx);
        let dialog = self.render_dialog(cx);
        div()
            .key_context(if typing { CTX_TEXT } else { CTX })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            // В сетке вверх-вниз — на ряд, влево-вправо — на плитку; в списке влево-вправо не нужны.
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.move_cursor(this.row_step(), false, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| {
                this.move_cursor(-this.row_step(), false, cx)
            }))
            .on_action(cx.listener(|this, _: &ExtendNext, _, cx| {
                this.move_cursor(this.row_step(), true, cx)
            }))
            .on_action(cx.listener(|this, _: &ExtendPrev, _, cx| {
                this.move_cursor(-this.row_step(), true, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                if this.view_mode != grid::ViewMode::List {
                    this.move_cursor(1, false, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                if this.view_mode != grid::ViewMode::List {
                    this.move_cursor(-1, false, cx)
                }
            }))
            .on_action(
                cx.listener(|this, _: &ViewIcons, _, cx| this.set_view(grid::ViewMode::Icons, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ViewList, _, cx| this.set_view(grid::ViewMode::List, cx)),
            )
            .on_action(cx.listener(|this, _: &ViewCompact, _, cx| {
                this.set_view(grid::ViewMode::Compact, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SelectFirst, _, cx| this.move_cursor(isize::MIN, false, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectLast, _, cx| this.move_cursor(isize::MAX, false, cx)),
            )
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.move_cursor(15, false, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.move_cursor(-15, false, cx)))
            .on_action(cx.listener(Self::open_selected))
            .on_action(cx.listener(Self::go_back))
            .on_action(cx.listener(Self::go_forward))
            .on_action(cx.listener(Self::go_up))
            .on_action(cx.listener(Self::go_home))
            .on_action(cx.listener(Self::edit_location))
            .on_action(cx.listener(|this, _: &ToggleHidden, _, cx| this.toggle_hidden(cx)))
            .on_action(cx.listener(|this, _: &Reload, _, cx| {
                this.places = places::places();
                this.mounts = places::mounts();
                this.reload(cx);
            }))
            .on_action(cx.listener(|_, _: &CloseWindow, window, _| window.remove_window()))
            .on_action(cx.listener(|this, _: &NewTab, _, cx| this.new_tab(cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                let idx = this.active_tab;
                this.close_tab_at(idx, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.next_tab(cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.prev_tab(cx)))
            .on_action(cx.listener(|this, _: &ToggleBookmark, _, cx| {
                this.toggle_current_bookmark(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(Self::escape))
            .on_action(cx.listener(|this, _: &CutFiles, _, cx| this.run_cmd(actions::Cmd::Cut, cx)))
            .on_action(
                cx.listener(|this, _: &CopyFiles, _, cx| this.run_cmd(actions::Cmd::Copy, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PasteFiles, _, cx| this.run_cmd(actions::Cmd::Paste, cx)),
            )
            .on_action(
                cx.listener(|this, _: &RenameItem, _, cx| this.run_cmd(actions::Cmd::Rename, cx)),
            )
            .on_action(
                cx.listener(|this, _: &NewFolder, _, cx| this.run_cmd(actions::Cmd::NewFolder, cx)),
            )
            .on_action(
                cx.listener(|this, _: &TrashFiles, _, cx| this.run_cmd(actions::Cmd::Trash, cx)),
            )
            .on_action(
                cx.listener(|this, _: &DeleteFiles, _, cx| this.run_cmd(actions::Cmd::Delete, cx)),
            )
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.run_cmd(actions::Cmd::Undo, cx)))
            .on_action(cx.listener(|this, _: &TogglePanel, _, cx| this.toggle_panel(cx)))
            .on_action(cx.listener(|this, _: &ShowPanel, _, cx| this.show_panel(cx)))
            .on_action(cx.listener(|this, _: &StartSearch, _, cx| this.start_search(cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.run_cmd(actions::Cmd::Redo, cx)))
            .on_drag_move(dnd::drag_move)
            .on_modifiers_changed(dnd::modifiers_changed)
            .capture_any_mouse_up(cx.listener(|this, ev: &gpui::MouseUpEvent, _, cx| {
                if ev.button == MouseButton::Left && this.marquee.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.marquee.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, window, cx| {
                dnd::pump(cx);
                if this.marquee.is_some() {
                    this.update_marquee(ev, cx);
                }
                if let Some((y0, h0)) = this.panel.drag {
                    let max = (f32::from(window.viewport_size().height) - 180.0).max(140.0);
                    let h = (h0 + y0 - f32::from(ev.position.y)).clamp(120.0, max);
                    this.config.panel_height = h as u32;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.panel.drag.take().is_some() {
                        let h = this.config.panel_height.to_string();
                        this.save_settings(vec![("panel.height", h)], cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _: &MouseDownEvent, w, cx| this.go_back(&GoBack, w, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _: &MouseDownEvent, w, cx| this.go_forward(&GoForward, w, cx)),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(if self.glass {
                gpui::rgba(0x101012a3)
            } else {
                rgb(BG)
            })
            .text_color(rgb(TEXT))
            .text_size(px(self.config.font_size))
            .font_family("Noto Sans")
            .child(
                div().flex().flex_1().min_h_0().child(sidebar).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(self.render_toolbar(cx))
                        .children(self.render_tabs(cx))
                        .child(list),
                ),
            )
            .children(panel)
            .children(pick_bar)
            .child(self.render_status(cx))
            .children(menu)
            .children(dialog)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_plurals() {
        assert_eq!(russian_items_label(1), "1 элемент");
        assert_eq!(russian_items_label(3), "3 элемента");
        assert_eq!(russian_items_label(11), "11 элементов");
        assert_eq!(russian_items_label(12), "12 элементов");
        assert_eq!(russian_items_label(22), "22 элемента");
        assert_eq!(russian_items_label(21), "21 элемент");
        assert_eq!(russian_items_label(0), "0 элементов");
    }

    #[test]
    fn completes_paths() {
        let d = std::env::temp_dir().join(format!("conchy-complete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Документы")).unwrap();
        std::fs::create_dir_all(d.join("Довольно")).unwrap();
        std::fs::write(d.join("Музыка.txt"), "").unwrap();
        let base = d.display().to_string();
        assert_eq!(
            complete_path(&format!("{base}/Док")),
            Some(format!("{base}/Документы/"))
        );
        assert_eq!(
            complete_path(&format!("{base}/Д")),
            Some(format!("{base}/До"))
        );
        assert_eq!(
            complete_path(&format!("{base}/Му")),
            Some(format!("{base}/Музыка.txt"))
        );
        assert_eq!(complete_path(&format!("{base}/Я")), None);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
