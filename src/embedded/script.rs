//! JavaScript と TypeScript の字句を読み、GraphQL の書かれたテンプレートと文字列を見つける。
//!
//! 構文木は作らない。文字列・コメント・正規表現・JSX の文の中の記号に惑わされないために要ることだけを、
//! 前の字句と括弧の対応から決める。戻って読み直すことはなく、時間は長さに比例する。書きかけで決めかねる所は、
//! 行の終わりなどで立て直す。

use std::mem;

use foldhash::HashMap;

use super::Section;
use crate::text::TextRange;

/// `source` の `start` から後ろを読む。
pub fn scan(source: &str, has_jsx: bool, start: usize, found: &mut Vec<Section>) {
    let mut scanner = Scanner {
        source,
        bytes: source.as_bytes(),
        at: start,
        has_jsx,
        frames: Vec::new(),
        last: Last::Nothing,
        mark: Mark::None,
        not_regex_until: 0,
        closing: None,
        found,
    };
    if scanner.rest().starts_with(b"#!") {
        scanner.skip_line();
    }
    while scanner.at < scanner.bytes.len() {
        match scanner.frames.last() {
            Some(Frame::Template { .. }) => scanner.template(),
            Some(Frame::Tag(_)) => scanner.tag(),
            Some(Frame::Element(_)) => scanner.children(),
            _ => scanner.code(),
        }
    }
}

/// 対になる括弧をたどる深さの上限。書きかけのコードを立て直すためのもので、正しいコードには関わらない。
const LOOK_BACK: usize = 64;

/// 型引数の長さの上限。`a < b` を型引数と疑って、先まで読み続けない。
const TYPE_ARGUMENTS: usize = 4096;

/// 開いている括弧など。
enum Frame {
    /// `is_condition` は、`if (…)` のように、閉じた後に文が続くもの。
    Paren {
        is_condition: bool,
    },
    Bracket,
    /// `is_block` でないものは、オブジェクト。
    Brace {
        is_block: bool,
    },
    Template {
        start: usize,
        /// GraphQL なら、これまでの `${…}`。
        holes: Option<Vec<TextRange>>,
    },
    /// `${`。値は始まり。
    Hole(usize),
    /// JSX の開くタグ。値は名前。`<>` なら空。
    Tag(TextRange),
    /// JSX の、開くタグと閉じるタグの間。
    Element(TextRange),
    /// JSX の中の `{…}`。
    Container,
}

/// 前の字句。次の `/` が正規表現か割り算か、`<` がタグか比較か、`{` が文の並びかオブジェクトかを決める。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Last {
    /// 文の始まり。
    Nothing,
    /// 値の終わり。
    Operand,
    /// 値の前に書くもの。
    Operator,
    /// `+`。
    Plus,
    /// `=>`・`else`・`do`。
    BeforeBlock,
    /// `.`。次の単語は、キーワードでない。
    Dot,
    /// `if`・`for`・`while`・`with`。
    Condition,
}

/// 次のテンプレートか文字列が、GraphQL である印。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mark {
    #[default]
    None,
    /// `gql` か `graphql`。
    Word { is_member: bool },
    /// `gql.`。
    Dot,
    /// `gql.name`。
    Member,
    /// `gql(`。
    Call,
    /// `/* GraphQL */`。
    Comment,
}

struct Scanner<'a> {
    source: &'a str,
    bytes: &'a [u8],
    at: usize,
    has_jsx: bool,
    frames: Vec<Frame>,
    last: Last,
    mark: Mark,
    /// この位置まで、閉じる `/` がないと分かっている。
    not_regex_until: usize,
    /// 閉じるタグの名前と、その最後の位置。要るときに作る。
    closing: Option<HashMap<&'a str, usize>>,
    found: &'a mut Vec<Section>,
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || !byte.is_ascii()
}

/// JSX の名前に使える文字。
fn is_tag_name(byte: u8) -> bool {
    is_word(byte) || matches!(byte, b'.' | b':' | b'-')
}

