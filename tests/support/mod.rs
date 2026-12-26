//! テストの書き方の共通部分。
//!
//! ソースの中の `$0` はカーソル、`«…»` は範囲を表す。どちらも GraphQL には書けない。

#![allow(dead_code, reason = "テストごとに一部だけを使う")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gql_taso_lsp::declarations::{Origin, Place};
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{BUILTIN, BUILTIN_SOURCE, Index, Schema, summarize};
use gql_taso_lsp::project::{load, read, read_tree};
use gql_taso_lsp::sources::Sources;
use gql_taso_lsp::syntax::{Language, Tree};
use gql_taso_lsp::text::TextRange;

/// `path` を、`root` から見た `/` 区切りの名前にする。`root` の外なら、そのまま。
pub fn relative(root: &Path, path: &Path) -> String {
    let path = path.strip_prefix(root).unwrap_or(path);
    let name = path.to_str().unwrap();
    if cfg!(windows) {
        name.replace('\\', "/")
    } else {
        name.to_owned()
    }
}

/// 印を取り除いたソース。
pub struct Marked {
    pub text: String,
    /// `$0` の位置。
    pub cursors: Vec<u32>,
    /// `«…»` の範囲。始まりの順。
    pub ranges: Vec<TextRange>,
}

pub fn marked(source: &str) -> Marked {
    let mut found = Marked {
        text: String::new(),
        cursors: Vec::new(),
        ranges: Vec::new(),
    };
    let mut open = Vec::new();
    let mut rest = source;
    while let Some(character) = rest.chars().next() {
        let at = u32::try_from(found.text.len()).unwrap();
        if let Some(after) = rest.strip_prefix("$0") {
            found.cursors.push(at);
            rest = after;
            continue;
        }
        match character {
            '«' => {
                open.push(found.ranges.len());
                found.ranges.push(TextRange::new(at, at));
            }
            '»' => found.ranges[open.pop().expect("« がない")].end = at,
            _ => found.text.push(character),
        }
        rest = &rest[character.len_utf8()..];
    }
    assert!(open.is_empty(), "» がない");
    found
}

/// 1 つのカーソルのあるソース。
pub fn cursor(source: &str) -> (String, u32) {
    let marked = marked(source);
    assert_eq!(marked.cursors.len(), 1, "$0 は 1 つ書く");
    (marked.text, marked.cursors[0])
}

pub fn parse(source: &str) -> Tree {
    Tree::parse(source, Language::GraphQl)
}

/// ファイル `name` の `text` を、拡張子に合わせて読む。
pub fn parse_as(name: &str, text: &str) -> Tree {
    Tree::parse(text, Language::of(Path::new(name)).unwrap())
}

/// 作業フォルダー `/p` に、`files`（フォルダーからのパスと内容）があるときの索引。
pub fn index(files: &[(&str, &str)]) -> Index {
    let folders = Folders::new(["/p"]);
    let files = files
        .iter()
        .map(|(name, text)| (path(name), summarize(&parse_as(name, text))));
    Index::new(folders, files.collect())
}

pub fn path(name: &str) -> PathBuf {
    Path::new("/p").join(name)
}

/// 1 つのファイルだけのスキーマ。
pub fn schema(source: &str) -> Arc<Schema> {
    let index = index(&[("schema.graphql", source)]);
    index.schema(&path("schema.graphql")).clone()
}

/// メモリの中のファイル。名前は `/p` からのパス。
pub struct Files(HashMap<PathBuf, Arc<Tree>>);

impl Files {
    pub fn new(files: &[(&str, &str)]) -> Self {
        let files = files.iter();
        let mut files: HashMap<_, _> = files
            .map(|(name, text)| (path(name), Arc::new(parse_as(name, text))))
            .collect();
        files.insert(BUILTIN.into(), Arc::new(parse(BUILTIN_SOURCE)));
        Self(files)
    }
}

impl Sources for Files {
    fn text(&self, path: &Path) -> Option<Arc<str>> {
        Some(self.0.get(path)?.source.clone())
    }

    fn tree(&self, path: &Path) -> Option<Arc<Tree>> {
        self.0.get(path).cloned()
    }
}

/// メモリの中のプロジェクト。どれか 1 つのファイルに、カーソルが 1 つある。
pub struct Project {
    pub index: Index,
    pub files: Files,
    /// `«…»` の範囲。ファイルの順。
    pub places: Vec<Place>,
    path: PathBuf,
    tree: Arc<Tree>,
    pub offset: u32,
}

impl Project {
    pub fn new(files: &[(&str, &str)]) -> Self {
        let files = files.iter().map(|(name, source)| (*name, marked(source)));
        let mut files: Vec<_> = files.collect();
        files.sort_by_key(|(name, _)| *name);
        let texts = files.iter().map(|(name, marked)| (*name, &*marked.text));
        let texts: Vec<(&str, &str)> = texts.collect();
        let mut cursors = files
            .iter()
            .filter(|(_, marked)| !marked.cursors.is_empty());
        let (name, asked) = cursors.next().expect("$0 がない");
        assert!(
            cursors.next().is_none() && asked.cursors.len() == 1,
            "$0 は 1 つ書く"
        );
        let read = Files::new(&texts);
        let places = files.iter().flat_map(|(name, marked)| {
            let path: Arc<Path> = path(name).into();
            let ranges = marked.ranges.iter();
            ranges.map(move |range| Place {
                path: path.clone(),
                range: *range,
            })
        });
        Self {
            index: index(&texts),
            places: places.collect(),
            path: path(name),
            tree: read.tree(&path(name)).unwrap(),
            offset: asked.cursors[0],
            files: read,
        }
    }

    pub fn origin(&self) -> Origin<'_> {
        Origin {
            index: &self.index,
            sources: &self.files,
            path: &self.path,
            tree: &self.tree,
        }
    }

    /// 場所を、`ファイル:行:書かれたもの` の形にしたもの。
    pub fn shown(&self, places: &[Place]) -> Vec<String> {
        let places = places.iter().map(|place| {
            let source = self.files.text(&place.path).unwrap();
            let line = source[..place.range.start as usize].matches('\n').count();
            let name = place.path.file_name().unwrap().to_str().unwrap();
            format!("{name}:{line}:{}", place.range.of(&source))
        });
        places.collect()
    }
}

/// ディスクのファイルを、そのまま読む。
pub struct Disk;

impl Sources for Disk {
    fn text(&self, path: &Path) -> Option<Arc<str>> {
        read(path).map(Into::into)
    }

    fn tree(&self, path: &Path) -> Option<Arc<Tree>> {
        read_tree(path).map(Arc::new)
    }
}

/// `tests/fixtures/<name>` を作業フォルダーにした索引。中身は [`Disk`] で読む。
pub fn fixture(name: &str) -> Index {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    load(Folders::new([root]), |_, _| {})
}
