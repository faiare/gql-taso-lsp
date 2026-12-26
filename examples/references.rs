//! 名前の参照を探し、数と時間を書き出す。
//!
//! `cargo run --release --example references -- <ディレクトリ> [<名前>...]`
//!
//! 名前を書かなければ、すべての宣言を 1 つずつ探し、数の多いものと、時間のかかったものを見せる。

use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use gql_taso_lsp::declarations::Origin;
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{BUILTIN, BUILTIN_SOURCE, Index};
use gql_taso_lsp::project::{read, read_tree, source_files_in, summarize_files};
use gql_taso_lsp::references::find;
use gql_taso_lsp::resolve::walk;
use gql_taso_lsp::sources::Sources;
use gql_taso_lsp::syntax::Tree;

/// 名前を書かないときに、探し続ける長さ。
const LIMIT: Duration = Duration::from_secs(30);

struct Disk;

impl Sources for Disk {
    fn text(&self, path: &Path) -> Option<Arc<str>> {
        if path == Path::new(BUILTIN) {
            return Some(BUILTIN_SOURCE.into());
        }
        read(path).map(Into::into)
    }

    fn tree(&self, path: &Path) -> Option<Arc<Tree>> {
        read_tree(path).map(Arc::new)
    }
}

fn main() {
    let mut arguments = env::args().skip(1);
    let folders = Folders::new([PathBuf::from(arguments.next().expect("ディレクトリがない"))]);
    let names: Vec<String> = arguments.collect();
    let files = summarize_files(source_files_in(&folders), || {});
    let index = Index::new(folders, files);
    let cancelled = AtomicBool::new(false);
    let start = Instant::now();
    let mut results = Vec::new();
    'files: for (path, _) in index.files() {
        let Some(tree) = read_tree(path) else {
            continue;
        };
        let origin = Origin {
            index: &index,
            sources: &Disk,
            path,
            tree: &tree,
        };
        let mut found = Vec::new();
        walk(&tree, origin.schema(), |occurrence| {
            let name = occurrence.symbol.name();
            if occurrence.is_definition && (names.is_empty() || names.iter().any(|it| it == name)) {
                found.push(occurrence);
            }
        });
        for occurrence in found {
            let started = Instant::now();
            let Some(references) = find(&origin, occurrence, &cancelled) else {
                continue;
            };
            let time = started.elapsed();
            let counts = (references.references.len(), references.maybe.len());
            results.push((time, counts, format!("{:?}", occurrence.symbol)));
            if start.elapsed() > LIMIT {
                break 'files;
            }
        }
    }
    let total: Duration = results.iter().map(|(time, ..)| *time).sum();
    println!("{} declarations in {total:?}", results.len());
    let show = |title: &str, results: &[(Duration, (usize, usize), String)]| {
        println!("{title}:");
        for (time, (sure, maybe), symbol) in results.iter().take(10) {
            println!("  {time:?}: {sure} references, {maybe} unclear: {symbol}");
        }
    };
    results.sort_by_key(|(time, ..)| std::cmp::Reverse(*time));
    show("slowest", &results);
    results.sort_by_key(|(_, counts, _)| std::cmp::Reverse(*counts));
    show("most used", &results);
}
