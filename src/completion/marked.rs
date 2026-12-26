//! 書きかけの位置に、印の名前を差し込んだ文書。
//!
//! 書きかけの所は構文木に残らないことがある。名前を 1 つ書いた形にして読み直せば、そこに書ける
//! ものを、書き終えた文書と同じように木から決められる。

use crate::syntax::ast::Definition;
use crate::syntax::lexer::{Kind, Token, lex};
use crate::syntax::{Language, Tree};
use crate::text::TextRange;

/// 差し込む名前。キーワードと重ならなければ、何でもよい。
const MARKER: &str = "taso_cursor";

pub struct Marked {
    /// カーソルのある定義の辺りだけを読んだもの。位置は、その始まりから数える。
    pub tree: Tree,
    /// `tree` の中の、差し込んだ名前。
    pub marker: TextRange,
    /// もとのソースの、差し込んだ名前で置き換えた所。カーソルが単語の始まりにあれば、空。
    pub word: TextRange,
    /// `marker` の前の字句。
    pub previous: Option<Token>,
    /// コメントか文字列か数の中。
    pub is_text: bool,
    /// `marker` が、行の初めの字句か。
    pub starts_line: bool,
    /// 単語の後ろの、空白でない最初の文字。
    pub next: Option<char>,
}

impl Marked {
    #[must_use]
    pub fn new(tree: &Tree, offset: u32) -> Self {
        let source = &*tree.source;
        let mut offset = (offset as usize).min(source.len());
        while !source.is_char_boundary(offset) {
            offset -= 1;
        }
        let is_name = |character: char| character.is_ascii_alphanumeric() || character == '_';
        let start = source[..offset].trim_end_matches(is_name).len();
        // 名前のすぐ前では、その名前を置き換えずに、前に書き足す。
        let end = if start == offset {
            offset
        } else {
            source.len() - source[offset..].trim_start_matches(is_name).len()
        };
        let (from, to) = around(&tree.document.definitions, start, end);
        let to = to.unwrap_or(source.len()).max(end);
        let before = &source[from..start];
        let after = &source[end..to];
        let gap = if after.starts_with(is_name) { " " } else { "" };
        let piece = [before, MARKER, gap, after].concat();

        let lexed = lex(before, TextRange::at(0, before.len()));
        let previous = lexed.tokens.iter().rev().find(|t| t.kind != Kind::Eof);
        let touches = |range: TextRange| range.end as usize == before.len();
        let is_text = source[start..end].starts_with(|c: char| c.is_ascii_digit())
            || lexed.comments.last().is_some_and(|range| touches(*range))
            || previous.is_some_and(|token| {
                let is_unfinished = matches!(
                    token.kind,
                    Kind::String | Kind::BlockString | Kind::Int | Kind::Float | Kind::Invalid
                );
                is_unfinished && touches(token.range)
            });
        let previous_end = previous.map_or(0, |token| token.range.end as usize);
        Self {
            marker: TextRange::at(before.len(), MARKER.len()),
            word: TextRange::at(start, end - start),
            previous: previous.copied(),
            is_text,
            starts_line: previous.is_none() || before[previous_end..].contains('\n'),
            next: source[end..].trim_start().chars().next(),
            tree: Tree::parse(piece, Language::GraphQl),
        }
    }

    /// すぐ前に、空白なしで `kind` があるか。
    #[must_use]
    pub fn follows(&self, kind: Kind) -> bool {
        self.previous
            .is_some_and(|token| token.kind == kind && token.range.end == self.marker.start)
    }
}

/// `start` より前に始まる最後の定義の始まりと、`end` より後の最初の定義の始まり。
fn around(definitions: &[Definition], start: usize, end: usize) -> (usize, Option<usize>) {
    let starts = definitions
        .iter()
        .map(|node| node.range().start as usize)
        .collect::<Vec<_>>();
    let before = starts.iter().rfind(|at| **at < start);
    let after = starts.iter().find(|at| **at >= end && **at > start);
    (before.copied().unwrap_or(0), after.copied())
}
