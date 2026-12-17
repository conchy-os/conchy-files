//! Однострочное поле ввода для диалогов (имя файла, новая папка, путь, поиск).
//!
//! В GPUI нет готового текстового поля, поэтому здесь своё: ввод символов,
//! выделение (`Shift+стрелки`, `Ctrl+A`), переходы и удаление по словам (`Ctrl+стрелки`,
//! `Ctrl+Backspace`), буфер обмена (`Ctrl+C`/`Ctrl+X`/`Ctrl+V`).

use std::ops::Range;

use gpui::{App, ClipboardItem, Keystroke, div, prelude::*, px, rgb};

use super::{ACCENT, BG, BORDER, SEL_BG, TEXT};

pub struct TextField {
    pub text: String,
    /// Позиция курсора в байтах.
    cursor: usize,
    /// Якорь выделения в байтах; `None` — выделения нет.
    anchor: Option<usize>,
}

impl TextField {
    /// Поле с текстом и выделенным диапазоном (например, имя без расширения, как в Thunar).
    pub fn new(text: impl Into<String>, select: Range<usize>) -> Self {
        let text = text.into();
        let mut field = Self {
            text,
            cursor: 0,
            anchor: None,
        };
        let end = field.clamp_boundary(select.end);
        let start = field.clamp_boundary(select.start).min(end);
        field.cursor = end;
        field.anchor = (start != end).then_some(start);
        field
    }

