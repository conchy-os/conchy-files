//! Отрисовка частей окна: панель инструментов с путём, боковая панель,
//! список (вид «Подробно») и строка состояния.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use conchy_files::dir::SortKey;
use conchy_files::icons;
use conchy_files::model::human_size;
use conchy_files::ops::Mode;
use conchy_files::places::{self, Target};
use gpui::{
    AnyElement, ClickEvent, Context, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, SharedString, div, hsla, img, prelude::*, px, rgb, svg, uniform_list,
};

use super::{
    ACCENT, BORDER, DIM, FilesWindow, GoBack, GoForward, GoHome, GoUp, PANEL, SEL_BG, TEXT,
    items_label,
};

/// Координаты в содержимом списка, с учётом прокрутки.
pub(super) struct Marquee {
    from: Point<Pixels>,
    to: Point<Pixels>,
    initial: HashSet<PathBuf>,
    toggle: bool,
}

fn marquee_span(a: Pixels, b: Pixels, step: f32, limit: usize) -> std::ops::Range<usize> {
    let index = |p: Pixels| (f32::from(p) / step).floor() as usize;
    index(a.min(b)).min(limit)..(index(a.max(b)) + 1).min(limit)
}

impl FilesWindow {
    fn start_marquee(&mut self, ev: &MouseDownEvent, _: &mut gpui::Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.location_edit = None;
        if !ev.modifiers.control && !ev.modifiers.shift {
            self.selected.clear();
        }
        if !self.pick_single_only() && !self.visible.is_empty() {
            let scroll = &self.list_scroll.0.borrow().base_handle;
            let from = ev.position - scroll.bounds().origin - scroll.offset();
            self.marquee = Some(Marquee {
                from,
                to: from,
                initial: self.selected.clone(),
                toggle: ev.modifiers.control,
            });
        }
        cx.notify();
    }

    pub(super) fn update_marquee(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if ev.pressed_button != Some(MouseButton::Left) {
            self.marquee = None;
            cx.notify();
            return;
        }
        let (cols, width, height) = if self.view_mode == super::grid::ViewMode::List {
            (1, f32::INFINITY, self.scaled(ROW_H))
        } else {
            let (w, h) = self.tile();
            (self.grid_cols.max(1), w, h)
        };
        let Some(m) = &mut self.marquee else { return };
        let scroll = &self.list_scroll.0.borrow().base_handle;
        let bounds = scroll.bounds();
        let mut to = ev.position - bounds.origin;
        to.x = to.x.clamp(px(0.), bounds.size.width);
        to.y = to.y.clamp(px(0.), bounds.size.height);
        m.to = to - scroll.offset();
        let rows = marquee_span(m.from.y, m.to.y, height, self.visible.len().div_ceil(cols));
        let columns = marquee_span(m.from.x, m.to.x, width, cols);
        self.selected.clone_from(&m.initial);
        let mut last = None;
        for row in rows {
            for col in columns.clone() {
                let Some(&ix) = self.visible.get(row * cols + col) else {
                    break;
                };
                let path = &self.rows[ix].entry.path;
                if !m.toggle || !self.selected.remove(path) {
                    self.selected.insert(path.clone());
                    last = Some(path);
                }
            }
        }
        self.cursor = last.cloned();
        self.anchor = last.cloned();
        cx.notify();
    }
}

// Размеры при шрифте 13 px; растут вместе с `theme.font-size` из files.kdl.
const BASE_FONT: f32 = 13.0;
const ROW_H: f32 = 32.0;
/// Минимальная ширина колонки «Имя», чтобы названия файлов всегда оставались читаемыми.
const COL_NAME_MIN: f32 = 220.0;
const COL_SIZE: f32 = 88.0;
const COL_SHARE: f32 = 112.0;
const COL_TYPE: f32 = 150.0;
const COL_DATE: f32 = 136.0;

/// Какие дополнительные колонки таблицы помещаются рядом с «Именем» при текущей ширине списка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ListColumns {
    size: bool,
    share: bool,
    kind: bool,
    date: bool,
}

