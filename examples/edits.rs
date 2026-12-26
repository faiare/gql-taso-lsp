//! 1 文字の編集のたびにかかる、索引の作り直しの時間を書き出す。
//!
//! `cargo run --release --example edits -- <ディレクトリ>...`
//!
//! いちばん大きなスキーマのファイルと、クエリのファイルのそれぞれを、少しずつずらしながら置き換える。

use std::env;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{FileSummary, Index, summarize};
use gql_taso_lsp::project::{load, read};
use gql_taso_lsp::syntax::{Language, Tree};

const TIMES: u32 = 50;

fn main() {
    for directory in env::args().skip(1) {
        let start = Instant::now();
        let index = load(Folders::new([PathBuf::from(&directory)]), |_, _| {});
        let count = index.files().count();
        println!("{directory}: {count} files in {:?}", start.elapsed());
        measure(&index, "schema", |file| file.types.len());
        measure(&index, "query", |file| file.operations.len());
    }
}

/// `size` のいちばん大きいファイルを編集する。
fn measure(index: &Index, what: &str, size: fn(&FileSummary) -> usize) {
    let files = index
        .files()
        .filter(|(path, _)| Language::of(path).is_some());
    let Some((path, file)) = files.max_by_key(|(_, file)| size(file)) else {
        return;
    };
    let Some(source) = read(path).filter(|_| size(file) > 0) else {
        return;
    };
    let path: &Path = path;
    let mut index = index.clone();
    let (mut parsing, mut applying) = (0.0, 0.0);
    for times in 0..TIMES {
        let text = format!("{}{source}", " ".repeat(1 + times as usize % 2));
        let start = Instant::now();
        let summary = summarize(&Tree::parse(text, Language::GraphQl));
        parsing += start.elapsed().as_secs_f64();
        // 答えを作っている要求があれば、写しを取ってから書き換える。
        let before = index.clone();
        let start = Instant::now();
        let mut after = before.clone();
        after.set(path, summary);
        index = black_box(after);
        applying += start.elapsed().as_secs_f64();
    }
    let milliseconds = |seconds: f64| seconds * 1000.0 / f64::from(TIMES);
    println!(
        "  {what} ({} bytes): parse {:.2} ms, index {:.2} ms",
        source.len(),
        milliseconds(parsing),
        milliseconds(applying),
    );
}
