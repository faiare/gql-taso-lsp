//! LSP の位置（行と列）と、ソースの中のバイトの位置の変換。
//!
//! 行は `\n` だけで区切る。使う側（Taso Code）のエディターと同じ数え方で、単独の `\r` は
//! 行の中の文字とみなす。

use lsp_types::{Position, PositionEncodingKind, Range, TextDocumentContentChangeEvent};

use serde_json::{Value, json};

use super::query::includes;
use crate::text::TextRange;

/// 列の数え方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
}

impl Encoding {
    /// 相手が受け付ければ、変換の軽い UTF-8。だめなら、必ず使える UTF-16。
    ///
    /// `accepted` は、相手の宣言した `positionEncodings`。
    pub fn choose(accepted: &Value) -> Self {
        if includes(accepted, &json!(PositionEncodingKind::UTF8)) {
            Self::Utf8
        } else {
            Self::Utf16
        }
    }

    pub fn kind(self) -> PositionEncodingKind {
        match self {
            Self::Utf8 => PositionEncodingKind::UTF8,
            Self::Utf16 => PositionEncodingKind::UTF16,
        }
    }

    fn units(self, character: char) -> usize {
        match self {
            Self::Utf8 => character.len_utf8(),
            Self::Utf16 => character.len_utf16(),
        }
    }

    /// 行や列が足りなければ行末か末尾に、文字の途中ならその文字の先頭に丸める。
    pub fn offset(self, text: &str, position: Position) -> usize {
        let Some(start) = line_start(text.as_bytes(), position.line as usize) else {
            return text.len();
        };
        let rest = &text[start..];
        let line = match rest.split_once('\n') {
            Some((line, _)) => line.strip_suffix('\r').unwrap_or(line),
            None => rest,
        };
        let mut column = 0;
        for (at, character) in line.char_indices() {
            column += self.units(character);
            if column > position.character as usize {
                return start + at;
            }
        }
        start + line.len()
    }

    /// [`Self::offset`] を、構文木の範囲と比べられる形にしたもの。
    pub fn at(self, text: &str, position: Position) -> u32 {
        u32::try_from(self.offset(text, position)).unwrap_or(u32::MAX)
    }

    /// ディスクのファイルは UTF-8 とは限らないので、バイトのまま受け取る。
    pub fn position(self, source: &[u8], offset: usize) -> Position {
        let before = &source[..offset.min(source.len())];
        let start = before
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |newline| newline + 1);
        let line = before.iter().filter(|byte| **byte == b'\n').count();
        written(line, self.length(&before[start..]))
    }

    /// 1 行の中の `text` の長さ。
    fn length(self, text: &[u8]) -> usize {
        if text.is_ascii() {
            return text.len();
        }
        let text = String::from_utf8_lossy(text);
        text.chars().map(|character| self.units(character)).sum()
    }

    pub fn range(self, source: &[u8], range: TextRange) -> Range {
        Range::new(
            self.position(source, range.start as usize),
            self.position(source, range.end as usize),
        )
    }

    /// `didChange` の変更を 1 つ当てる。範囲がなければ、全体を置き換える。
    pub fn apply(self, text: &mut String, change: &TextDocumentContentChangeEvent) {
        let Some(range) = change.range else {
            text.clone_from(&change.text);
            return;
        };
        let start = self.offset(text, range.start);
        let end = self.offset(text, range.end).max(start);
        let left = self.half(text, start, range.start);
        let right = self.half(text, end, range.end);
        if left.is_none() && right.is_none() {
            text.replace_range(start..end, &change.text);
            return;
        }
        // 相手には、消していない片側が残っている。除くと、行の後ろの列がずれる。
        let mut new: Vec<u16> = left.map(|[first, _]| first).into_iter().collect();
        new.extend(change.text.encode_utf16());
        new.extend(right.map(|[_, second]| second));
        let end = end + right.map_or(0, |_| '\u{10000}'.len_utf8());
        text.replace_range(start..end, &String::from_utf16_lossy(&new));
    }

    /// `position` が、`offset` から始まる文字の途中なら、その文字の UTF-16 での 2 つの片側。
    fn half(self, text: &str, offset: usize, position: Position) -> Option<[u16; 2]> {
        let character = text[offset..].chars().next()?;
        if self != Self::Utf16 || character.len_utf16() != 2 {
            return None;
        }
        let start = self.position(text.as_bytes(), offset);
        let is_inside = start.line == position.line && start.character < position.character;
        is_inside.then(|| {
            let mut halves = [0; 2];
            character.encode_utf16(&mut halves);
            halves
        })
    }
}