impl ListColumns {
    /// Подбирает набор колонок по доступной ширине, гарантируя минимум `min_name` для имени.
    /// Приоритет: «Размер» → «Изменён» → «Тип» → «% от папки» (если разрешён).
    fn for_width(
        list_width: f32,
        min_name: f32,
        size_w: f32,
        share_w: f32,
        kind_w: f32,
        date_w: f32,
        allow_share: bool,
    ) -> Self {
        let mut rem = list_width - min_name;
        let size = if rem >= size_w {
            rem -= size_w;
            true
        } else {
            false
        };
        let date = if rem >= date_w {
            rem -= date_w;
            true
        } else {
            false
        };
        let kind = if rem >= kind_w {
            rem -= kind_w;
            true
        } else {
            false
        };
        let share = allow_share && rem >= share_w;
        Self {
            size,
            share,
            kind,
            date,
        }
    }
}

/// Иконка из темы по пути или пустое место того же размера.
pub(super) fn icon(path: Option<&PathBuf>, size: f32) -> AnyElement {
    match path {
        Some(p) => img(p.clone())
            .size(px(size))
            .flex_shrink_0()
            .into_any_element(),
        None => div().size(px(size)).flex_shrink_0().into_any_element(),
    }
}

/// Одноцветная иконка кнопки (`go-previous` → `go-previous-symbolic.svg`), окрашенная в `color`.
pub(super) fn symbolic(name: &str, fallback: &'static str, color: impl Into<Hsla>) -> AnyElement {
    let color = color.into();
    match icons::symbolic(name) {
        Some(p) => svg()
            .path(SharedString::from(p.display().to_string()))
            .size(px(16.))
            .flex_shrink_0()
            .text_color(color)
            .into_any_element(),
        None => div().text_color(color).child(fallback).into_any_element(),
    }
}

impl FilesWindow {
    /// Колонка «% от папки» имеет смысл только в обычной папке (не в пикере, поиске или корзине).
    fn show_share(&self) -> bool {
        self.pick.is_none() && self.search.is_none() && !self.in_trash()
    }

    /// Адаптивный набор колонок списка под текущую ширину окна.
    fn list_columns(&self, window: &gpui::Window) -> ListColumns {
        let list_width =
            (f32::from(window.viewport_size().width) - self.config.sidebar_width as f32).max(0.0);
        ListColumns::for_width(
            list_width,
            self.scaled(COL_NAME_MIN),
            self.scaled(COL_SIZE),
            self.scaled(COL_SHARE),
            self.scaled(COL_TYPE),
            self.scaled(COL_DATE),
            self.show_share(),
        )
    }

    /// Доля элемента в текущей папке. Итог папки — из анализа места, если он есть,
    /// иначе сумма известных размеров (закэширована в `rows_total_bytes`).
    fn share_of(&self, e: &conchy_files::dir::Entry) -> Option<f64> {
        let size = if e.is_dir { e.deep_size? } else { e.size };
        let total = self.rows_total_bytes;
        (total > 0).then(|| size as f64 / total as f64)
    }

    /// Размер, пересчитанный под шрифт из настроек.
    fn scaled(&self, v: f32) -> f32 {
        (v * self.config.font_size / BASE_FONT).round()
    }

