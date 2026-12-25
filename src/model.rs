//! Плоское дерево узлов и статистика по типам файлов.

use std::collections::HashMap;
use std::path::Path;

use crate::scan::RawNode;

pub type NodeId = u32;

#[derive(Debug, Clone)]
pub struct Node {
    pub name: Box<str>,
    pub parent: Option<NodeId>,
    /// Дети, отсортированные по размеру (крупные первыми).
    pub children: Vec<NodeId>,
    pub is_dir: bool,
    pub size: u64,
    pub alloc: u64,
    /// Сколько всего файлов внутри (для файла — 1).
    pub files: u64,
    /// Индекс в [`Tree::types`]; у папок `None`.
    pub kind: Option<u16>,
}

#[derive(Debug, Clone)]
pub struct TypeStat {
    /// Расширение в нижнем регистре, без точки; пустая строка — «без расширения».
    pub ext: Box<str>,
    pub size: u64,
    pub files: u64,
}

#[derive(Debug, Clone)]
pub struct Tree {
    pub nodes: Vec<Node>,
    /// Типы файлов, отсортированные по размеру.
    pub types: Vec<TypeStat>,
}

/// Временный индекс непосредственных детей каталога.
pub struct BatchLookup<'a> {
    tree: &'a Tree,
    directory: Option<&'a Path>,
    children: HashMap<&'a str, NodeId>,
}

impl BatchLookup<'_> {
    pub fn find(&self, path: &Path) -> Option<NodeId> {
        let direct = self.directory.and_then(|dir| {
            let mut components = path.strip_prefix(dir).ok()?.components();
            let name = components.next()?;
            components.next().is_none().then_some(name)
        });
        let Some(name) = direct else {
            return self.tree.find(path);
        };
        self.children
            .get(&*name.as_os_str().to_string_lossy())
            .copied()
    }
}

