//! Перетаскивание файлов мышью, как в Thunar: на папку, на пустое место,
//! на «Места», устройства и корзину. Принимаются и файлы из других программ.
//!
//! Внутри одного раздела файлы переносятся, между разделами — копируются.
//! `Ctrl` — всегда копировать, `Shift` — всегда переносить.

mod wayland;
pub(super) use wayland::{init, modifiers_changed, pump};

use std::cell::OnceCell;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use conchy_files::ops::{self, Mode};
use conchy_files::places::Target;
use gpui::{
    App, ClickEvent, Context, Div, DragMoveEvent, ExternalPaths, Modifiers, MouseButton,
    MouseDownEvent, Stateful, Window, div, prelude::*, px, rgb,
};

use super::actions::JobKind;
use super::{ACCENT, BG, FilesWindow};

/// Снимок выделения создаётся один раз при начале жеста, а не для каждой видимой строки.
#[derive(Default)]
pub(super) struct DraggedFiles(OnceCell<Arc<[PathBuf]>>);

impl DraggedFiles {
    fn paths(&self) -> &[PathBuf] {
        self.0.get().map_or(&[], Arc::as_ref)
    }
}

fn defer_click(selected: bool, count: usize, modifiers: Modifiers) -> bool {
    selected && (count > 1 || modifiers.control)
}

/// В списке и обеих сетках одинаково обрабатываем нажатие, щелчок и перетаскивание.
pub(super) fn file_item(
    item: Stateful<Div>,
    pos: usize,
    path: &Path,
    trash: bool,
    cx: &mut Context<FilesWindow>,
) -> Stateful<Div> {
    let source = cx.entity();
    let path = path.to_owned();
    item.when(!trash, |item| {
        item.on_drag(DraggedFiles::default(), move |drag, _, window, cx| {
            let view = source.read(cx);
            let paths = drag.0.get_or_init(|| {
                if view.selected.contains(&path) {
                    view.target_paths().into()
                } else {
                    Arc::from([path.clone()])
                }
            });
            let label = match &paths[..] {
                [one] => ops::display_name(one),
                many => super::items_label(many.len() as u64),
            };
            // Первый же шаг мыши может оказаться за границей окна.
            if outside(window) {
                let paths = paths.clone();
                window.defer(cx, move |window, cx| {
                    if cx.has_active_drag() {
                        wayland::start(paths, window, cx);
                    }
                });
            }
            cx.new(|_| DragPreview { label })
        })
    })
    .on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            this.deferred_click = None;
            let Some(&ix) = this.visible.get(pos) else {
                return;
            };
            let path = &this.rows[ix].entry.path;
            if defer_click(
                this.selected.contains(path),
                this.selected.len(),
                ev.modifiers,
            ) {
                // GPUI вызовет on_click только при отпускании без перетаскивания.
                this.deferred_click = Some(path.clone());
            } else {
                this.click_row(pos, ev.modifiers);
            }
            cx.notify();
        }),
    )
    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
        let ClickEvent::Mouse(click) = ev else { return };
        let Some(&ix) = this.visible.get(pos) else {
            return;
        };
        let deferred = this.deferred_click.take();
        let m = click.down.modifiers;
        if click.down.click_count >= 2 && !m.control && !m.shift {
            this.open_row(ix, cx);
        } else if deferred.as_ref() == Some(&this.rows[ix].entry.path) {
            this.click_row(pos, m);
        }
        cx.notify();
    }))
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            let Some(&ix) = this.visible.get(pos) else {
                return;
            };
            if !this.selected.contains(&this.rows[ix].entry.path) {
                this.click_row(pos, Default::default());
            }
            this.open_item_menu(ev.position, cx);
        }),
    )
}

fn outside(window: &Window) -> bool {
    let p = window.mouse_position();
    let size = window.viewport_size();
    p.x < px(0.) || p.y < px(0.) || p.x >= size.width || p.y >= size.height
}

pub(super) fn drag_move(event: &DragMoveEvent<DraggedFiles>, window: &mut Window, cx: &mut App) {
    if outside(window)
        && let Some(paths) = event.drag(cx).0.get()
    {
        wayland::start(paths.clone(), window, cx);
    }
}

struct DragPreview {
    label: String,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(ACCENT))
            .text_color(rgb(BG))
            .text_size(px(12.))
            .child(self.label.clone())
    }
}

/// Один раздел (файловая система) у двух путей — тогда перенос мгновенный.
fn same_device(a: &Path, b: &Path) -> bool {
    match (std::fs::symlink_metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev(),
        _ => false,
    }
}

/// Что делать с брошенными файлами: какие брать и переносить или копировать.
/// `None` — ничего не делать (бросили туда, где лежат, или папку в саму себя).
fn decide(
    paths: Vec<PathBuf>,
    dest: &Path,
    m: Modifiers,
    external: bool,
) -> Option<(Vec<PathBuf>, Mode)> {
    let paths: Vec<PathBuf> = paths.into_iter().filter(|p| !dest.starts_with(p)).collect();
    if paths.is_empty() || (paths.iter().all(|p| p.parent() == Some(dest)) && !m.control) {
        return None;
    }
    let mode = if m.control {
        Mode::Copy
    } else if m.shift {
        Mode::Move
    } else if external {
        Mode::Copy
    } else if paths.iter().all(|p| same_device(p, dest)) {
        Mode::Move
    } else {
        Mode::Copy
    };
    Some((paths, mode))
}