    pub(super) fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let parent = self.current_dir().and_then(Path::parent).is_some();
        let nav = |id: &'static str,
                   icon_name: &str,
                   fb: &'static str,
                   enabled: bool,
                   tip: &'static str| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .flex_shrink_0()
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(rgb(BORDER))))
                .child(symbolic(
                    icon_name,
                    fb,
                    rgb(if enabled { TEXT } else { BORDER }),
                ))
                .tooltip(tooltip(tip))
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(48.))
            .flex_shrink_0()
            .bg(if self.glass {
                gpui::rgba((PANEL << 8) | 0x54)
            } else {
                rgb(PANEL)
            })
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                nav(
                    "back",
                    "go-previous",
                    "‹",
                    !self.back.is_empty(),
                    conchy_files::language::tr("Back (Alt+←)", "Назад (Alt+←)"),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, w, cx| this.go_back(&GoBack, w, cx))),
            )
            .child(
                nav(
                    "forward",
                    "go-next",
                    "›",
                    !self.forward.is_empty(),
                    conchy_files::language::tr("Forward (Alt+→)", "Вперёд (Alt+→)"),
                )
                .on_click(
                    cx.listener(|this, _: &ClickEvent, w, cx| this.go_forward(&GoForward, w, cx)),
                ),
            )
            .child(
                nav(
                    "up",
                    "go-up",
                    "↑",
                    parent,
                    conchy_files::language::tr("Up (Alt+↑)", "Вверх (Alt+↑)"),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, w, cx| this.go_up(&GoUp, w, cx))),
            )
            .child(
                nav(
                    "home",
                    "go-home",
                    "⌂",
                    true,
                    conchy_files::language::tr("Home (Alt+Home)", "Домашняя папка (Alt+Home)"),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, w, cx| this.go_home(&GoHome, w, cx))),
            )
            .child(div().w(px(6.)))
            .child(self.render_location(cx))
            .child(div().w(px(6.)))
            .child(
                nav(
                    "new-folder",
                    "folder-new",
                    "+",
                    !self.in_trash() && self.search.is_none(),
                    conchy_files::language::tr(
                        "New folder (Ctrl+Shift+N)",
                        "Создать папку (Ctrl+Shift+N)",
                    ),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.run_cmd(super::actions::Cmd::NewFolder, cx)
                })),
            )
            .child(
                nav(
                    "search-btn",
                    "system-search",
                    "🔍",
                    !self.in_trash(),
                    conchy_files::language::tr("Search (Ctrl+F)", "Поиск (Ctrl+F)"),
                )
                .when(self.search.is_some(), |d| d.bg(rgb(SEL_BG)))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if this.search.is_some() {
                        this.exit_search(cx);
                    } else {
                        this.start_search(cx);
                    }
                })),
            )
            .child({
                let (icon_name, fb) = match self.view_mode {
                    super::grid::ViewMode::List => ("view-list-details", "≡"),
                    super::grid::ViewMode::Icons => ("view-grid", "⊞"),
                    super::grid::ViewMode::Compact => ("view-list-compact", "⋮"),
                };
                let tip = format!(
                    "{} {}",
                    conchy_files::language::tr("View:", "Вид:"),
                    self.view_mode.label()
                );
                div()
                    .id("view-cycle")
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(BORDER)))
                    .child(symbolic(icon_name, fb, rgb(TEXT)))
                    .tooltip(tooltip(tip))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let next = this.view_mode.next();
                        this.set_view(next, cx);
                    }))
            })
            .child(
                div()
                    .id("glass")
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(BORDER)))
                    .tooltip(tooltip(if self.glass {
                        "Отключить прозрачность"
                    } else {
                        "Включить прозрачность"
                    }))
                    .child(symbolic(
                        "view-reveal-symbolic",
                        "◐",
                        rgb(if self.glass { ACCENT } else { TEXT }),
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.glass = !this.glass;
                        this.save_settings(vec![("theme.glass", this.glass.to_string())], cx);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("panel")
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgb(if self.config.panel_visible {
                        ACCENT
                    } else {
                        PANEL
                    }))
                    .when(self.config.panel_visible, |d| d.bg(rgb(SEL_BG)))
                    .when(!self.config.panel_visible, |d| {
                        d.hover(|s| s.bg(rgb(BORDER)))
                    })
                    .tooltip(tooltip(conchy_files::language::tr(
                        "Disk usage and properties (Ctrl+I)",
                        "Анализ диска и свойства (Ctrl+I)",
                    )))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_panel(cx)))
                    .child(disk_chart_icon(self.config.panel_visible)),
            )
    }

    /// Панель вкладок под панелью инструментов (показывается, когда вкладок больше одной).
    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.tabs.len() <= 1 || self.pick.is_some() {
            return None;
        }
        let mut bar = div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(30.))
            .flex_shrink_0()
            .bg(if self.glass {
                gpui::rgba((PANEL << 8) | 0x54)
            } else {
                rgb(PANEL)
            })
            .border_b_1()
            .border_color(rgb(BORDER))
            .overflow_hidden();
        for (i, tab) in self.tabs.iter().enumerate() {
            let active = i == self.active_tab;
            bar = bar.child(
                div()
                    .id(("tab", i))
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(24.))
                    .max_w(px(180.))
                    .min_w(px(72.))
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(active, |d| {
                        d.bg(rgb(SEL_BG))
                            .text_color(rgb(TEXT))
                            .border_1()
                            .border_color(rgb(ACCENT))
                    })
                    .when(!active, |d| {
                        d.text_color(rgb(DIM)).hover(|s| s.bg(rgb(BORDER)))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.switch_tab(i, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(tab.title.clone()),
                    )
                    .child(
                        div()
                            .id(("tab-close", i))
                            .size(px(16.))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .text_color(rgb(DIM))
                            .hover(|s| s.bg(rgb(BORDER)).text_color(rgb(TEXT)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.close_tab_at(i, window, cx);
                                }),
                            )
                            .child("×"),
                    ),
            );
        }
        bar = bar.child(
            div()
                .id("tab-new")
                .size(px(24.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_md()
                .cursor_pointer()
                .text_color(rgb(DIM))
                .hover(|s| s.bg(rgb(BORDER)).text_color(rgb(TEXT)))
                .tooltip(tooltip(conchy_files::language::tr(
                    "New tab (Ctrl+T)",
                    "Новая вкладка (Ctrl+T)",
                )))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.new_tab(cx)))
                .child("+"),
        );
        Some(bar.into_any_element())
    }

    /// Путь кнопками, как в Thunar; по `Ctrl+L` или щелчку по пустому месту — поле ввода.
    fn render_location(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(search) = self.render_search_field(cx) {
            return search;
        }
        if let Some(field) = &self.location_edit {
            return div()
                .flex_1()
                .min_w_0()
                .child(field.render())
                .into_any_element();
        }
        let mut crumbs = div()
            .flex()
            .items_center()
            .gap_0p5()
            .min_w_0()
            .overflow_hidden();
        match &self.location {
            Target::Trash => {
                crumbs = crumbs.child(crumb(
                    "crumb-trash",
                    "user-trash",
                    conchy_files::language::tr("Trash", "Корзина").into(),
                    true,
                    cx,
                    |_, _| {},
                ));
            }
            Target::Dir(cur) => {
                let home = places::home();
                // Внутри домашней папки путь начинается с неё, как в Thunar.
                let start: PathBuf = if cur.starts_with(&home) {
                    home.clone()
                } else {
                    "/".into()
                };
                let mut parts: Vec<PathBuf> = cur
                    .ancestors()
                    .take_while(|a| a.starts_with(&start))
                    .map(Path::to_path_buf)
                    .collect();
                parts.reverse();
                for (i, p) in parts.into_iter().enumerate() {
                    if i > 0 {
                        crumbs = crumbs.child(div().text_color(rgb(DIM)).px_0p5().child("›"));
                    }
                    let current = p == *cur;
                    let (icon_name, label) = if p == home {
                        ("user-home", places::display_name(&p))
                    } else if p.parent().is_none() {
                        (
                            "drive-harddisk",
                            conchy_files::language::tr("File system", "Файловая система")
                                .to_string(),
                        )
                    } else {
                        ("", places::display_name(&p))
                    };
                    let target = p.clone();
                    crumbs = crumbs.child(crumb(
                        ("crumb", i),
                        icon_name,
                        label,
                        current,
                        cx,
                        move |this, cx| this.navigate(Target::Dir(target.clone()), cx),
                    ));
                }
            }
        }
        div()
            .id("location")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h(px(28.))
            .cursor_text()
            .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                if ev.click_count() >= 1 {
                    this.start_location_edit(cx);
                }
            }))
            .child(crumbs)
            .into_any_element()
    }

    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let heading = |t: &'static str| {
            div()
                .px_3()
                .pt_3()
                .pb_1()
                .text_color(rgb(DIM))
                .text_size(px(11.))
                .child(t)
        };
        let mut places_box = super::dnd::bookmark_drop_target(
            div()
                .flex()
                .flex_col()
                .child(heading(conchy_files::language::tr("Places", "Места"))),
            cx,
        );

        for (i, place) in self.places.iter().enumerate() {
            let active = place.target == self.location;
            let target = place.target.clone();
            let menu_target = place.target.clone();
            let icon_path = icons::icons().lookup(&[place.icon.as_str(), "folder"], 16);
            places_box = places_box.child(
                super::dnd::drop_target(side_row(("place", i), active), place.target.clone(), cx)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.navigate(target.clone(), cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if let Target::Dir(ref p) = menu_target {
                                this.open_place_menu(p.clone(), ev.position, cx);
                            }
                        }),
                    )
                    .child(icon(icon_path.as_ref(), 16.))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(place.name.clone()),
                    ),
            );
        }

        div()
            .id("sidebar")
            .flex()
            .flex_col()
            .w(px(self.config.sidebar_width as f32))
            .flex_shrink_0()
            .overflow_y_scroll()
            .bg(if self.glass {
                gpui::rgba((PANEL << 8) | 0x54)
            } else {
                rgb(PANEL)
            })
            .border_r_1()
            .border_color(rgb(BORDER))
            .pb_2()
            .child(
                div()
                    .px_4()
                    .py_3()
                    .text_size(px(22.))
                    .child(conchy_files::language::tr("Files", "Файлы")),
            )
            .child(places_box)
            .child(heading(conchy_files::language::tr("Devices", "Устройства")))
            .children(self.render_devices(cx))
            .child(heading(conchy_files::language::tr("Network", "Сеть")))
            .children(self.render_network(cx))
    }

    pub(super) fn render_list(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let grid = self.view_mode != super::grid::ViewMode::List;
        let trash = self.in_trash();
        let cols = self.list_columns(window);
        let header_cell = |id: &'static str,
                           label: &'static str,
                           key: SortKey,
                           w: Option<f32>,
                           right: bool,
                           cx: &mut Context<Self>| {
            let arrow = if self.sort.key == key {
                if self.sort.ascending { " ▴" } else { " ▾" }
            } else {
                ""
            };
            let d = div()
                .id(id)
                .flex()
                .items_center()
                .h_full()
                .px_2()
                .cursor_pointer()
                .overflow_hidden()
                .whitespace_nowrap()
                .hover(|s| s.bg(rgb(BORDER)))
                .when(right, |d| d.justify_end())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.resort(key, cx)))
                .child(format!("{label}{arrow}"));
            match w {
                Some(w) => d.w(px(w)).flex_shrink_0(),
                None => d.flex_1().min_w_0(),
            }
        };
        let head = div()
            .flex()
            .h(px(self.scaled(ROW_H)))
            .flex_shrink_0()
            .text_color(rgb(DIM))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(header_cell(
                "h-name",
                conchy_files::language::tr("Name", "Имя"),
                SortKey::Name,
                None,
                false,
                cx,
            ))
            .when(cols.size, |d| {
                d.child(header_cell(
                    "h-size",
                    conchy_files::language::tr("Size", "Размер"),
                    SortKey::Size,
                    Some(self.scaled(COL_SIZE)),
                    true,
                    cx,
                ))
            })
            .when(cols.share, |d| {
                d.child(header_cell(
                    "h-share",
                    conchy_files::language::tr("% of folder", "% от папки"),
                    SortKey::Size,
                    Some(self.scaled(COL_SHARE)),
                    false,
                    cx,
                ))
            })
            .when(cols.kind, |d| {
                d.child(header_cell(
                    "h-type",
                    if trash {
                        conchy_files::language::tr("Original location", "Исходное место")
                    } else if self.search.is_some() {
                        conchy_files::language::tr("Location", "Где")
                    } else {
                        conchy_files::language::tr("Type", "Тип")
                    },
                    SortKey::Type,
                    Some(self.scaled(COL_TYPE)),
                    false,
                    cx,
                ))
            })
            .when(cols.date, |d| {
                d.child(header_cell(
                    "h-date",
                    if trash {
                        conchy_files::language::tr("Deleted", "Удалён")
                    } else {
                        conchy_files::language::tr("Modified", "Изменён")
                    },
                    SortKey::Modified,
                    Some(self.scaled(COL_DATE)),
                    false,
                    cx,
                ))
            });

        let body: AnyElement = if let Some(err) = &self.load_error {
            placeholder(err.clone())
        } else if self.visible.is_empty() && !self.loading {
            let hidden = self.rows.len();
            placeholder(if let Some(s) = &self.search {
                if s.running {
                    conchy_files::language::tr("Search…", "Поиск…").to_string()
                } else if s.field.text.trim().is_empty() {
                    conchy_files::language::tr(
                        "Enter part of the name or a pattern such as *.pdf",
                        "Введите часть имени или шаблон вроде *.pdf",
                    )
                    .to_string()
                } else {
                    conchy_files::language::tr("No results", "Ничего не найдено").to_string()
                }
            } else if hidden > 0 {
                format!("Только скрытые файлы ({hidden}) — Ctrl+H, чтобы показать")
            } else if trash {
                conchy_files::language::tr("Trash is empty", "Корзина пуста").to_string()
            } else {
                conchy_files::language::tr("Folder is empty", "Папка пуста").to_string()
            })
        } else if grid {
            self.render_grid(window, cx)
        } else {
            uniform_list(
                "files",
                self.visible.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let cut: Vec<&Path> = this
                        .clipboard
                        .as_ref()
                        .filter(|c| c.mode == Mode::Move)
                        .map(|c| c.paths.iter().map(PathBuf::as_path).collect())
                        .unwrap_or_default();
                    range
                        .map(|pos| this.render_row(pos, &cut, cols, cx))
                        .collect()
                }),
            )
            .track_scroll(self.list_scroll.clone())
            .size_full()
            .into_any_element()
        };

        div()
            .id("list")
            .when_some(
                self.current_dir()
                    .filter(|_| self.search.is_none())
                    .map(Path::to_path_buf),
                |d, dir| super::dnd::drop_target(d, Target::Dir(dir), cx),
            )
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.selected.clear();
                    this.open_folder_menu(ev.position, cx);
                }),
            )
            .when(!grid, |d| d.child(head))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::start_marquee))
                    .child(body)
                    .when_some(self.marquee.as_ref(), |d, m| {
                        let offset = self.list_scroll.0.borrow().base_handle.offset();
                        d.child(
                            div()
                                .absolute()
                                .left(m.from.x.min(m.to.x) + offset.x)
                                .top(m.from.y.min(m.to.y) + offset.y)
                                .w((m.to.x - m.from.x).abs())
                                .h((m.to.y - m.from.y).abs())
                                .border_1()
                                .border_color(rgb(ACCENT))
                                .bg(hsla(0.61, 0.85, 0.72, 0.16)),
                        )
                    }),
            )
    }

    fn render_row(
        &self,
        pos: usize,
        cut: &[&Path],
        cols: ListColumns,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &self.rows[self.visible[pos]];
        let e = &row.entry;
        let selected = self.selected.contains(&e.path);
        let is_cursor = self.cursor.as_ref() == Some(&e.path);
        let dim = cut.contains(&e.path.as_path()) || e.is_hidden();
        let drop_dir = (e.is_dir && e.trash.is_none()).then(|| e.path.clone());
        super::dnd::file_item(div().id(("row", pos)), pos, &e.path, e.trash.is_some(), cx)
            .when_some(drop_dir, |d, dir| {
                super::dnd::drop_target(d, Target::Dir(dir), cx)
            })
            .flex()
            .items_center()
            .h(px(self.scaled(ROW_H)))
            .w_full()
            .when(selected, |d| d.bg(rgb(SEL_BG)))
            .when(!selected, |d| d.hover(|s| s.bg(hsla(0.0, 0.0, 1.0, 0.04))))
            .when(is_cursor && !selected, |d| {
                d.border_1().border_color(rgb(BORDER))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .when(dim, |d| d.opacity(0.5))
                    .child(icon(row.icon.as_ref(), 16.))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .when(e.is_symlink, |d| d.italic())
                            .when(e.broken, |d| d.text_color(rgb(super::DANGER)))
                            .child(e.name.clone()),
                    ),
            )
            .when(cols.size, |d| {
                d.child(
                    cell(self.scaled(COL_SIZE))
                        .justify_end()
                        .text_color(rgb(DIM))
                        .child(row.size.clone()),
                )
            })
            .when(cols.share, |d| {
                let share = self.share_of(e);
                d.child(
                    cell(self.scaled(COL_SHARE))
                        .child(share_bar(share, self.scaled(COL_SHARE) - 16.0)),
                )
            })
            .when(cols.kind, |d| {
                d.child(
                    cell(self.scaled(COL_TYPE))
                        .text_color(rgb(DIM))
                        .child(row.kind.clone()),
                )
            })
            .when(cols.date, |d| {
                d.child(
                    cell(self.scaled(COL_DATE))
                        .text_color(rgb(DIM))
                        .child(row.date.clone()),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sel = self.selected_rows();
        let text = if self.loading && self.rows.is_empty() {
            conchy_files::language::tr("Loading…", "Загрузка…").to_string()
        } else if sel.len() == 1 {
            // Как Thunar: «имя» (размер) тип.
            let r = &self.rows[sel[0]];
            let e = &r.entry;
            if e.is_dir {
                let n = e.items.map(items_label).unwrap_or_default();
                format!("«{}»  {}  ·  {n}", e.name, r.kind)
            } else if let Some(t) = &e.trash {
                format!(
                    "«{}» ({})  ·  было в {}",
                    e.name,
                    human_size(e.size),
                    t.original
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                )
            } else {
                let mut s = format!("«{}» ({})  {}", e.name, human_size(e.size), r.kind);
                if let Some(t) = &r.link_target {
                    s.push_str(&format!("  →  {t}"));
                }
                s
            }
        } else if sel.len() > 1 {
            let size: u64 = sel.iter().map(|&i| total_size(&self.rows[i].entry)).sum();
            format!(
                "{} {}  ({})",
                conchy_files::language::tr("Selected:", "Выбрано:"),
                items_label(sel.len() as u64),
                human_size(size)
            )
        } else {
            let size: u64 = self
                .visible
                .iter()
                .map(|&i| total_size(&self.rows[i].entry))
                .sum();
            let mut s = format!(
                "{}  ({})",
                items_label(self.visible.len() as u64),
                human_size(size)
            );
            if let Some((_, free)) = self.space {
                s.push_str(&format!(
                    ",  {} {}",
                    conchy_files::language::tr("free:", "свободно:"),
                    human_size(free)
                ));
            }
            s
        };

        let right = if let Some(job) = &self.job {
            let p = &job.progress;
            let frac = p.fraction();
            let current = p
                .current
                .lock()
                .map(|c| conchy_files::ops::display_name(&c))
                .unwrap_or_default();
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .text_color(rgb(TEXT))
                    .child(format!("{}… {:.0}%", job.title, frac * 100.0))
                    .child(progress_bar(frac, 120.))
                    .child(
                        div()
                            .max_w(px(200.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(rgb(DIM))
                            .child(current),
                    )
                    .child(
                        div()
                            .id("cancel-job")
                            .px_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(BORDER)))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.cancel_job();
                                cx.notify();
                            }))
                            .child("✕ Esc"),
                    )
                    .into_any_element(),
            )
        } else {
            self.current_notice().map(|n| {
                div()
                    .flex_shrink_0()
                    .text_color(rgb(ACCENT))
                    .child(n.to_string())
                    .into_any_element()
            })
        };

        div()
            .h(px(24.))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .flex_shrink_0()
            .bg(if self.glass {
                gpui::rgba((PANEL << 8) | 0x54)
            } else {
                rgb(PANEL)
            })
            .border_t_1()
            .border_color(rgb(BORDER))
            .text_color(rgb(DIM))
            .whitespace_nowrap()
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(text),
            )
            .children(right)
    }
}