    fn clamp_boundary(&self, i: usize) -> usize {
        let mut i = i.min(self.text.len());
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    /// Упорядоченный диапазон выделения в байтах (пустой, если выделения нет).
    pub fn selection(&self) -> Range<usize> {
        let c = self.clamp_boundary(self.cursor);
        match self.anchor {
            Some(a) => {
                let a = self.clamp_boundary(a);
                a.min(c)..a.max(c)
            }
            None => c..c,
        }
    }

    /// Выделенный фрагмент текста (пустая строка, если ничего не выделено).
    pub fn selected_text(&self) -> &str {
        let sel = self.selection();
        &self.text[sel]
    }

    /// Вырезает выделенный текст и возвращает его.
    pub fn cut_selection(&mut self) -> Option<String> {
        let sel = self.selection();
        if sel.is_empty() {
            return None;
        }
        let cut = self.text[sel].to_string();
        self.insert("");
        Some(cut)
    }

    pub fn insert(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        let sel = self.selection();
        self.text.replace_range(sel.clone(), &s);
        self.cursor = sel.start + s.len();
        self.anchor = None;
    }

    fn move_to(&mut self, pos: usize, extend: bool) {
        let pos = self.clamp_boundary(pos);
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.clamp_boundary(self.cursor));
            }
            self.cursor = pos;
            if self.anchor == Some(self.cursor) {
                self.anchor = None;
            }
        } else {
            self.cursor = pos;
            self.anchor = None;
        }
    }

    /// Обрабатывает клавишу с доступом к системному буферу обмена (`Ctrl+C`/`X`/`V`).
    /// Для полей пароля (`masked = true`) копирование и вырезание отключены.
    pub fn handle_key(&mut self, ks: &Keystroke, masked: bool, cx: &mut App) -> bool {
        let m = &ks.modifiers;
        match ks.key.as_str() {
            "c" if m.control && !m.alt && !m.platform => {
                if !masked {
                    let s = self.selected_text();
                    if !s.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(s.to_string()));
                    }
                }
                true
            }
            "x" if m.control && !m.alt && !m.platform => {
                if !masked && let Some(s) = self.cut_selection() {
                    cx.write_to_clipboard(ClipboardItem::new_string(s));
                }
                true
            }
            "v" if m.control && !m.alt && !m.platform => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    self.insert(t.lines().next().unwrap_or(""));
                }
                true
            }
            "insert" if m.shift && !m.control && !m.alt => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    self.insert(t.lines().next().unwrap_or(""));
                }
                true
            }
            _ => self.key(ks),
        }
    }

    /// Обрабатывает клавишу (без буфера обмена). Возвращает `true`, если клавиша относилась к полю.
    pub fn key(&mut self, ks: &Keystroke) -> bool {
        let m = &ks.modifiers;
        match ks.key.as_str() {
            "a" if m.control && !m.alt && !m.platform => {
                if self.text.is_empty() {
                    self.cursor = 0;
                    self.anchor = None;
                } else {
                    self.anchor = Some(0);
                    self.cursor = self.text.len();
                }
            }
            "left" if m.control => {
                let target = self.prev_word(self.cursor);
                self.move_to(target, m.shift);
            }
            "right" if m.control => {
                let target = self.next_word(self.cursor);
                self.move_to(target, m.shift);
            }
            "left" => {
                if m.shift {
                    let target = self.prev(self.cursor);
                    self.move_to(target, true);
                } else {
                    let sel = self.selection();
                    let target = if sel.is_empty() {
                        self.prev(sel.start)
                    } else {
                        sel.start
                    };
                    self.move_to(target, false);
                }
            }
            "right" => {
                if m.shift {
                    let target = self.next(self.cursor);
                    self.move_to(target, true);
                } else {
                    let sel = self.selection();
                    let target = if sel.is_empty() {
                        self.next(sel.end)
                    } else {
                        sel.end
                    };
                    self.move_to(target, false);
                }
            }
            "home" => self.move_to(0, m.shift),
            "end" => self.move_to(self.text.len(), m.shift),
            "backspace" if m.control => {
                if self.selection().is_empty() {
                    let target = self.prev_word(self.cursor);
                    self.anchor = Some(target);
                }
                self.insert("");
            }
            "backspace" => {
                if self.selection().is_empty() {
                    let target = self.prev(self.cursor);
                    self.anchor = Some(target);
                }
                self.insert("");
            }
            "delete" if m.control => {
                if self.selection().is_empty() {
                    let target = self.next_word(self.cursor);
                    self.anchor = Some(target);
                }
                self.insert("");
            }
            "delete" => {
                if self.selection().is_empty() {
                    let target = self.next(self.cursor);
                    self.anchor = Some(target);
                }
                self.insert("");
            }
            _ => match &ks.key_char {
                Some(ch) if !m.control && !m.alt && !m.platform => self.insert(ch),
                _ => return false,
            },
        }
        true
    }

    fn prev(&self, i: usize) -> usize {
        let i = self.clamp_boundary(i);
        self.text[..i]
            .char_indices()
            .next_back()
            .map_or(0, |(j, _)| j)
    }

    fn next(&self, i: usize) -> usize {
        let i = self.clamp_boundary(i);
        self.text[i..]
            .chars()
            .next()
            .map_or(i, |c| i + c.len_utf8())
    }

    fn prev_word(&self, i: usize) -> usize {
        let i = self.clamp_boundary(i);
        let mut iter = self.text[..i].char_indices().rev().peekable();
        while let Some(&(_, c)) = iter.peek() {
            if is_word_char(c) {
                break;
            }
            iter.next();
        }
        let mut pos = iter.peek().map_or(0, |&(idx, c)| idx + c.len_utf8());
        for (idx, c) in iter {
            if !is_word_char(c) {
                break;
            }
            pos = idx;
        }
        pos
    }

    fn next_word(&self, i: usize) -> usize {
        let i = self.clamp_boundary(i);
        let mut iter = self.text[i..].char_indices().peekable();
        while let Some(&(_, c)) = iter.peek() {
            if is_word_char(c) {
                break;
            }
            iter.next();
        }
        while let Some(&(_, c)) = iter.peek() {
            if !is_word_char(c) {
                break;
            }
            iter.next();
        }
        iter.peek().map_or(self.text.len(), |&(off, _)| i + off)
    }

    pub fn render(&self) -> impl IntoElement {
        self.render_inner(false)
    }

    /// Поле пароля: вместо символов — точки.
    pub fn render_masked(&self) -> impl IntoElement {
        self.render_inner(true)
    }

    fn render_inner(&self, masked: bool) -> impl IntoElement {
        let show = |s: &str| {
            if masked {
                "•".repeat(s.chars().count())
            } else {
                s.to_string()
            }
        };
        let sel = self.selection();
        let before = show(&self.text[..sel.start]);
        let selected = show(&self.text[sel.clone()]);
        let after = show(&self.text[sel.end..]);
        let caret = div().w(px(1.)).h(px(15.)).flex_shrink_0().bg(rgb(TEXT));
        div()
            .flex()
            .items_center()
            .w_full()
            .h(px(28.))
            .px_2()
            .overflow_hidden()
            .whitespace_nowrap()
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(ACCENT))
            .rounded_md()
            .text_color(rgb(TEXT))
            .child(div().flex_shrink_0().child(before))
            .when(selected.is_empty(), |d| d.child(caret))
            .when(!selected.is_empty(), |d| {
                d.child(div().flex_shrink_0().bg(rgb(SEL_BG)).child(selected))
            })
            .child(div().flex_shrink_0().child(after))
            .when(self.text.is_empty(), |d| d.border_color(rgb(BORDER)))
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn ks(key: &str, ch: Option<&str>) -> Keystroke {
        Keystroke {
            key: key.into(),
            key_char: ch.map(Into::into),
            ..Default::default()
        }
    }

    fn ks_mod(key: &str, control: bool, shift: bool) -> Keystroke {
        Keystroke {
            key: key.into(),
            modifiers: Modifiers {
                control,
                shift,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn edits_utf8_text() {
        // Как в Thunar: выделено имя без расширения, ввод заменяет его.
        let mut f = TextField::new("отчёт.txt", 0.."отчёт".len());
        f.key(&ks("и", Some("и")));
        assert_eq!(f.text, "и.txt");
        f.key(&ks("end", None));
        f.key(&ks("backspace", None));
        assert_eq!(f.text, "и.tx");
        f.key(&ks("home", None));
        f.key(&ks("delete", None));
        assert_eq!(f.text, ".tx");
        f.key(&ks("right", None));
        f.key(&ks("ж", Some("ж")));
        assert_eq!(f.text, ".жtx");
        assert!(!f.key(&ks("escape", None)));
    }

    #[test]
    fn selection_and_word_navigation() {
        let mut f = TextField::new("hello world_2 тест", 0..0);
        // Ctrl+Right jumps across words.
        f.key(&ks_mod("right", true, false));
        assert_eq!(f.cursor, 5);
        f.key(&ks_mod("right", true, true));
        assert_eq!(f.selected_text(), " world_2");
        assert_eq!(f.cut_selection().as_deref(), Some(" world_2"));
        assert_eq!(f.text, "hello тест");

        // Ctrl+A selects all.
        f.key(&ks_mod("a", true, false));
        assert_eq!(f.selected_text(), "hello тест");

        // Shift+Left shrinks selection from the right.
        f.key(&ks_mod("left", false, true));
        assert_eq!(f.selected_text(), "hello тес");

        // End + Ctrl+Backspace deletes last word.
        f.key(&ks("end", None));
        f.key(&ks_mod("backspace", true, false));
        assert_eq!(f.text, "hello ");

        // Defensive char boundary clamping doesn't panic on mid-UTF8 indices.
        let f2 = TextField::new("привет", 1..5);
        assert!(f2.text.is_char_boundary(f2.selection().start));
        assert!(f2.text.is_char_boundary(f2.selection().end));
    }
}
