//! 標準入力の JSON（ファイルの名前と中身の組の配列）のそれぞれの、埋め込まれた文書を 1 つずつ整形し、すべてを
//! 当てたファイルと、整形した範囲（元のファイルのバイト）を、JSON の配列で書き出す。
//!
//! Prettier との突き合わせ（`tools/oracle/format_embedded.mjs`）に使う。

use std::io;
use std::path::PathBuf;

use gql_taso_lsp::formatting::{Options, apply, format};
use gql_taso_lsp::syntax::{Language, Tree};

fn main() {
    let files: Vec<(PathBuf, String)> = serde_json::from_reader(io::stdin().lock()).unwrap();
    let options = Options {
        tab_width: 2,
        uses_tabs: false,
    };
    let formatted = files.into_iter().map(|(path, source)| {
        let tree = Tree::parse(source.as_str(), Language::of(&path).unwrap());
        let mut edits = Vec::new();
        let mut ranges = Vec::new();
        for section in &tree.sections {
            if let Some(found) = format(&tree, Some(section.range), options) {
                edits.extend(found);
                ranges.push([section.range.start, section.range.end]);
            }
        }
        (apply(&source, &edits), ranges, tree.sections.len())
    });
    println!("{}", serde_json::json!(formatted.collect::<Vec<_>>()));
}
