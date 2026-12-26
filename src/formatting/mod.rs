//! 整形。結果は、Prettier の既定の設定に合わせる。
//!
//! 構文木から作った文書を並べ（[`print`]・[`doc`]）、元の文書との違いだけを編集にする（[`edits`]）。

mod comments;
mod doc;
mod edits;
mod print;
mod width;

use crate::syntax::{Language, Tree};
use crate::text::TextRange;

/// 字下げの幅の上限。大きな値を頼まれても、メモリを使い切らない。
const MAX_TAB_WIDTH: usize = 16;

/// 整形を繰り返す回数の上限。行の途中にあったコメントは、動いた先で落ち着くまで、2 度以上かかることがある。
const PASSES: usize = 8;

/// 頼まれた書き方。
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub tab_width: usize,
    pub uses_tabs: bool,
}

/// `range` を `text` に置き換えること。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: TextRange,
    pub text: String,
}

/// `tree` を整形する編集。前から順に並び、重ならない。`range` があれば、その外を変えない。
///
/// 構文の誤りがあるか、整形すると字句かコメントが変わるか、整形を繰り返しても落ち着かなければ `None`。
#[must_use]
pub fn format(tree: &Tree, range: Option<TextRange>, options: Options) -> Option<Vec<Edit>> {
    if !tree.errors.is_empty() {
        return None;
    }
    if tree.document.definitions.is_empty() {
        return Some(Vec::new());
    }
    let options = Options {
        tab_width: options.tab_width.clamp(1, MAX_TAB_WIDTH),
        ..options
    };
    let mut output = settled(tree, options)?;
    // BOM は、字句でもコメントでもない。
    if tree.source.starts_with('\u{feff}') {
        output.insert(0, '\u{feff}');
    }
    let first = tree.source.find('\n').unwrap_or(0);
    if tree.source[..first].ends_with('\r') {
        output = output.replace('\n', "\r\n");
    }
    edits::edits(&tree.source, &output, range)
}

/// もう一度整形しても変わらない文書。改行は `\n`。
fn settled(tree: &Tree, options: Options) -> Option<String> {
    let mut output = doc::print(&print::document(tree), options);
    for _ in 0..PASSES {
        let again = Tree::parse(output.as_str(), Language::GraphQl);
        if !again.errors.is_empty() {
            return None;
        }
        let next = doc::print(&print::document(&again), options);
        if next == output {
            return Some(output);
        }
        output = next;
    }
    None
}

/// `edits` を当てた `source`。
#[must_use]
pub fn apply(source: &str, edits: &[Edit]) -> String {
    let mut output = String::with_capacity(source.len());
    let mut at = 0;
    for edit in edits {
        output += &source[at..edit.range.start as usize];
        output += &edit.text;
        at = edit.range.end as usize;
    }
    output + &source[at..]
}