/// 0 から数えて `line` 番目の行の始まり。なければ `None`。
fn line_start(text: &[u8], line: usize) -> Option<usize> {
    const BLOCK: usize = 1024;
    if line == 0 {
        return Some(0);
    }
    let mut left = line;
    for (at, block) in text.chunks(BLOCK).enumerate() {
        // まとめて数えられるので、1 行ずつ探すより速い。
        let count = block.iter().filter(|byte| **byte == b'\n').count();
        if count >= left {
            let mut newlines = block.iter().enumerate().filter(|(_, byte)| **byte == b'\n');
            return newlines
                .nth(left - 1)
                .map(|(inner, _)| at * BLOCK + inner + 1);
        }
        left -= count;
    }
    None
}

fn written(line: usize, column: usize) -> Position {
    Position::new(
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(column).unwrap_or(u32::MAX),
    )
}

/// 1 つのソースの、多くの位置をまとめて変換したもの。[`Encoding::position`] は、呼ぶたびに先頭から数える。
pub struct Positions(Vec<(u32, Position)>);

impl Positions {
    /// `offsets` は、後で尋ねる位置のすべて。順は問わない。
    pub fn new(encoding: Encoding, source: &[u8], mut offsets: Vec<u32>) -> Self {
        offsets.sort_unstable();
        offsets.dedup();
        let (mut before, mut line, mut column) = (0, 0, 0);
        let positions = offsets.into_iter().map(|offset| {
            let end = (offset as usize).min(source.len());
            let passed = &source[before..end];
            before = end;
            let mut last = passed;
            if let Some(newline) = passed.iter().rposition(|byte| *byte == b'\n') {
                line += passed.iter().filter(|byte| **byte == b'\n').count();
                column = 0;
                last = &passed[newline + 1..];
            }
            column += encoding.length(last);
            (offset, written(line, column))
        });
        Self(positions.collect())
    }

    /// `new` に渡していない位置は、渡したもののうちすぐ後のものになる。
    pub fn position(&self, offset: u32) -> Position {
        let at = self.0.partition_point(|(known, _)| *known < offset);
        self.0
            .get(at)
            .map(|(_, position)| *position)
            .unwrap_or_default()
    }

