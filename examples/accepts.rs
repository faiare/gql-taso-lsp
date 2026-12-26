//! 標準入力の JSON（文書の配列）のそれぞれが、構文の誤りなしに読めるかを、JSON の配列で書き出す。
//!
//! 公式の実装との突き合わせ（`tools/oracle/syntax.mjs`）に使う。

use std::io;

use gql_taso_lsp::syntax::{Language, Tree};

fn main() {
    let documents: Vec<String> = serde_json::from_reader(io::stdin().lock()).unwrap();
    let accepted = documents
        .into_iter()
        .map(|source| Tree::parse(source, Language::GraphQl).errors.is_empty());
    println!("{}", serde_json::json!(accepted.collect::<Vec<_>>()));
}
