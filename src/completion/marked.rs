//! 書きかけの位置に、印の名前を差し込んだ文書。
//!
//! 書きかけの所は構文木に残らないことがある。名前を 1 つ書いた形にして読み直せば、そこに書ける
//! ものを、書き終えた文書と同じように木から決められる。

use crate::embedded::Section;
use crate::syntax::Tree;
use crate::syntax::ast::Definition;
use crate::syntax::lexer::{Kind, Token, lex};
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
        // 埋め込んだ文書では、その外を読まない。
        let whole = Section::whole(source);
        let cursor = u32::try_from(offset).unwrap_or(u32::MAX);
        let section = tree.section_at(cursor).unwrap_or(&whole);
        let (from, to) = around(&tree.document.definitions, section, start, end);
        let from = from.max(section.range.start as usize);
        let to = to
            .unwrap_or(source.len())
            .min(section.range.end as usize)
            .max(end);
        let before = &source[from..start];
        let after = &source[end..to];
        let gap = if after.starts_with(is_name) { " " } else { "" };
        let piece = [before, MARKER, gap, after].concat();

        // `${…}` の位置を、取り出した所に合わせる。
        let holes = |inside: TextRange, start: usize| {
            let holes = section
                .holes
                .iter()
                .filter(move |hole| inside.contains_range(**hole));
            holes.map(move |hole| {
                let length = (hole.end - hole.start) as usize;
                TextRange::at(start + (hole.start - inside.start) as usize, length)
            })
        };
        let mut written = Section {
            range: TextRange::at(0, before.len()),
            holes: holes(TextRange::at(from, before.len()), 0).collect(),
            is_template: section.is_template,
        };
        let lexed = lex(before, &written);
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
            tree: {
                let rest = holes(TextRange::at(end, after.len()), piece.len() - after.len());
                written.holes.extend(rest);
                written.range = TextRange::at(0, piece.len());
                Tree::of_sections(piece.into(), vec![written])
            },
        }
    }

    /// すぐ前に、空白なしで `kind` があるか。
    #[must_use]
    pub fn follows(&self, kind: Kind) -> bool {
        self.previous
            .is_some_and(|token| token.kind == kind && token.range.end == self.marker.start)
    }
}

/// `section` の定義のうち、`start` より前に始まる最後のものの始まりと、`end` より後の最初のものの始まり。
fn around(
    definitions: &[Definition],
    section: &Section,
    start: usize,
    end: usize,
) -> (usize, Option<usize>) {
    let ranges = definitions.iter().map(Definition::range);
    let starts = ranges.filter(|range| section.owns(*range));
    let starts: Vec<_> = starts.map(|range| range.start as usize).collect();
    let before = starts.iter().rfind(|at| **at < start);
    let after = starts.iter().find(|at| **at >= end && **at > start);
    (before.copied().unwrap_or(0), after.copied())
}