    pub fn range(&self, range: TextRange) -> Range {
        Range::new(self.position(range.start), self.position(range.end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 「あ」は UTF-8 で 3・UTF-16 で 1、「😀」は UTF-8 で 4・UTF-16 で 2。
    const TEXT: &str = "query\r\n$aあ😀 = 1;\n\n終";

    fn change(range: Option<[u32; 4]>, text: &str) -> TextDocumentContentChangeEvent {
        TextDocumentContentChangeEvent {
            range: range.map(|[line, column, end_line, end_column]| {
                Range::new(
                    Position::new(line, column),
                    Position::new(end_line, end_column),
                )
            }),
            range_length: None,
            text: text.into(),
        }
    }

    #[test]
    fn every_character_round_trips() {
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            for (at, character) in TEXT.char_indices() {
                // 改行の `\r` の後ろには、カーソルを置けない。
                if character == '\n' && TEXT[..at].ends_with('\r') {
                    continue;
                }
                let position = encoding.position(TEXT.as_bytes(), at);
                assert_eq!(encoding.offset(TEXT, position), at, "{encoding:?} {at}");
            }
        }
    }

    #[test]
    fn many_positions_are_the_same_as_one_by_one() {
        let source = [TEXT.as_bytes(), b"\xe9 \n\xff"].concat();
        let ends = TEXT.char_indices().map(|(at, _)| at);
        let ends: Vec<usize> = ends.chain(TEXT.len()..=source.len() + 1).collect();
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            let offsets = ends.iter().rev().map(|at| u32::try_from(*at).unwrap());
            let positions = Positions::new(encoding, &source, offsets.collect());
            for pair in ends.windows(2) {
                let range = TextRange::at(pair[0], pair[1] - pair[0]);
                assert_eq!(positions.range(range), encoding.range(&source, range));
            }
        }
    }

    /// UTF-16 の相手は、絵文字の途中も範囲の端にできる。UTF-16 の並びで同じ編集をした結果と比べる。
    #[test]
    fn halves_of_characters_are_edited() {
        let line = "a😀😀あ";
        let units: Vec<u16> = line.encode_utf16().collect();
        for (start, end) in (0..=units.len()).flat_map(|end| (0..=end).map(move |at| (at, end))) {
            for new in ["", "b", "😀"] {
                let mut expected = units.clone();
                expected.splice(start..end, new.encode_utf16());
                let mut text = format!("\n{line}\nc");
                let [from, to] = [start, end].map(|column| u32::try_from(column).unwrap());
                Encoding::Utf16.apply(&mut text, &change(Some([1, from, 1, to]), new));
                let expected = format!("\n{}\nc", String::from_utf16_lossy(&expected));
                assert_eq!(text, expected, "{start}..{end} {new}");
            }
        }
    }

    #[test]
    fn lines_are_found_in_long_texts() {
        let text = "ab\n".repeat(2000);
        for line in 0..=2000 {
            assert_eq!(line_start(text.as_bytes(), line), Some(line * 3));
        }
        assert_eq!(line_start(text.as_bytes(), 2001), None);
        assert_eq!(line_start(b"", 1), None);
    }

    #[test]
    fn columns_are_counted_in_the_chosen_unit() {
        let at = TEXT.find(" = 1").unwrap();
        let position = |encoding: Encoding| encoding.position(TEXT.as_bytes(), at);
        assert_eq!(position(Encoding::Utf8), Position::new(1, 9));
        assert_eq!(position(Encoding::Utf16), Position::new(1, 5));
    }

    #[test]
    fn positions_outside_the_text_are_clamped() {
        let offset = |line, column| Encoding::Utf16.offset(TEXT, Position::new(line, column));
        // `\r` の手前。
        assert_eq!(offset(0, 99), "query".len());
        // サロゲートペアの途中は、その文字の先頭。
        assert_eq!(offset(1, 4), TEXT.find('😀').unwrap());
        assert_eq!(offset(2, 5), TEXT.find('終').unwrap() - 1);
        assert_eq!(offset(99, 0), TEXT.len());
        // UTF-8 の文字の途中。
        let middle = Encoding::Utf8.offset(TEXT, Position::new(1, 3));
        assert_eq!(middle, TEXT.find('あ').unwrap());
    }

    /// 改行の一部でない `\r` は、行の中の文字。後ろにも置ける。
    #[test]
    fn carriage_returns_without_a_newline_are_characters() {
        for text in ["a\r", "a\r\rb", "a\r\r\nb"] {
            let end = text.find("\r\n").unwrap_or(text.len());
            for at in 0..=end {
                let position = Encoding::Utf16.position(text.as_bytes(), at);
                assert_eq!(Encoding::Utf16.offset(text, position), at, "{text:?} {at}");
            }
        }
    }

    #[test]
    fn sources_that_are_not_utf8_have_positions() {
        assert_eq!(
            Encoding::Utf16.position(b"a\n\xe9b", 3),
            Position::new(1, 1)
        );
        assert_eq!(Encoding::Utf16.position(b"a", 9), Position::new(0, 1));
    }

    #[test]
    fn changes_are_applied_in_the_chosen_unit() {
        let mut text = TEXT.to_owned();
        Encoding::Utf16.apply(&mut text, &change(Some([1, 3, 1, 5]), "b"));
        assert_eq!(text, "query\r\n$aあb = 1;\n\n終");
        Encoding::Utf8.apply(&mut text, &change(Some([1, 2, 1, 5]), ""));
        assert_eq!(text, "query\r\n$ab = 1;\n\n終");
        Encoding::Utf16.apply(&mut text, &change(Some([0, 5, 2, 0]), " "));
        assert_eq!(text, "query \n終");
        // 終わりが始まりより前にある、壊れた範囲。
        Encoding::Utf16.apply(&mut text, &change(Some([0, 5, 0, 1]), "!"));
        assert_eq!(text, "query! \n終");
        Encoding::Utf16.apply(&mut text, &change(None, "全体"));
        assert_eq!(text, "全体");
    }

    #[test]
    fn utf8_is_chosen_only_when_accepted() {
        let choose = |accepted| Encoding::choose(&accepted);
        assert_eq!(choose(Value::Null), Encoding::Utf16);
        assert_eq!(choose(json!(["utf-32", "utf-16"])), Encoding::Utf16);
        assert_eq!(choose(json!(["utf-16", "utf-8"])), Encoding::Utf8);
    }
}
