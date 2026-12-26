//! 字句解析。ソースのどこでも止まらず、読めない所は [`Kind::Invalid`] にする。

use super::{ErrorKind, SyntaxError};
use crate::embedded::Section;
use crate::text::TextRange;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bang,
    Dollar,
    Amp,
    ParenL,
    ParenR,
    Spread,
    Colon,
    Equals,
    At,
    BracketL,
    BracketR,
    BraceL,
    Pipe,
    BraceR,
    Name,
    Int,
    Float,
    String,
    BlockString,
    /// `${…}`。`user${id}` のように、すぐ隣に書かれた名前や数を含む。
    Hole,
    /// 使えない文字。誤りは知らせ済み。
    Invalid,
    /// 終わり。
    Eof,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub range: TextRange,
}

/// 字句と、その間のコメント。
#[derive(Debug, Default)]
pub struct Lexed {
    /// 最後は必ず [`Kind::Eof`]。
    pub tokens: Vec<Token>,
    /// `#` から行末まで。
    pub comments: Vec<TextRange>,
    pub errors: Vec<SyntaxError>,
}

/// `source` の `section` の中の字句。位置は `source` の先頭から数える。
#[must_use]
pub fn lex(source: &str, section: &Section) -> Lexed {
    let end = (section.range.end as usize).min(source.len());
    let mut lexer = Lexer {
        bytes: &source.as_bytes()[..end],
        source,
        at: (section.range.start as usize).min(end),
        holes: &section.holes,
        is_template: section.is_template,
        depth: 0,
        lexed: Lexed::default(),
    };
    lexer.run();
    lexer.lexed
}

struct Lexer<'a> {
    source: &'a str,
    /// 範囲の終わりまで。
    bytes: &'a [u8],
    at: usize,
    /// まだ読んでいない `${…}`。
    holes: &'a [TextRange],
    is_template: bool,
    /// 開いている括弧の数。
    depth: usize,
    lexed: Lexed,
}

fn is_name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