/// Всплывающая подсказка с текстом.
struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded_md()
            .text_size(px(12.))
            .text_color(rgb(TEXT))
            .child(self.0.clone())
    }
}

pub(super) fn tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

fn crumb(
    id: impl Into<gpui::ElementId>,
    icon_name: &str,
    label: String,
    current: bool,
    cx: &mut Context<FilesWindow>,
    on: impl Fn(&mut FilesWindow, &mut Context<FilesWindow>) + 'static,
) -> AnyElement {
    let icon_path = (!icon_name.is_empty())
        .then(|| icons::icons().lookup(&[icon_name], 16))
        .flatten();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_1()
        .h(px(26.))
        .px_2()
        .rounded_md()
        .whitespace_nowrap()
        .flex_shrink_0()
        .cursor_pointer()
        .when(current, |d| d.bg(rgb(BORDER)).text_color(rgb(TEXT)))
        .when(!current, |d| {
            d.text_color(rgb(DIM)).hover(|s| s.bg(rgb(BORDER)))
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            on(this, cx);
        }))
        .children(icon_path.map(|p| icon(Some(&p), 16.)))
        .child(label)
        .into_any_element()
}

pub(super) fn side_row(id: impl Into<gpui::ElementId>, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(px(34.))
        .mx_1()
        .px_2()
        .rounded_md()
        .cursor_pointer()
        .when(active, |d| d.bg(rgb(SEL_BG)))
        .when(!active, |d| d.hover(|s| s.bg(rgb(BORDER))))
}