impl Tree {
    pub fn batch_lookup<'a>(
        &'a self,
        directory: Option<&'a Path>,
        queries: usize,
    ) -> BatchLookup<'a> {
        // Для небольших выборок дешевле пройти по детям напрямую.
        const MIN_BATCH: usize = 64;
        let mut lookup = BatchLookup {
            tree: self,
            directory: None,
            children: HashMap::new(),
        };
        if queries >= MIN_BATCH
            && let Some(parent) = directory.and_then(|dir| self.find(dir))
        {
            let children = &self.node(parent).children;
            if children.len() >= MIN_BATCH {
                lookup.directory = directory;
                lookup.children.reserve(children.len());
                for &id in children {
                    // При совпадении имён после to_string_lossy берём первый узел.
                    lookup.children.entry(&self.node(id).name).or_insert(id);
                }
            }
        }
        lookup
    }

    pub const ROOT: NodeId = 0;

    pub fn from_raw(raw: RawNode) -> Self {
        let mut tree = Tree {
            nodes: Vec::new(),
            types: Vec::new(),
        };
        let mut ext_index: HashMap<Box<str>, u16> = HashMap::new();
        let mut type_acc: Vec<TypeStat> = Vec::new();
        tree.push(raw, None, &mut ext_index, &mut type_acc);
        tree.types = type_acc;
        tree.sort_types();
        tree
    }

    /// Упорядочивает типы по размеру, выкидывает опустевшие и перенумеровывает ссылки на них.
    fn sort_types(&mut self) {
        let mut order: Vec<u16> = (0..self.types.len() as u16)
            .filter(|&i| self.types[i as usize].files > 0)
            .collect();
        order.sort_by(|&a, &b| {
            let (a, b) = (&self.types[a as usize], &self.types[b as usize]);
            b.size.cmp(&a.size).then_with(|| a.ext.cmp(&b.ext))
        });
        let mut remap = vec![u16::MAX; self.types.len()];
        for (new, &old) in order.iter().enumerate() {
            remap[old as usize] = new as u16;
        }
        for n in &mut self.nodes {
            if let Some(k) = &mut n.kind {
                *k = remap[*k as usize];
            }
        }
        self.types = order
            .into_iter()
            .map(|i| self.types[i as usize].clone())
            .collect();
    }

    /// Убирает узел вместе с содержимым и пересчитывает размеры родителей.
    /// Сам узел остаётся в `nodes` отцепленным: его id больше нигде не встречается.
    pub fn remove(&mut self, id: NodeId) {
        let Some(parent) = self.node(id).parent else {
            return;
        };
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            let n = &self.nodes[cur as usize];
            if let Some(k) = n.kind {
                let t = &mut self.types[k as usize];
                t.size -= n.size;
                t.files -= 1;
            }
            stack.extend_from_slice(&n.children);
        }
        let n = self.node(id);
        let (size, alloc, files) = (n.size, n.alloc, n.files);
        self.nodes[parent as usize].children.retain(|&c| c != id);
        self.nodes[id as usize].parent = None;
        self.nodes[id as usize].children.clear();
        self.bump(parent, -(size as i128), -(alloc as i128), -(files as i128));
        self.sort_types();
    }

    /// Добавляет `raw` (свежий результат [`crate::scan::scan`]) внутрь папки `parent`.
    pub fn insert(&mut self, parent: NodeId, raw: RawNode) -> NodeId {
        let mut ext_index: HashMap<Box<str>, u16> = self
            .types
            .iter()
            .enumerate()
            .map(|(i, t)| (t.ext.clone(), i as u16))
            .collect();
        let mut types = std::mem::take(&mut self.types);
        let id = self.push(raw, Some(parent), &mut ext_index, &mut types);
        self.types = types;
        let n = self.node(id);
        let (size, alloc, files) = (n.size, n.alloc, n.files);
        self.nodes[parent as usize].children.push(id);
        self.bump(parent, size as i128, alloc as i128, files as i128);
        self.sort_types();
        id
    }

    /// Прибавляет разницу к узлу и всем предкам и пересортировывает их детей
    /// (порядок «крупное сверху»).
    fn bump(&mut self, from: NodeId, size: i128, alloc: i128, files: i128) {
        let mut cur = Some(from);
        while let Some(id) = cur {
            let n = &mut self.nodes[id as usize];
            n.size = (n.size as i128 + size).max(0) as u64;
            n.alloc = (n.alloc as i128 + alloc).max(0) as u64;
            n.files = (n.files as i128 + files).max(0) as u64;
            cur = n.parent;
            self.sort_children(id);
        }
    }

    fn sort_children(&mut self, id: NodeId) {
        let mut kids = std::mem::take(&mut self.nodes[id as usize].children);
        kids.sort_by(|&a, &b| {
            let (a, b) = (self.node(a), self.node(b));
            b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name))
        });
        self.nodes[id as usize].children = kids;
    }

    /// Узел по полному пути на диске.
    pub fn find(&self, path: &std::path::Path) -> Option<NodeId> {
        let rel = path.strip_prefix(&*self.node(Self::ROOT).name).ok()?;
        let mut cur = Self::ROOT;
        for comp in rel.components() {
            let name = comp.as_os_str().to_string_lossy();
            cur = *self
                .node(cur)
                .children
                .iter()
                .find(|&&c| *self.node(c).name == *name)?;
        }
        Some(cur)
    }

    /// Жив ли узел (не убран через [`Tree::remove`]).
    pub fn contains(&self, id: NodeId) -> bool {
        id == Self::ROOT
            || self
                .nodes
                .get(id as usize)
                .is_some_and(|n| n.parent.is_some())
    }

    fn push(
        &mut self,
        raw: RawNode,
        parent: Option<NodeId>,
        ext_index: &mut HashMap<Box<str>, u16>,
        types: &mut Vec<TypeStat>,
    ) -> NodeId {
        let id = self.nodes.len() as NodeId;
        let kind = if raw.is_dir {
            None
        } else {
            // Горячий путь: сотни тысяч файлов. Без выделения памяти, пока тип уже известен.
            let ext = extension_slice(&raw.name);
            let lower;
            let ext = if ext.bytes().any(|b| b.is_ascii_uppercase()) {
                lower = ext.to_ascii_lowercase();
                lower.as_str()
            } else {
                ext
            };
            let idx = match ext_index.get(ext) {
                Some(&i) => i,
                None => {
                    let i = types.len() as u16;
                    types.push(TypeStat {
                        ext: ext.into(),
                        size: 0,
                        files: 0,
                    });
                    ext_index.insert(ext.into(), i);
                    i
                }
            };
            let t = &mut types[idx as usize];
            t.size += raw.size;
            t.files += 1;
            Some(idx)
        };
        self.nodes.push(Node {
            name: raw.name,
            parent,
            children: Vec::new(),
            is_dir: raw.is_dir,
            size: raw.size,
            alloc: raw.alloc,
            files: if raw.is_dir { 0 } else { 1 },
            kind,
        });

        let mut kids = raw.children;
        kids.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
        let mut ids = Vec::with_capacity(kids.len());
        let mut files = 0;
        for k in kids {
            let cid = self.push(k, Some(id), ext_index, types);
            files += self.nodes[cid as usize].files;
            ids.push(cid);
        }
        let n = &mut self.nodes[id as usize];
        n.children = ids;
        if n.is_dir {
            n.files = files;
        }
        id
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    /// Путь от корня до узла включительно.
    pub fn ancestors(&self, id: NodeId) -> Vec<NodeId> {
        let mut v = vec![id];
        let mut cur = id;
        while let Some(p) = self.node(cur).parent {
            v.push(p);
            cur = p;
        }
        v.reverse();
        v
    }

    /// Полный путь к узлу на диске.
    pub fn path(&self, id: NodeId) -> std::path::PathBuf {
        let mut p = std::path::PathBuf::new();
        for a in self.ancestors(id) {
            p.push(&*self.node(a).name);
        }
        p
    }

    /// Доля узла от родителя, 0..=1.
    pub fn share_of_parent(&self, id: NodeId) -> f64 {
        match self.node(id).parent {
            Some(p) if self.node(p).size > 0 => {
                self.node(id).size as f64 / self.node(p).size as f64
            }
            Some(_) => 0.0,
            None => 1.0,
        }
    }
}

