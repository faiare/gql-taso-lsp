//! 整形。結果は、Prettier の既定の設定に合わせる。
//!
//! 構文木から作った文書を並べ（[`print`]・[`doc`]）、元の文書との違いだけを編集にする（[`edits`]）。

mod comments;
mod doc;
mod edits;
mod embedded;
mod print;
mod width;

use crate::embedded::Section;
use crate::syntax::{Language, Tree};
use crate::text::TextRange;
use edits::Side;

/// 1 行に収める幅。
const LIMIT: usize = 80;

/// 字下げの幅の上限。大きな値を頼まれても、メモリを使い切らない。
const MAX_TAB_WIDTH: usize = 16;

/// 整形を繰り返す回数の上限。行の途中にあったコメントは、動いた先で落ち着くまで、2 度以上かかることがある。
const PASSES: usize = 8;

/// 整形する文書の、字句とコメントの数の上限。構文木などで、1 つに数百バイトを使う。
///
/// GitHub のスキーマ（1.6 MB）で 9 万、生成された説明の短いスキーマは 1 MB で 20 万ほど。
const MAX_TOKENS: usize = 2_000_000;

/// 整形した文書の大きさの上限。深い字下げで、元の何百倍にもなりうる。
const MAX_OUTPUT: usize = 32 << 20;

/// 編集の数の上限。超えたら、1 つにまとめる。
const MAX_EDITS: usize = 100_000;

/// 整形しない理由。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unformatted {
    /// 構文の誤りがあるか、整形すると字句かコメントが変わるか、整形を繰り返しても落ち着かない。
    Unsure,
    /// 大きすぎる。
    TooLarge,
}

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
/// 埋め込んだ文書では、1 つの文書の中の `range` を渡されたときだけ整形する。ファイルの全体は、
/// TypeScript などの整形と取り合う。
///
/// # Errors
///
/// 整形しないとき。途中まで整形したものは返さない。
pub fn format(
    tree: &Tree,
    range: Option<TextRange>,
    options: Options,
) -> Result<Vec<Edit>, Unformatted> {
    let options = Options {
        tab_width: options.tab_width.clamp(1, MAX_TAB_WIDTH),
        ..options
    };
    if tree.is_embedded() {
        return embedded::format(tree, range.ok_or(Unformatted::Unsure)?, options);
    }
    if !tree.errors.is_empty() {
        return Err(Unformatted::Unsure);
    }
    if tree.document.definitions.is_empty() {
        return Ok(Vec::new());
    }
    let before = Side::new(&tree.source, &Section::whole(&tree.source))?;
    let mut output = settled(tree, options, LIMIT)?;
    // BOM は、字句でもコメントでもない。
    if tree.source.starts_with('\u{feff}') {
        output.insert(0, '\u{feff}');
    }
    let output = with_newlines_of(&tree.source, output);
    before.edits_to(&output, 0, range)
}

/// `output` の改行を、`source` の最初の改行に合わせる。
fn with_newlines_of(source: &str, output: String) -> String {
    let first = source.find('\n').unwrap_or(0);
    if source[..first].ends_with('\r') {
        output.replace('\n', "\r\n")
    } else {
        output
    }
}

/// 幅 `limit` に収めた、もう一度整形しても変わらない文書。改行は `\n`。
fn settled(tree: &Tree, options: Options, limit: usize) -> Result<String, Unformatted> {
    let mut output = doc::print(&print::document(tree), options, limit)?;
    for _ in 0..PASSES {
        let again = Tree::parse(output.as_str(), Language::GraphQl);
        if !again.errors.is_empty() {
            return Err(Unformatted::Unsure);
        }
        let next = doc::print(&print::document(&again), options, limit)?;
        if next == output {
            return Ok(output);
        }
        output = next;
    }
    Err(Unformatted::Unsure)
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