impl FilesWindow {
    /// Бросили файлы на `target`. `external` — пришли из другой программы.
    pub(super) fn drop_files(
        &mut self,
        paths: Vec<PathBuf>,
        target: Target,
        m: Modifiers,
        external: bool,
        cx: &mut Context<Self>,
    ) {
        let dest = match target {
            Target::Trash => {
                if external {
                    return self.notice(
                        conchy_files::language::tr(
                            "Cannot move files from other applications to Trash by dragging",
                            "Файлы из других программ в корзину не перетаскиваются",
                        ),
                        cx,
                    );
                }
                return self.run_job(
                    conchy_files::language::tr("Moving to Trash", "Перемещение в корзину"),
                    JobKind::Normal,
                    cx,
                    move |p, _| ops::trash_all(&paths, p),
                );
            }
            Target::Dir(d) => d,
        };
        let Some((paths, mode)) = decide(paths, &dest, m, external) else {
            return;
        };
        let title = if mode == Mode::Move {
            conchy_files::language::tr("Moving", "Перемещение")
        } else {
            conchy_files::language::tr("Copying", "Копирование")
        };
        self.run_job(title, JobKind::Normal, cx, move |p, a| {
            ops::transfer(mode, &paths, &dest, p, a)
        });
    }
}

/// Делает элемент целью для брошенных файлов (своих и из других программ).
pub(super) fn drop_target<E: InteractiveElement + Styled>(
    el: E,
    target: Target,
    cx: &mut Context<FilesWindow>,
) -> E {
    let t1 = target.clone();
    let t2 = target;
    el.drag_over::<DraggedFiles>(|s, _, _, _| {
        s.bg(gpui::hsla(0.61, 0.85, 0.72, 0.22))
            .border_color(rgb(ACCENT))
    })
    .drag_over::<ExternalPaths>(|s, _, _, _| {
        s.bg(gpui::hsla(0.61, 0.85, 0.72, 0.22))
            .border_color(rgb(ACCENT))
    })
    .on_drop(cx.listener(move |this, d: &DraggedFiles, window, cx| {
        cx.stop_propagation();
        this.drop_files(
            d.paths().to_vec(),
            t1.clone(),
            window.modifiers(),
            false,
            cx,
        );
    }))
    .on_drop(cx.listener(move |this, d: &ExternalPaths, window, cx| {
        cx.stop_propagation();
        let local = wayland::local_modifiers(d.paths(), cx);
        this.drop_files(
            d.paths().to_vec(),
            t2.clone(),
            local.unwrap_or_else(|| window.modifiers()),
            local.is_none(),
            cx,
        );
    }))
}

/// Цель перетаскивания для раздела «Места»: брошенная папка закрепляется в закладках.
pub(super) fn bookmark_drop_target<E: InteractiveElement + Styled>(
    el: E,
    cx: &mut Context<FilesWindow>,
) -> E {
    el.drag_over::<DraggedFiles>(|s, _, _, _| s.bg(gpui::hsla(0.61, 0.85, 0.72, 0.14)))
        .on_drop(cx.listener(|this, d: &DraggedFiles, _, cx| {
            let dirs: Vec<PathBuf> = d.paths().iter().filter(|p| p.is_dir()).cloned().collect();
            if dirs.is_empty() {
                return;
            }
            cx.stop_propagation();
            let mut added = 0usize;
            for dir in dirs {
                if conchy_files::places::add_bookmark(&dir, None).is_ok() {
                    added += 1;
                }
            }
            if added > 0 {
                this.places = conchy_files::places::places();
                this.notice(
                    conchy_files::language::tr(
                        "Folder pinned to sidebar",
                        "Папка закреплена в боковой панели",
                    ),
                    cx,
                );
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressing_selected_file_keeps_group_until_click() {
        for modifiers in [
            Modifiers::default(),
            Modifiers {
                control: true,
                ..Default::default()
            },
            Modifiers {
                shift: true,
                ..Default::default()
            },
        ] {
            assert!(defer_click(true, 3, modifiers));
            assert!(!defer_click(false, 3, modifiers));
        }
        assert!(!defer_click(true, 1, Modifiers::default()));
    }

    #[test]
    fn move_or_copy_like_thunar() {
        let d = std::env::temp_dir().join(format!("conchy-dnd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a/sub")).unwrap();
        std::fs::create_dir_all(d.join("b")).unwrap();
        std::fs::write(d.join("a/f"), "").unwrap();
        let none = Modifiers::default();
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let f = vec![d.join("a/f")];
        assert_eq!(
            decide(f.clone(), &d.join("b"), none, false).map(|x| x.1),
            Some(Mode::Move),
            "тот же раздел — перенос"
        );
        assert_eq!(
            decide(f.clone(), &d.join("b"), ctrl, false).map(|x| x.1),
            Some(Mode::Copy),
            "Ctrl — копия"
        );
        assert_eq!(
            decide(f.clone(), &d.join("b"), none, true).map(|x| x.1),
            Some(Mode::Copy),
            "из другой программы — копия"
        );
        assert!(
            decide(f.clone(), &d.join("a"), none, false).is_none(),
            "туда, где лежит, — ничего"
        );
        assert_eq!(
            decide(f, &d.join("a"), ctrl, false).map(|x| x.1),
            Some(Mode::Copy),
            "Ctrl на ту же папку — дубликат"
        );
        assert!(
            decide(vec![d.join("a")], &d.join("a/sub"), none, false).is_none(),
            "папку в саму себя нельзя"
        );
        std::fs::remove_dir_all(&d).unwrap();
    }
}