impl Lexer<'_> {
    fn peek(&self, ahead: usize) -> Option<u8> {
        self.bytes.get(self.at + ahead).copied()
    }

    fn error(&mut self, start: usize, kind: ErrorKind) {
        let range = TextRange::at(start, self.at - start);
        self.lexed.errors.push(SyntaxError { range, kind });
    }

    fn run(&mut self) {
        while let Some(byte) = self.peek(0) {
            let start = self.at;
            if self.skip_hole() {
                self.join(start);
                continue;
            }
            match byte {
                b'(' | b'[' | b'{' => self.depth += 1,
                b')' | b']' | b'}' => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
            let punctuator = match byte {
                b' ' | b'\t' | b'\n' | b'\r' | b',' => {
                    self.at += 1;
                    continue;
                }
                b'#' => {
                    self.comment();
                    let comment = TextRange::at(start, self.at - start);
                    self.lexed.comments.push(comment);
                    continue;
                }
                b'!' => Kind::Bang,
                b'$' => Kind::Dollar,
                b'&' => Kind::Amp,
                b'(' => Kind::ParenL,
                b')' => Kind::ParenR,
                b':' => Kind::Colon,
                b'=' => Kind::Equals,
                b'@' => Kind::At,
                b'[' => Kind::BracketL,
                b']' => Kind::BracketR,
                b'{' => Kind::BraceL,
                b'|' => Kind::Pipe,
                b'}' => Kind::BraceR,
                _ => {
                    let kind = self.long(byte, start);
                    if matches!(kind, Some(Kind::Name | Kind::Int | Kind::Float))
                        && self.skip_hole()
                    {
                        self.join(start);
                    } else if let Some(kind) = kind {
                        self.push(kind, start);
                    }
                    continue;
                }
            };
            self.at += 1;
            self.push(punctuator, start);
        }
        self.push(Kind::Eof, self.at);
    }

    fn push(&mut self, kind: Kind, start: usize) {
        let range = TextRange::at(start, self.at - start);
        self.lexed.tokens.push(Token { kind, range });
    }

    fn skip_while(&mut self, matches: impl Fn(u8) -> bool) {
        while self.peek(0).is_some_and(&matches) {
            self.at += 1;
        }
    }

    // テンプレート。

    /// `${…}` の始まりにいれば、読み飛ばす。
    fn skip_hole(&mut self) -> bool {
        while let [hole, rest @ ..] = self.holes {
            let start = hole.start as usize;
            if start > self.at {
                return false;
            }
            self.holes = rest;
            if start == self.at {
                self.at = (hole.end as usize).min(self.bytes.len());
                return true;
            }
        }
        false
    }

    /// `start` から読んだ `${…}` を、すぐ後ろに続く文字と合わせて 1 つの字句にする。
    fn join(&mut self, start: usize) {
        loop {
            if self.skip_hole() {
                continue;
            }
            let before = self.at;
            self.skip_while(is_name);
            let word = &self.source[before..self.at];
            // 定義の並びの所では、`${Fragment}query` の `query` は、次の定義。
            if self.depth == 0 && super::parser::is_definition_keyword(word) {
                self.at = before;
            }
            if self.at == before {
                break;
            }
        }
        self.push(Kind::Hole, start);
    }

    /// `#` から行末まで。
    fn comment(&mut self) {
        while let Some(byte) = self.peek(0) {
            if self.skip_hole() {
                continue;
            }
            match byte {
                b'\n' | b'\r' => return,
                b'\\' if self.is_template => match self.peek(1) {
                    Some(b'n' | b'r') => return,
                    _ => self.skip_pair(),
                },
                _ => self.at += 1,
            }
        }
    }

    /// `\` と、その次の文字。
    fn skip_pair(&mut self) {
        let next = self.source[self.at + 1..self.bytes.len()].chars().next();
        self.at += 1 + next.map_or(0, char::len_utf8);
    }

    /// 文字列の外の、JavaScript のエスケープ。空白か、記号の前の `\` だけなら `None`。
    fn template_escape(&mut self, start: usize) -> Option<Kind> {
        match self.peek(1) {
            Some(b'n' | b'r' | b't' | b'\n' | b'\r') => self.at += 2,
            // `\"a\"` は、`"a"` と同じ。
            Some(b'"') => {
                self.at += 2;
                while let Some(byte) = self.peek(0) {
                    if self.skip_hole() {
                        continue;
                    }
                    match byte {
                        b'\n' | b'\r' => break,
                        b'\\' => {
                            let is_end = self.peek(1) == Some(b'"');
                            self.skip_pair();
                            if is_end {
                                return Some(Kind::String);
                            }
                        }
                        _ => self.at += 1,
                    }
                }
                self.error(start, ErrorKind::UnterminatedString);
                return Some(Kind::String);
            }
            Some(next) if next.is_ascii_punctuation() && !matches!(next, b'\\' | b'`') => {
                self.at += 1;
            }
            _ => {
                self.skip_pair();
                self.error(start, ErrorKind::UnexpectedCharacter);
                return Some(Kind::Invalid);
            }
        }
        None
    }

    /// 2 文字以上になりうる字句。空白と同じものなら `None`。
    fn long(&mut self, byte: u8, start: usize) -> Option<Kind> {
        match byte {
            _ if is_name_start(byte) => {
                self.skip_while(is_name);
                Some(Kind::Name)
            }
            b'.' if self.bytes[start..].starts_with(b"...") => {
                self.at += 3;
                Some(Kind::Spread)
            }
            b'"' if self.bytes[start..].starts_with(b"\"\"\"") => Some(self.block_string(start)),
            b'"' => Some(self.string(start)),
            b'-' | b'0'..=b'9' => Some(self.number(start)),
            b'\\' if self.is_template => self.template_escape(start),
            _ if self.bytes[start..].starts_with("\u{feff}".as_bytes()) => {
                self.at += '\u{feff}'.len_utf8();
                None
            }
            _ => {
                // バイナリのファイルでは、NUL や置き換え文字が何百万も続く。
                let rest = &self.source[start..];
                let character = rest.chars().next();
                let same = rest.len()
                    - rest
                        .trim_start_matches(|next| Some(next) == character)
                        .len();
                self.at = (start + same).min(self.bytes.len());
                self.error(start, ErrorKind::UnexpectedCharacter);
                Some(Kind::Invalid)
            }
        }
    }

    fn number(&mut self, start: usize) -> Kind {
        let digits = |lexer: &mut Self| {
            let before = lexer.at;
            lexer.skip_while(|byte| byte.is_ascii_digit());
            lexer.at > before
        };
        let mut is_valid = true;
        let mut kind = Kind::Int;
        if self.peek(0) == Some(b'-') {
            self.at += 1;
        }
        let first = self.at;
        is_valid &= digits(self);
        // `0` で始まる 2 桁以上の数は書けない。
        is_valid &= self.at - first <= 1 || self.bytes[first] != b'0';
        if self.peek(0) == Some(b'.') && !self.bytes[self.at..].starts_with(b"...") {
            self.at += 1;
            kind = Kind::Float;
            is_valid &= digits(self);
        }
        if matches!(self.peek(0), Some(b'e' | b'E')) {
            self.at += 1;
            kind = Kind::Float;
            if matches!(self.peek(0), Some(b'+' | b'-')) {
                self.at += 1;
            }
            is_valid &= digits(self);
        }
        // 数のすぐ後に、名前や `.` は書けない。
        if self.peek(0).is_some_and(is_name_start)
            || (self.peek(0) == Some(b'.') && !self.bytes[self.at..].starts_with(b"..."))
        {
            self.skip_while(|byte| is_name(byte) || byte == b'.');
            is_valid = false;
        }
        // `-${n}` の続きは分からない。
        let is_at_hole = self
            .holes
            .first()
            .is_some_and(|hole| hole.start as usize == self.at);
        if !is_valid && !is_at_hole {
            self.error(start, ErrorKind::InvalidNumber);
        }
        kind
    }

    fn string(&mut self, start: usize) -> Kind {
        self.at += 1;
        let mut raw_end = None;
        loop {
            if self.skip_hole() {
                continue;
            }
            match self.peek(0) {
                None | Some(b'\n' | b'\r') => {
                    // `\` をそのまま渡すものには、`"a\\"` で閉じている。
                    if let Some(end) = raw_end {
                        self.at = end;
                        return Kind::String;
                    }
                    self.error(start, ErrorKind::UnterminatedString);
                    return Kind::String;
                }
                Some(b'"') => {
                    self.at += 1;
                    return Kind::String;
                }
                Some(b'\\') if self.is_template => {
                    // `\\"` が `\"` に、`\\n` が `\n` になる。1 つの `\` は、置き換える前と後のどちらで
                    // 読まれるか分からないので、誤りにしない。
                    let is_backslash = self.peek(1) == Some(b'\\');
                    self.skip_pair();
                    if is_backslash && self.peek(0) == Some(b'"') {
                        self.at += 1;
                        raw_end.get_or_insert(self.at);
                    } else if is_backslash && self.peek(0) == Some(b'\\') {
                        self.skip_pair();
                    }
                }
                Some(b'\\') => self.escape(),
                Some(_) => self.at += 1,
            }
        }
    }

    fn escape(&mut self) {
        let start = self.at;
        self.at += 1;
        let is_valid = match self.peek(0) {
            Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {
                self.at += 1;
                true
            }
            Some(b'u') => {
                self.at += 1;
                self.unicode_escape()
            }
            _ => false,
        };
        if !is_valid {
            self.error(start, ErrorKind::InvalidEscape);
        }
    }

    /// `\u` の後ろ。
    fn unicode_escape(&mut self) -> bool {
        let is_braced = self.peek(0) == Some(b'{');
        if is_braced {
            self.at += 1;
        }
        let start = self.at;
        let limit = if is_braced { usize::MAX } else { 4 };
        while self.at - start < limit && self.peek(0).is_some_and(|byte| byte.is_ascii_hexdigit()) {
            self.at += 1;
        }
        let digits = &self.source[start..self.at];
        let code = u32::from_str_radix(digits, 16).ok();
        if is_braced {
            let is_closed = self.peek(0) == Some(b'}');
            if is_closed {
                self.at += 1;
            }
            return is_closed && code.is_some_and(|code| char::from_u32(code).is_some());
        }
        if digits.len() < 4 {
            return false;
        }
        match code {
            // 上位のサロゲートの後には、下位のものが要る。
            Some(0xd800..=0xdbff) => {
                let next = self.bytes.get(self.at..self.at + 6);
                let low = next
                    .filter(|next| next.starts_with(b"\\u"))
                    .and_then(|next| str::from_utf8(&next[2..]).ok())
                    .and_then(|digits| u32::from_str_radix(digits, 16).ok());
                let is_pair = matches!(low, Some(0xdc00..=0xdfff));
                if is_pair {
                    self.at += 6;
                }
                is_pair
            }
            Some(0xdc00..=0xdfff) | None => false,
            Some(_) => true,
        }
    }

    fn block_string(&mut self, start: usize) -> Kind {
        self.at += 3;
        loop {
            if self.skip_hole() {
                continue;
            }
            let rest = &self.bytes[self.at..];
            if rest.is_empty() {
                self.error(start, ErrorKind::UnterminatedString);
                return Kind::BlockString;
            }
            if rest.starts_with(b"\\\"\"\"") {
                self.at += 4;
            } else if rest.starts_with(b"\"\"\"") {
                self.at += 3;
                return Kind::BlockString;
            } else {
                self.at += 1;
                // 長い説明が多い。`${…}` の始まりは、飛び越えない。
                let end = self.holes.first().map(|hole| hole.start as usize);
                let rest = &self.bytes[self.at..end.unwrap_or(self.bytes.len()).max(self.at)];
                let plain = rest.iter().position(|byte| matches!(byte, b'"' | b'\\'));
                self.at += plain.unwrap_or(rest.len());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(source: &str) -> (Vec<Kind>, Vec<ErrorKind>) {
        let lexed = lex(source, &Section::whole(source));
        (
            lexed.tokens.iter().map(|token| token.kind).collect(),
            lexed.errors.into_iter().map(|error| error.kind).collect(),
        )
    }

    #[test]
    fn numbers_are_checked() {
        for source in ["0", "-1", "123", "1...a"] {
            let (kinds, errors) = kinds(source);
            assert_eq!((kinds[0], errors.len()), (Kind::Int, 0), "{source}");
        }
        for source in ["0.5", "-1.0e10", "1E-2", "4.123"] {
            let (kinds, errors) = kinds(source);
            assert_eq!((kinds[0], errors.len()), (Kind::Float, 0), "{source}");
        }
        for source in ["00", "-", "1.", "1.e1", "1e", "1a", "1.2.3", "0xF", "01.2"] {
            assert_eq!(kinds(source).1, [ErrorKind::InvalidNumber], "{source}");
        }
    }

    #[test]
    fn strings_are_checked() {
        let valid = [
            r#""""#,
            r#""a\"b""#,
            r#""\u00e9\u{1F600}\uD83D\uDE00""#,
            "\"\"\"a \\\"\"\" \n b\"\"\"",
            "\"あ\"",
        ];
        for source in valid {
            let (kinds, errors) = kinds(source);
            assert_eq!((kinds.len(), errors.len()), (2, 0), "{source}");
        }
        for source in ["\"a", "\"a\n\"\"", "\"\"\"a", "\"\"\"a\"\""] {
            assert_eq!(kinds(source).1[0], ErrorKind::UnterminatedString);
        }
        for source in [
            r#""\x""#,
            r#""\u12""#,
            r#""\uD83D""#,
            r#""\uDE00""#,
            r#""\u{110000}""#,
        ] {
            assert_eq!(kinds(source).1, [ErrorKind::InvalidEscape], "{source}");
        }
    }

    #[test]
    fn other_characters_do_not_stop_the_lexer() {
        let (kinds, errors) = kinds("\u{feff}a あ? . b #c\n");
        let expected = [
            Kind::Name,
            Kind::Invalid,
            Kind::Invalid,
            Kind::Invalid,
            Kind::Name,
            Kind::Eof,
        ];
        assert_eq!(kinds, expected);
        assert_eq!(errors, [ErrorKind::UnexpectedCharacter; 3]);
    }

    #[test]
    fn only_the_section_is_read() {
        let section = Section {
            range: TextRange::new(2, 5),
            ..Section::default()
        };
        let lexed = lex("a b c d", &section);
        assert_eq!(lexed.tokens.len(), 3);
        assert_eq!(lexed.tokens[0].range, TextRange::new(2, 3));
        assert_eq!(lexed.tokens[2].range, TextRange::new(5, 5));
    }
}
