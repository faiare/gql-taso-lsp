//! 標準入力の JSON（ファイルのパスの配列）のそれぞれに埋め込まれた GraphQL の、範囲と `${…}` の範囲を、
//! JSON の配列で書き出す。範囲はバイトで数える。
//!
//! TypeScript の構文木との突き合わせ（`tools/oracle/embedded.mjs`）に使う。

use std::io;
use std::path::PathBuf;

use gql_taso_lsp::project::read_tree;
use gql_taso_lsp::text::TextRange;

fn main() {
    let paths: Vec<PathBuf> = serde_json::from_reader(io::stdin().lock()).unwrap();
    let pair = |range: &TextRange| [range.start, range.end];
    let files = paths.iter().map(|path| {
        let tree = read_tree(path).unwrap();
        let sections = tree.sections.iter();
        let sections = sections.map(|section| {
            let holes: Vec<_> = section.holes.iter().map(pair).collect();
            (pair(&section.range), holes)
        });
        sections.collect::<Vec<_>>()
    });
    println!("{}", serde_json::json!(files.collect::<Vec<_>>()));
}