impl<'a> Scanner<'a> {
    fn rest(&self) -> &'a [u8] {
        self.bytes.get(self.at..).unwrap_or_default()
    }

    fn peek(&self, ahead: usize) -> Option<u8> {
        self.bytes.get(self.at + ahead).copied()
    }

    /// 終わりを越えない。
    fn skip(&mut self, count: usize) {
        self.at = (self.at + count).min(self.bytes.len());
    }

    fn skip_while(&mut self, matches: impl Fn(u8) -> bool) {
        while self.peek(0).is_some_and(&matches) {
            self.at += 1;
        }
    }

    fn skip_line(&mut self) {
        self.skip_while(|byte| byte != b'\n' && byte != b'\r');
    }

    fn word(&mut self, matches: impl Fn(u8) -> bool) -> TextRange {
        let start = self.at;
        self.skip_while(matches);
        TextRange::at(start, self.at - start)
    }

    /// 空白かコメントなら読み飛ばす。コメントなら、その範囲を返す。
    fn trivia(&mut self) -> Option<Option<TextRange>> {
        let start = self.at;
        match self.rest() {
            [byte, ..] if byte.is_ascii_whitespace() => {
                self.skip_while(|byte| byte.is_ascii_whitespace());
                return Some(None);
            }
            [b'/', b'/', ..] => self.skip_line(),
            [b'/', b'*', ..] => {
                self.at += 2;
                while !self.rest().is_empty() && !self.rest().starts_with(b"*/") {
                    self.at += 1;
                }
                self.skip(2);
            }
            _ => return None,
        }
        Some(Some(TextRange::at(start, self.at - start)))
    }

    /// 空白とコメントの後の文字。
    fn next_character(&mut self) -> Option<u8> {
        let before = self.at;
        while self.trivia().is_some() {}
        let next = self.peek(0);
        self.at = before;
        next
    }

    // 式と文。

    fn code(&mut self) {
        if let Some(comment) = self.trivia() {
            if comment.is_some_and(|comment| self.is_mark(comment)) && self.mark == Mark::None {
                self.mark = Mark::Comment;
            }
            return;
        }
        let mark = mem::take(&mut self.mark);
        let Some(byte) = self.peek(0) else {
            return;
        };
        let next = self.peek(1);
        match byte {
            b'0'..=b'9' => self.number(),
            _ if is_word(byte) => self.name(mark),
            b'"' | b'\'' => self.string(byte, mark),
            b'`' => self.open_template(mark),
            b'/' => self.slash(),
            b'<' => self.less_than(mark),
            b'.' if self.rest().starts_with(b"...") => self.operator(3),
            b'.' if next.is_some_and(|next| next.is_ascii_digit()) => self.number(),
            b'.' => {
                self.at += 1;
                self.last = Last::Dot;
                if matches!(mark, Mark::Word { .. }) {
                    self.mark = Mark::Dot;
                }
            }
            b'(' => {
                self.frames.push(Frame::Paren {
                    is_condition: self.last == Last::Condition,
                });
                self.operator(1);
                if mark == (Mark::Word { is_member: false }) {
                    self.mark = Mark::Call;
                }
            }
            b'[' => {
                self.frames.push(Frame::Bracket);
                self.operator(1);
            }
            b'{' => {
                let is_block = !matches!(self.last, Last::Operator | Last::Plus | Last::Dot);
                self.frames.push(Frame::Brace { is_block });
                self.operator(1);
                if is_block {
                    self.last = Last::Nothing;
                }
            }
            b')' | b']' | b'}' => self.close(byte),
            b';' => {
                self.at += 1;
                self.last = Last::Nothing;
            }
            // `a++ / b` と `++a` のどちらでも、前と変わらない。
            b'+' | b'-' if next == Some(byte) => self.at += 2,
            b'+' => {
                self.operator(1);
                self.last = Last::Plus;
            }
            // `a!` は、値の終わりのまま。
            b'!' if self.last == Last::Operand && next != Some(b'=') => self.at += 1,
            b'=' if next == Some(b'>') => {
                self.at += 2;
                self.last = Last::BeforeBlock;
            }
            _ => self.operator(1),
        }
    }

    fn operator(&mut self, length: usize) {
        self.skip(length);
        self.last = Last::Operator;
    }

    /// 次に、値を書く所か。
    fn expects_operand(&self) -> bool {
        !matches!(self.last, Last::Operand | Last::Dot | Last::Condition)
    }

    fn is_mark(&self, comment: TextRange) -> bool {
        let text = comment.of(self.source);
        let text = text
            .strip_prefix("/*")
            .and_then(|text| text.strip_suffix("*/"));
        text.is_some_and(|text| text.trim().eq_ignore_ascii_case("graphql"))
    }

    fn number(&mut self) {
        self.skip_while(|byte| is_word(byte) || byte == b'.');
        self.last = Last::Operand;
    }

    fn name(&mut self, mark: Mark) {
        let word = self.word(is_word).of(self.source);
        let is_member = self.last == Last::Dot;
        if matches!(word, "gql" | "graphql") {
            self.mark = Mark::Word { is_member };
        } else if mark == Mark::Dot {
            self.mark = Mark::Member;
        }
        self.last = match word {
            _ if is_member => Last::Operand,
            "if" | "for" | "while" | "with" => Last::Condition,
            // `for await (…)`。
            "await" if self.last == Last::Condition => Last::Condition,
            "else" | "do" => Last::BeforeBlock,
            "await" | "case" | "default" | "delete" | "extends" | "in" | "instanceof" | "new"
            | "return" | "throw" | "typeof" | "void" | "yield" => Last::Operator,
            // `of` という名前の関数もある。
            "of" if self.last == Last::Operand => Last::Operator,
            _ => Last::Operand,
        };
    }

    /// 閉じていない文字列は、行の終わりまで。
    fn string(&mut self, quote: u8, mark: Mark) {
        self.at += 1;
        let start = self.at;
        self.last = Last::Operand;
        let mut has_escape = false;
        while let Some(byte) = self.peek(0) {
            match byte {
                b'\\' => {
                    has_escape = true;
                    // `\` と改行で、次の行に続けられる。
                    let is_crlf = self.rest()[1..].starts_with(b"\r\n");
                    self.skip(if is_crlf { 3 } else { 2 });
                }
                b'\n' | b'\r' => return,
                _ if byte == quote => {
                    let range = TextRange::at(start, self.at - start);
                    self.at += 1;
                    // エスケープがあると、書かれた位置と中身がずれる。
                    if mark == Mark::Call && !has_escape && self.is_document(range) {
                        self.add(range, Vec::new(), false);
                    }
                    return;
                }
                _ => self.at += 1,
            }
        }
    }

    /// `gql("…")` に書かれた文字列が、パスなどでなく GraphQL か。
    fn is_document(&self, range: TextRange) -> bool {
        let text = range.of(self.source);
        let first = text.trim_start().bytes().next();
        let is_start = |byte: u8| byte.is_ascii_alphabetic() || matches!(byte, b'{' | b'"' | b'#');
        first.is_some_and(is_start) && text.contains('{')
    }

    fn slash(&mut self) {
        if !self.expects_operand() || self.at < self.not_regex_until {
            return self.operator(1);
        }
        let start = self.at;
        self.at += 1;
        let mut is_class = false;
        loop {
            match self.peek(0) {
                None | Some(b'\n' | b'\r') => {
                    // 正規表現でない。
                    self.not_regex_until = self.at;
                    self.at = start;
                    return self.operator(1);
                }
                Some(b'\\') if !matches!(self.peek(1), Some(b'\n' | b'\r')) => self.skip(2),
                Some(byte) => {
                    self.at += 1;
                    match byte {
                        b'[' => is_class = true,
                        b']' => is_class = false,
                        b'/' if !is_class => break,
                        _ => {}
                    }
                }
            }
        }
        self.skip_while(is_word);
        self.last = Last::Operand;
    }

    /// `)`・`]`・`}`。
    fn close(&mut self, byte: u8) {
        self.at += 1;
        let is_pair = |frame: &Frame| match frame {
            Frame::Paren { .. } => byte == b')',
            Frame::Bracket => byte == b']',
            Frame::Brace { .. } | Frame::Hole(_) | Frame::Container => byte == b'}',
            Frame::Template { .. } | Frame::Tag(_) | Frame::Element(_) => false,
        };
        // `( }` のような書きかけでは、間の括弧を閉じたものとみなす。`)` は、`{` を越えて閉じない。
        let mut inner = self.frames.iter().enumerate().rev().take(LOOK_BACK);
        let open = inner.find(|(_, frame)| {
            is_pair(frame) || !matches!(frame, Frame::Paren { .. } | Frame::Bracket)
        });
        self.last = Last::Operand;
        let Some((open, _)) = open.filter(|(_, frame)| is_pair(frame)) else {
            return;
        };
        self.frames.truncate(open + 1);
        match self.frames.pop() {
            Some(Frame::Paren { is_condition: true } | Frame::Brace { is_block: true }) => {
                self.last = Last::Nothing;
            }
            Some(Frame::Hole(start)) => {
                let hole = TextRange::at(start, self.at - start);
                if let Some(Frame::Template {
                    holes: Some(holes), ..
                }) = self.frames.last_mut()
                {
                    holes.push(hole);
                }
            }
            _ => {}
        }
    }

    // テンプレート。

    fn open_template(&mut self, mark: Mark) {
        self.at += 1;
        let rest = self.source.get(self.at..).unwrap_or_default();
        let comment = rest.trim_start().strip_prefix("#graphql");
        let is_marked = mark == Mark::Comment
            || comment.is_some_and(|after| !after.bytes().next().is_some_and(is_word));
        let is_graphql = match mark {
            Mark::Word { .. } | Mark::Member | Mark::Call => true,
            Mark::None | Mark::Dot | Mark::Comment => is_marked && self.last != Last::Plus,
        };
        self.frames.push(Frame::Template {
            start: self.at,
            holes: is_graphql.then(Vec::new),
        });
    }

    /// 終わりまで閉じていないものは、どこまでが中身か分からないので、GraphQL としない。
    fn template(&mut self) {
        self.skip_while(|byte| !matches!(byte, b'\\' | b'`' | b'$'));
        match self.peek(0) {
            Some(b'\\') => self.skip(2),
            Some(b'$') if self.peek(1) == Some(b'{') => {
                self.frames.push(Frame::Hole(self.at));
                self.operator(2);
                self.mark = Mark::None;
            }
            Some(b'`') => {
                let end = self.at;
                self.at += 1;
                self.last = Last::Operand;
                if let Some(Frame::Template {
                    start,
                    holes: Some(holes),
                }) = self.frames.pop()
                {
                    self.add(TextRange::at(start, end - start), holes, true);
                }
            }
            _ => self.skip(1),
        }
    }

    fn add(&mut self, range: TextRange, holes: Vec<TextRange>, is_template: bool) {
        // 続きがつながれるなら、これだけでは文書にならない。
        if self.next_character() != Some(b'+') {
            self.found.push(Section {
                range,
                holes,
                is_template,
            });
        }
    }

    // 型引数と JSX。

    fn less_than(&mut self, mark: Mark) {
        if matches!(mark, Mark::Word { .. } | Mark::Member)
            && let Some(end) = self.type_arguments()
        {
            let start = mem::replace(&mut self.at, end);
            if matches!(self.next_character(), Some(b'`' | b'(')) {
                self.mark = mark;
                return;
            }
            self.at = start;
        }
        if !(self.has_jsx && self.expects_operand() && self.open_tag()) {
            self.operator(1);
        }
    }

    /// `<` から、対になる `>` の後ろまで。型引数に見えなければ `None`。
    fn type_arguments(&self) -> Option<usize> {
        let rest = self.rest();
        let rest = &rest[..rest.len().min(TYPE_ARGUMENTS)];
        let mut depth = 0_usize;
        let mut at = 0;
        while let Some(byte) = rest.get(at) {
            match byte {
                b'<' | b'(' | b'[' | b'{' => depth += 1,
                b'=' if rest.get(at + 1) == Some(&b'>') => at += 1,
                b'>' | b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return (*byte == b'>').then_some(self.at + at + 1);
                    }
                }
                b'"' | b'\'' => {
                    let inner = rest[at + 1..].iter();
                    at += 1 + inner.take_while(|inner| *inner != byte).count();
                }
                b';' if depth == 1 => return None,
                b'`' => return None,
                _ => {}
            }
            at += 1;
        }
        None
    }

    /// `<` が JSX のタグなら、名前まで読む。違えば、何も進めない。
    fn open_tag(&mut self) -> bool {
        let start = self.at;
        self.at += 1;
        if self.peek(0) == Some(b'>') {
            self.frames.push(Frame::Tag(TextRange::at(self.at, 0)));
            return true;
        }
        let name = self.word(is_tag_name);
        let text = name.of(self.source);
        let next = self.next_character();
        let after = self.source.get(self.at..).unwrap_or_default();
        // `<T,>(x: T)`・`<T extends A>(…)`・`<const T>(…)` は、型引数の宣言。
        let is_type = matches!(next, Some(b',' | b'='))
            || text == "const"
            || after.trim_start().starts_with("extends ");
        if is_type || text.bytes().next().is_none_or(|byte| byte.is_ascii_digit()) {
            self.at = start;
            return false;
        }
        self.frames.push(Frame::Tag(name));
        true
    }

    /// 開くタグの、名前の後ろ。属性に見えないものがあれば、タグではなかったとみなして、そこから式として読む。
    fn tag(&mut self) {
        if self.trivia().is_some() {
            return;
        }
        let Some(&Frame::Tag(name)) = self.frames.last() else {
            return;
        };
        match self.rest() {
            [b'/', b'>', ..] => {
                self.at += 2;
                self.frames.pop();
                self.last = Last::Operand;
            }
            [b'>', ..] => {
                self.at += 1;
                self.frames.pop();
                self.last = Last::Operator;
                // 閉じるタグがなければ、`<T>(x: T) => T` のような型か、書きかけ。
                if self.is_closed_later(name) {
                    self.frames.push(Frame::Element(name));
                }
            }
            [b'{', ..] => {
                self.frames.push(Frame::Container);
                self.operator(1);
            }
            [quote @ (b'"' | b'\''), rest @ ..] => {
                // エスケープはなく、複数の行に書ける。
                match rest.iter().position(|byte| byte == quote) {
                    Some(length) => self.at += length + 2,
                    None => self.leave_tag(),
                }
            }
            [b'=', ..] => {
                self.at += 1;
                while self.trivia().is_some() {}
                if self.peek(0) == Some(b'<') && !self.open_tag() {
                    self.leave_tag();
                }
            }
            // `<Select<Item> …>`。
            [b'<', ..] => match self.type_arguments() {
                Some(end) => self.at = end,
                None => self.leave_tag(),
            },
            [byte, ..] if is_tag_name(*byte) => self.skip_while(is_tag_name),
            _ => self.leave_tag(),
        }
    }

    fn leave_tag(&mut self) {
        self.frames.pop();
        self.last = Last::Operator;
    }

    fn is_closed_later(&mut self, name: TextRange) -> bool {
        let source = self.source;
        let closing = self.closing.get_or_insert_with(|| {
            let tags = source.match_indices("</");
            let tags = tags.map(|(at, _)| (closing_name(&source[at + 2..]), at));
            // 同じ名前なら、後のものが残る。
            tags.collect()
        });
        let last = closing.get(name.of(source));
        last.is_some_and(|last| *last >= self.at)
    }

    /// JSX の文。引用符や `//` に意味はない。
    fn children(&mut self) {
        self.skip_while(|byte| byte != b'<' && byte != b'{');
        match self.rest() {
            [b'{', ..] => {
                self.frames.push(Frame::Container);
                self.operator(1);
            }
            [b'<', b'/', ..] => {
                self.at += 2;
                let name = closing_name(&self.source[self.at..]);
                self.skip_while(|byte| byte != b'>');
                self.skip(1);
                let source = self.source;
                let inner = self.frames.iter().enumerate().rev().take(LOOK_BACK);
                let mut elements = inner.map_while(|(at, frame)| match frame {
                    Frame::Element(name) => Some((at, name.of(source))),
                    _ => None,
                });
                // 閉じていない内側の要素は、一緒に閉じたものとみなす。
                if let Some((open, _)) = elements.find(|(_, open)| *open == name) {
                    self.frames.truncate(open);
                    self.last = Last::Operand;
                }
            }
            [b'<', ..] if !self.open_tag() => self.at += 1,
            _ => {}
        }
    }
}

/// `</` の後ろの名前。`</>` なら空。
fn closing_name(after: &str) -> &str {
    let after = after.trim_start();
    let end = after.bytes().position(|byte| !is_tag_name(byte));
    &after[..end.unwrap_or(after.len())]
}