/// Занятое место на диске: синяя полоска, ближе к заполнению — красная.
/// Полоска «% от папки» с числом поверх, как в WizTree. `None` — размер ещё неизвестен.
fn share_bar(share: Option<f64>, w: f32) -> impl IntoElement {
    let s = share.unwrap_or(0.0).clamp(0.0, 1.0);
    div()
        .relative()
        .w(px(w))
        .h(px(15.))
        .rounded_sm()
        .bg(rgb(BORDER))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .rounded_sm()
                .bg(rgb(0x705543))
                .w(px((s * w as f64) as f32)),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .text_color(rgb(if share.is_some() { TEXT } else { DIM }))
                .child(match share {
                    Some(v) => format!("{:.1}%", v * 100.0),
                    None => "—".into(),
                }),
        )
}

pub(super) fn usage_bar(used: f32) -> impl IntoElement {
    let color = if used > 0.9 {
        rgb(super::DANGER)
    } else {
        rgb(ACCENT)
    };
    div()
        .relative()
        .w_full()
        .h(px(4.))
        .rounded_sm()
        .bg(rgb(BORDER))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .rounded_sm()
                .bg(color)
                .w(gpui::relative(used.clamp(0.0, 1.0))),
        )
}

fn progress_bar(frac: f32, w: f32) -> impl IntoElement {
    div()
        .relative()
        .w(px(w))
        .h(px(6.))
        .rounded_sm()
        .bg(rgb(BORDER))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .rounded_sm()
                .bg(rgb(ACCENT))
                .w(px(w * frac.clamp(0.0, 1.0))),
        )
}

