//! 標準入力の JSON（文書の配列）のそれぞれを整形し、JSON の配列で書き出す。整形しないものは `null`。
//!
//! Prettier との突き合わせ（`tools/oracle/format.mjs`）に使う。

use std::io;

use gql_taso_lsp::formatting::{Options, apply, format};
use gql_taso_lsp::syntax::{Language, Tree};

fn main() {
    let documents: Vec<String> = serde_json::from_reader(io::stdin().lock()).unwrap();
    let options = Options {
        tab_width: 2,
        uses_tabs: false,
    };
    let formatted = documents.into_iter().map(|source| {
        let tree = Tree::parse(source.as_str(), Language::GraphQl);
        Some(apply(&source, &format(&tree, None, options).ok()?))
    });
    println!("{}", serde_json::json!(formatted.collect::<Vec<_>>()));
}