/// Расширение файла: `photo.JPG` → `jpg`, `.bashrc` → ``, `a.tar.gz` → `gz`.
/// Числовые хвосты версий пропускаются, если перед ними есть настоящее расширение:
/// `libfoo.so.12.0` → `so`, но `data.046` → `046`.
pub fn extension(name: &str) -> Box<str> {
    extension_slice(name).to_ascii_lowercase().into()
}

/// То же, что [`extension`], но срезом исходного имени, без смены регистра.
fn extension_slice(name: &str) -> &str {
    fn last(s: &str) -> Option<&str> {
        match s.rfind('.') {
            Some(0) | None => None,
            Some(i) if i + 1 == s.len() => None,
            Some(i) => Some(&s[i + 1..]),
        }
    }
    let is_num = |e: &str| e.bytes().all(|b| b.is_ascii_digit());
    let Some(first) = last(name) else { return "" };
    let mut rest = name;
    let mut ext = first;
    while is_num(ext) {
        rest = &rest[..rest.len() - ext.len() - 1];
        match last(rest) {
            Some(e) => ext = e,
            // Настоящего расширения нет — оставляем числовое как есть.
            None => return first,
        }
    }
    ext
}

/// Человекочитаемый размер: `1536` → `1.5 КБ`.
pub fn human_size(bytes: u64) -> String {
    localized_size(bytes, crate::language::russian())
}
fn localized_size(bytes: u64, ru: bool) -> String {
    let units = if ru {
        ["Б", "КБ", "МБ", "ГБ", "ТБ", "ПБ"]
    } else {
        ["B", "KB", "MB", "GB", "TB", "PB"]
    };
    if bytes < 1024 {
        return format!("{bytes} {}", units[0]);
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", units[u])
    } else {
        format!("{v:.1} {}", units[u])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn file(name: &str, size: u64) -> RawNode {
        RawNode {
            name: name.into(),
            size,
            alloc: size,
            ..Default::default()
        }
    }

    #[test]
    fn batch_lookup_matches_find_after_changes() {
        use std::os::unix::ffi::OsStrExt;

        let mut children: Vec<_> = (0..100).map(|i| file(&format!("f{i}"), i)).collect();
        children.extend([file("�", 3), file("�", 2), file(".hidden", 1)]);
        children.push(RawNode {
            name: "nested".into(),
            is_dir: true,
            children: vec![file("leaf", 10)],
            ..Default::default()
        });
        let mut tree = Tree::from_raw(RawNode {
            name: "/r".into(),
            is_dir: true,
            children: vec![RawNode {
                name: "dir".into(),
                is_dir: true,
                children,
                ..Default::default()
            }],
            ..Default::default()
        });
        let dir = Path::new("/r/dir");
        let paths = [
            dir,
            Path::new("/r"),
            Path::new("/r/dir/f0"),
            Path::new("/r/dir/f99"),
            Path::new("/r/dir/.hidden"),
            Path::new("/r/dir/nested/leaf"),
            Path::new("/r/dir/renamed"),
            Path::new("/r/dir/missing"),
            Path::new("/other"),
            Path::new(std::ffi::OsStr::from_bytes(b"/r/dir/\xff")),
        ];
        let check = |tree: &Tree| {
            for count in [1, 63, 64, 100] {
                let lookup = tree.batch_lookup(Some(dir), count);
                assert_eq!(lookup.children.is_empty(), count < 64);
                for path in paths {
                    assert_eq!(lookup.find(path), tree.find(path), "Путь {path:?}");
                }
            }
        };
        check(&tree);
        tree.remove(tree.find(paths[3]).unwrap());
        tree.remove(tree.find(paths[9]).unwrap());
        tree.insert(tree.find(dir).unwrap(), file("renamed", 99));
        check(&tree);
    }

    #[test]
    fn builds_sorted_tree_and_types() {
        let raw = RawNode {
            name: "/r".into(),
            is_dir: true,
            size: 600,
            alloc: 600,
            children: vec![
                file("small.txt", 100),
                RawNode {
                    name: "dir".into(),
                    is_dir: true,
                    size: 500,
                    alloc: 500,
                    children: vec![file("a.MP4", 300), file("b.mp4", 200)],
                },
            ],
        };
        let t = Tree::from_raw(raw);
        let root = t.node(Tree::ROOT);
        assert_eq!(root.files, 3);
        assert_eq!(&*t.node(root.children[0]).name, "dir", "крупное первым");
        assert_eq!(&*t.types[0].ext, "mp4");
        assert_eq!(t.types[0].size, 500);
        assert_eq!(t.types[0].files, 2);
        let mp4 = t.node(t.node(root.children[0]).children[0]);
        assert_eq!(mp4.kind, Some(0), "индексы типов перенумерованы");
        assert_eq!(
            t.path(t.node(root.children[0]).children[1]),
            std::path::Path::new("/r/dir/b.mp4")
        );
        assert!((t.share_of_parent(root.children[0]) - 5.0 / 6.0).abs() < 1e-9);
    }

    #[test]
    fn remove_and_insert_keep_totals() {
        let raw = RawNode {
            name: "/r".into(),
            is_dir: true,
            children: vec![
                file("a.txt", 100),
                RawNode {
                    name: "d".into(),
                    is_dir: true,
                    size: 50,
                    alloc: 50,
                    children: vec![file("b.png", 50)],
                },
            ],
            size: 150,
            alloc: 150,
        };
        let mut t = Tree::from_raw(raw);
        let d = t.find(Path::new("/r/d")).unwrap();
        let a = t.find(Path::new("/r/a.txt")).unwrap();
        assert_eq!(t.node(Tree::ROOT).children, vec![a, d]);

        // В папку d кладём крупный файл: она становится первой, корень растёт.
        let big = t.insert(d, file("big.png", 1000));
        assert_eq!(t.node(Tree::ROOT).size, 1150);
        assert_eq!(t.node(Tree::ROOT).files, 3);
        assert_eq!(t.node(Tree::ROOT).children, vec![d, a]);
        assert_eq!(t.node(d).children[0], big);
        assert_eq!(&*t.types[0].ext, "png");
        assert_eq!(t.types[0].files, 2);
        assert_eq!(t.path(big), Path::new("/r/d/big.png"));

        // Убираем папку целиком: тип png исчезает, индексы типов пересчитаны.
        t.remove(d);
        assert!(!t.contains(d) && t.contains(a));
        assert_eq!(t.node(Tree::ROOT).size, 100);
        assert_eq!(t.node(Tree::ROOT).files, 1);
        assert_eq!(t.types.len(), 1);
        assert_eq!(t.node(a).kind, Some(0));
        assert_eq!(t.find(Path::new("/r/d")), None);
    }

    #[test]
    fn extensions_and_sizes() {
        assert_eq!(&*extension("photo.JPG"), "jpg");
        assert_eq!(&*extension(".bashrc"), "");
        assert_eq!(&*extension("a.tar.gz"), "gz");
        assert_eq!(&*extension("Makefile"), "");
        assert_eq!(&*extension("libvulkan.so.1.4.363"), "so");
        assert_eq!(&*extension("libfoo.so.12"), "so");
        assert_eq!(&*extension("backup.7z"), "7z");
        assert_eq!(&*extension("2024"), "");
        assert_eq!(&*extension("data.046"), "046");
        assert_eq!(&*extension("archive.tar.001"), "tar");
        assert_eq!(localized_size(1536, false), "1.5 KB");
        assert_eq!(localized_size(512, true), "512 Б");
        assert_eq!(localized_size(1536, true), "1.5 КБ");
        assert_eq!(localized_size(250 * 1024 * 1024 * 1024, true), "250 ГБ");
    }
}