/// Размер с содержимым: у папки — посчитанный анализом, если он уже есть.
fn total_size(e: &conchy_files::dir::Entry) -> u64 {
    e.deep_size.unwrap_or(e.size)
}

fn cell(w: f32) -> gpui::Div {
    div()
        .w(px(w))
        .flex_shrink_0()
        .flex()
        .items_center()
        .px_2()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// Иконка «Анализ диска» — три вертикальных столбца разной высоты.
fn disk_chart_icon(active: bool) -> impl IntoElement {
    let color = rgb(if active { ACCENT } else { TEXT });
    div()
        .w(px(16.))
        .h(px(14.))
        .flex()
        .items_end()
        .justify_center()
        .gap(px(2.))
        .child(div().w(px(3.)).h(px(7.)).rounded_sm().bg(color))
        .child(div().w(px(3.)).h(px(13.)).rounded_sm().bg(color))
        .child(div().w(px(3.)).h(px(10.)).rounded_sm().bg(color))
}

fn placeholder(text: String) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(DIM))
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marquee_in_both_directions_and_past_last_tile() {
        assert_eq!(marquee_span(px(27.), px(60.), 26., 8), 1..3);
        assert_eq!(marquee_span(px(60.), px(27.), 26., 8), 1..3);
        assert_eq!(marquee_span(px(0.), px(600.), 184., 3), 0..3);
        assert_eq!(marquee_span(px(580.), px(601.), 184., 3), 3..3);
    }

    fn cols(list_width: f32, allow_share: bool) -> ListColumns {
        ListColumns::for_width(
            list_width,
            COL_NAME_MIN,
            COL_SIZE,
            COL_SHARE,
            COL_TYPE,
            COL_DATE,
            allow_share,
        )
    }

    #[test]
    fn wide_manager_shows_all_columns() {
        assert_eq!(
            cols(890.0, true),
            ListColumns {
                size: true,
                share: true,
                kind: true,
                date: true,
            },
            "в широком окне файлового менеджера видны все колонки"
        );
    }

    #[test]
    fn picker_hides_share_column_even_when_wide() {
        assert_eq!(
            cols(890.0, false),
            ListColumns {
                size: true,
                share: false,
                kind: true,
                date: true,
            },
            "в режиме пикера колонка «% от папки» всегда скрыта"
        );
    }

    #[test]
    fn narrow_picker_drops_type_before_squeezing_name() {
        assert_eq!(
            cols(570.0, false),
            ListColumns {
                size: true,
                share: false,
                kind: false,
                date: true,
            },
            "при ширине списка 570 px скрывается «Тип», оставляя место для имени, размера и даты"
        );
    }

    #[test]
    fn very_narrow_window_keeps_only_name_and_size_then_only_name() {
        assert_eq!(
            cols(350.0, true),
            ListColumns {
                size: true,
                share: false,
                kind: false,
                date: false,
            },
            "в узком окне остаются только «Имя» и «Размер»"
        );
        assert_eq!(
            cols(210.0, true),
            ListColumns {
                size: false,
                share: false,
                kind: false,
                date: false,
            },
            "в сверх-узком окне остаётся только «Имя»"
        );
    }
}
