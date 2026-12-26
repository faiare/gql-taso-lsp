//! 再帰下降の構文解析。
//!
//! 正しい文書は、書き方によらず文法のとおりに読む。誤りがあったときだけ、もう一度、行の始まりにある
//! `type` や `query` を定義の始まりとみなして読み直す。閉じ忘れた `{` が、後ろの定義まで飲み込まない。
//!
//! `${…}`（[`Kind::Hole`]）の所には、要るものが書かれているとみなす。すぐ隣で足りないものも、その中にあるかも
//! しれないので、誤りにしない。

use foldhash::HashSet;

use super::ast::*;
use super::lexer::{Kind, Lexed, Token, lex};
use super::{ErrorKind, Expected, MAX_DEPTH, SyntaxError};
use crate::embedded::Section;
use crate::text::TextRange;

pub struct Parsed {
    pub definitions: Vec<Definition>,
    pub comments: Vec<TextRange>,
    pub errors: Vec<SyntaxError>,
}

pub fn parse(source: &str, section: &Section) -> Parsed {
    let Lexed {
        tokens,
        comments,
        errors: lexical,
    } = lex(source, section);
    let read = |by_layout| {
        let mut parser = Parser {
            source,
            tokens: &tokens,
            at: 0,
            limit: tokens.len() - 1,
            by_layout,
            depth: 0,
            errors: Vec::new(),
        };
        let definitions = parser.document();
        (definitions, parser.errors)
    };
    let (mut definitions, mut errors) = read(false);
    if !errors.is_empty() {
        (definitions, errors) = read(true);
    }
    // 読めない字句の所では、文法の誤りを重ねて知らせない。
    let known: HashSet<TextRange> = lexical.iter().map(|error| error.range).collect();
    errors.retain(|error| !known.contains(&error.range));
    errors.extend(lexical);
    errors.sort_by_key(|error| error.range.start);
    Parsed {
        definitions,
        comments,
        errors,
    }
}

struct Parser<'a> {
    source: &'a str,
    /// 最後は [`Kind::Eof`]。
    tokens: &'a [Token],
    at: usize,
    /// いまの定義の終わりとみなす字句。ここから先は、終わりに見せる。
    limit: usize,
    /// 行の始まりの単語で、定義を区切るか。
    by_layout: bool,
    depth: usize,
    errors: Vec<SyntaxError>,
}

pub(super) fn is_definition_keyword(word: &str) -> bool {
    matches!(word, "fragment" | "schema" | "directive" | "extend")
        || OperationKind::of(word).is_some()
        || TypeKind::of(word).is_some()
}

/// 行の始まりにある字句の、字下げの幅。
fn indent(source: &str, token: &Token) -> Option<usize> {
    // 改行のない大きなファイルもあるので、行の始まりまでは戻らない。
    let before = &source[..token.range.start as usize];
    let line =
        before.trim_end_matches(|character: char| character != '\n' && character.is_whitespace());
    (line.is_empty() || line.ends_with('\n')).then_some(before.len() - line.len())
}

/// 行の始まりにあって、定義の始まりに見える字句の、番号と字下げの幅。
fn line_starts(source: &str, tokens: &[Token]) -> Vec<(usize, usize)> {
    let is_keyword = |token: &Token| is_definition_keyword(token.range.of(source));
    let is_followed = |after: &[Token]| {
        let next = after.first().map(|token| token.kind);
        matches!(next, Some(Kind::Name | Kind::At | Kind::BraceL))
    };
    let starts = (0..tokens.len()).filter_map(|at| {
        let is_start = match &tokens[at..] {
            [token, after @ ..] if token.kind == Kind::Name => {
                is_keyword(token) && is_followed(after)
            }
            [token, keyword, after @ ..]
                if matches!(token.kind, Kind::String | Kind::BlockString) =>
            {
                is_keyword(keyword) && is_followed(after)
            }
            _ => false,
        };
        let indent = is_start.then(|| indent(source, &tokens[at]))??;
        Some((at, indent))
    });
    starts.collect()
}

impl Parser<'_> {
    // 字句。

    fn kind(&self) -> Kind {
        self.kind_after(0)
    }

    fn kind_after(&self, ahead: usize) -> Kind {
        if self.at + ahead < self.limit {
            self.tokens[self.at + ahead].kind
        } else {
            Kind::Eof
        }
    }

    fn range(&self) -> TextRange {
        self.tokens[self.at].range
    }

    fn word(&self) -> &str {
        if self.kind() == Kind::Name {
            self.range().of(self.source)
        } else {
            ""
        }
    }

    fn is_string(&self) -> bool {
        matches!(self.kind(), Kind::String | Kind::BlockString)
    }

    fn bump(&mut self) -> TextRange {
        let range = self.range();
        if self.at < self.limit {
            self.at += 1;
        }
        range
    }

    fn eat(&mut self, kind: Kind) -> Option<TextRange> {
        (self.kind() == kind).then(|| self.bump())
    }

    fn eat_word(&mut self, word: &str) -> Option<TextRange> {
        (self.word() == word).then(|| self.bump())
    }

    // `${…}`。

    fn skip_holes(&mut self) {
        while self.eat(Kind::Hole).is_some() {}
    }

    /// `user ${args} { id }` のように、同じ行に書かれて、後ろに続きのある `${…}` を読み飛ばす。
    ///
    /// `next` は、続きの始まり。
    fn skip_inner_holes(&mut self, next: &[Kind]) {
        let mut ahead = 0;
        while self.kind_after(ahead) == Kind::Hole && self.follows_on_the_line(ahead) {
            ahead += 1;
        }
        if ahead > 0 && next.contains(&self.kind_after(ahead)) {
            self.skip_holes();
        }
    }

    /// `ahead` 個先の字句が、その前の字句と同じ行にあるか。
    fn follows_on_the_line(&self, ahead: usize) -> bool {
        let at = self.at + ahead;
        let Some(before) = at
            .checked_sub(1)
            .map(|before| self.tokens[before].range.end)
        else {
            return false;
        };
        let between = TextRange::new(before, self.tokens[at].range.start);
        !between.of(self.source).contains('\n')
    }

    /// いまの字句か前の字句が、`${…}` か。
    fn is_near_hole(&self) -> bool {
        let before = self.at.saturating_sub(1);
        let mut near = self.tokens[before..=self.at].iter();
        near.any(|token| token.kind == Kind::Hole)
    }

    /// 並びの中の、`${…}` と、それに続く引数や値。残すものはない。
    fn skip_unknown_item(&mut self) {
        self.bump();
        loop {
            match self.kind() {
                Kind::ParenL | Kind::BraceL => self.skip_group(),
                Kind::Colon | Kind::Equals => {
                    self.bump();
                    match self.kind() {
                        Kind::BraceL | Kind::BracketL => self.skip_group(),
                        Kind::BraceR | Kind::BracketR | Kind::ParenR => {}
                        Kind::Dollar => {
                            self.variable();
                        }
                        _ => {
                            self.bump();
                        }
                    }
                    self.eat(Kind::Bang);
                }
                Kind::At => {
                    self.directives(false);
                }
                _ => return,
            }
        }
    }

    /// 読み終えた最後の字句の終わりまでの範囲。
    fn since(&self, start: TextRange) -> TextRange {
        let last = self.at.checked_sub(1).map(|at| self.tokens[at].range.end);
        TextRange::new(start.start, last.unwrap_or(0).max(start.end))
    }

    // 誤り。

    fn error(&mut self, range: TextRange, kind: ErrorKind) {
        // 同じ所で続けて困っても、知らせるのは初めの 1 つ。
        if self.errors.last().is_none_or(|last| last.range != range) {
            self.errors.push(SyntaxError { range, kind });
        }
    }

    /// いまの字句に、`expected` がない。
    fn expected(&mut self, expected: Expected) {
        if !self.is_near_hole() {
            self.error(self.range(), ErrorKind::Expected(expected));
        }
    }

    fn expect(&mut self, kind: Kind, written: &'static str) -> Option<TextRange> {
        self.skip_holes();
        let found = self.eat(kind);
        if found.is_none() {
            self.expected(Expected::Token(written));
        }
        found
    }

    fn name(&mut self) -> Option<Name> {
        if self.eat(Kind::Hole).is_some() {
            return None;
        }
        let range = self.eat(Kind::Name);
        if range.is_none() {
            self.expected(Expected::Name);
        }
        range.map(|range| Name { range })
    }

    /// 1 段深い所を読む。深すぎれば、対になる括弧まで読み飛ばす。
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if self.depth == MAX_DEPTH {
            self.error(self.range(), ErrorKind::TooDeep);
            self.skip_group();
            return None;
        }
        self.depth += 1;
        let read = read(self);
        self.depth -= 1;
        Some(read)
    }

    /// 開いた括弧から、閉じた所まで。
    fn skip_group(&mut self) {
        let mut depth = 0_usize;
        loop {
            match self.kind() {
                Kind::Eof => return,
                Kind::BraceL | Kind::ParenL | Kind::BracketL => depth += 1,
                Kind::BraceR | Kind::ParenR | Kind::BracketR => depth = depth.saturating_sub(1),
                _ => {}
            }
            self.bump();
            if depth == 0 {
                return;
            }
        }
    }

    /// `start` 番目の字句から、いまの字句までに、`${…}` があるか。
    fn has_hole_since(&self, start: usize) -> bool {
        let mut read = self.tokens[start..=self.at].iter();
        read.any(|token| token.kind == Kind::Hole)
    }

    /// `open` から `close` までの並び。`item` は、読めなければ何も進めずに `None` を返す。
    ///
    /// 返すのは、全体の範囲と、閉じていたか。
    fn list<T>(
        &mut self,
        close: Kind,
        expected: Expected,
        items: &mut Vec<T>,
        mut item: impl FnMut(&mut Self) -> Option<T>,
    ) -> (TextRange, bool) {
        let start = self.at;
        let open = self.bump();
        loop {
            if self.kind() == close {
                if items.is_empty() && !self.has_hole_since(start) {
                    self.expected(expected);
                }
                self.bump();
                return (self.since(open), true);
            }
            let before = self.at;
            if let Some(item) = item(self) {
                items.push(item);
            }
            if self.at > before {
                continue;
            }
            if self.kind() == Kind::Hole {
                self.skip_unknown_item();
                continue;
            }
            // 外側の括弧が閉じたら、この括弧は閉じ忘れ。
            let is_outer = match self.kind() {
                Kind::Eof => true,
                Kind::BraceR | Kind::BraceL => close != Kind::BraceR,
                _ => false,
            };
            if is_outer {
                let written = open.of(self.source).chars().next().unwrap_or('{');
                if !self.has_hole_since(start) {
                    self.error(open, ErrorKind::Unclosed(written));
                }
                return (self.since(open), false);
            }
            self.expected(expected);
            self.bump();
        }
    }

    // 定義。

    fn document(&mut self) -> Vec<Definition> {
        let mut definitions = Vec::new();
        if self.kind() == Kind::Eof {
            return definitions;
        }
        let end = self.limit;
        // 1 行に書かれた大きなスキーマもあるので、定義ごとに探し直さない。
        let starts = if self.by_layout {
            line_starts(self.source, self.tokens)
        } else {
            Vec::new()
        };
        while self.at < end {
            if self.by_layout {
                self.limit = self.next_definition(&starts, end);
            }
            if self.kind() == Kind::Hole {
                self.skip_unknown_definition();
                self.limit = end;
                continue;
            }
            let before = self.at;
            definitions.extend(self.definition());
            if self.at == before {
                self.expected(Expected::Definition);
                self.bump();
                // 続けて読めないものは、まとめて 1 つの誤りにする。
                while self.kind() != Kind::Eof && !self.starts_definition() {
                    self.bump();
                }
            }
            self.limit = end;
        }
        definitions
    }

    /// 定義の並びの中の `${…}`。`${kind} Name { … }` のように続くものは、合わせて 1 つの定義とみなす。
    fn skip_unknown_definition(&mut self) {
        self.skip_holes();
        let is_continued = self.kind() == Kind::BraceL && self.follows_on_the_line(0);
        if is_continued || !self.starts_definition() {
            while !matches!(self.kind(), Kind::Eof | Kind::Hole)
                && !(self.kind() != Kind::BraceL && self.starts_definition())
            {
                let is_body = self.kind() == Kind::BraceL;
                if is_body || matches!(self.kind(), Kind::ParenL | Kind::BracketL) {
                    self.skip_group();
                } else {
                    self.bump();
                }
                if is_body {
                    return;
                }
            }
        }
    }

    fn starts_definition(&self) -> bool {
        self.is_string() || self.kind() == Kind::BraceL || is_definition_keyword(self.word())
    }

    /// いまの定義より後で、行の始まりにあって、定義の始まりに見える最初の字句。
    fn next_definition(&self, starts: &[(usize, usize)], end: usize) -> usize {
        // 埋め込んだものは、始まりが行の途中にある。後ろの定義の字下げを上限にはできない。
        let own = indent(self.source, &self.tokens[self.at]);
        // 説明の後の定義を、別のものとみなさない。
        let at = self.at + usize::from(self.is_string());
        // `extend type` の `type` は、行を分けて書かれていても続き。
        let is_extension = self.tokens[at].range.of(self.source) == "extend";
        let after = at + usize::from(is_extension);
        let starts = &starts[starts.partition_point(|(start, _)| *start <= after)..];
        let mut starts = starts.iter();
        let next = starts.find(|(_, indent)| own.is_none_or(|own| *indent <= own));
        next.map_or(end, |(start, _)| *start)
    }

    fn definition(&mut self) -> Option<Definition> {
        let start = self.range();
        let keyword_at = usize::from(self.is_string());
        if self.kind_after(keyword_at) == Kind::BraceL {
            if keyword_at > 0 {
                // 短い書き方には、説明を付けられない。
                self.expected(Expected::Definition);
                self.bump();
            }
            return Some(Definition::Operation(self.operation(start, None)));
        }
        let description = self.description();
        let word = self.word().to_owned();
        if let Some(kind) = OperationKind::of(&word) {
            let keyword = self.bump();
            let mut operation = self.operation(start, Some(keyword));
            operation.kind = kind;
            operation.description = description;
            return Some(Definition::Operation(operation));
        }
        match word.as_str() {
            "fragment" => Some(Definition::Fragment(self.fragment(start, description))),
            "directive" => {
                let node = self.directive_definition(start, description, None);
                Some(Definition::Directive(node))
            }
            "schema" => Some(Definition::Schema(self.schema(start, description, None))),
            "extend" => {
                let extend = self.bump();
                if let Some(description) = description {
                    self.error(description.range, ErrorKind::DescriptionOnExtension);
                }
                if self.word() == "schema" {
                    return Some(Definition::Schema(self.schema(
                        start,
                        description,
                        Some(extend),
                    )));
                }
                if self.word() == "directive" {
                    let node = self.directive_definition(start, description, Some(extend));
                    return Some(Definition::Directive(node));
                }
                let Some(kind) = TypeKind::of(self.word()) else {
                    self.expected(Expected::Extension);
                    return None;
                };
                Some(Definition::Type(self.type_definition(
                    start,
                    description,
                    Some(extend),
                    kind,
                )))
            }
            word => match TypeKind::of(word) {
                Some(kind) => Some(Definition::Type(self.type_definition(
                    start,
                    description,
                    None,
                    kind,
                ))),
                None => {
                    if description.is_some() {
                        self.expected(Expected::Definition);
                    }
                    None
                }
            },
        }
    }

    fn description(&mut self) -> Option<StringValue> {
        self.is_string().then(|| self.string())
    }

    fn string(&mut self) -> StringValue {
        let is_block = self.kind() == Kind::BlockString;
        StringValue {
            range: self.bump(),
            is_block,
        }
    }

    // 実行するもの。

    fn operation(&mut self, start: TextRange, keyword: Option<TextRange>) -> Operation {
        let mut name = None;
        let mut variables = Vec::new();
        let mut variables_range = None;
        let mut directives = Vec::new();
        if keyword.is_some() {
            name = self.eat(Kind::Name).map(|range| Name { range });
            self.skip_holes();
            if self.kind() == Kind::ParenL {
                let read = Self::variable_definition;
                let list = self.list(Kind::ParenR, Expected::Variable, &mut variables, read);
                variables_range = Some(list.0);
            }
            directives = self.directives(false);
        }
        let selection_set = self.required_selection_set();
        Operation {
            range: self.since(start),
            description: None,
            kind: OperationKind::Query,
            keyword,
            name,
            variables,
            variables_range,
            directives,
            selection_set,
        }
    }

    fn variable_definition(&mut self) -> Option<VariableDefinition> {
        let start = self.range();
        if self.kind() != Kind::Dollar && !(self.is_string() && self.kind_after(1) == Kind::Dollar)
        {
            return None;
        }
        let description = self.description();
        let variable = self.variable();
        let mut ty = None;
        if self.expect(Kind::Colon, ":").is_some() {
            ty = self.ty();
        }
        let default = self.default_value();
        Some(VariableDefinition {
            description,
            variable,
            ty,
            default,
            directives: self.directives(true),
            range: self.since(start),
        })
    }

    fn variable(&mut self) -> Variable {
        let start = self.bump();
        let name = self.name();
        Variable {
            range: self.since(start),
            name,
        }
    }

    fn required_selection_set(&mut self) -> Option<SelectionSet> {
        self.skip_holes();
        let found = self.selection_set();
        if found.is_none() {
            self.expected(Expected::Token("{"));
        }
        found
    }

    fn selection_set(&mut self) -> Option<SelectionSet> {
        if self.kind() != Kind::BraceL {
            return None;
        }
        self.nested(|parser| {
            let mut selections = Vec::new();
            let read = Self::selection;
            let (range, is_closed) =
                parser.group(Kind::BraceR, Expected::Selection, &mut selections, read);
            SelectionSet {
                range,
                is_closed,
                selections,
            }
        })
    }

    fn selection(&mut self) -> Option<Selection> {
        match self.kind() {
            Kind::Name => Some(Selection::Field(self.field())),
            Kind::Spread => Some(self.spread()),
            Kind::Hole => self.unknown_field().map(Selection::Field),
            _ => None,
        }
    }

    /// `${name}(id: 1) { … }` のような、名前の分からないフィールド。続きがなければ、選択のどの部分かも
    /// 分からないので、何も進めずに `None`。
    fn unknown_field(&mut self) -> Option<Field> {
        let next = self.kind_after(1);
        if !matches!(next, Kind::Colon | Kind::ParenL | Kind::At | Kind::BraceL) {
            return None;
        }
        let start = self.bump();
        let mut name = None;
        if self.eat(Kind::Colon).is_some() {
            name = self.name();
        }
        Some(self.field_after(start, None, name))
    }

    fn field(&mut self) -> Field {
        let start = self.bump();
        let first = Name { range: start };
        let (alias, name) = if self.eat(Kind::Colon).is_some() {
            (Some(first), self.name())
        } else {
            (None, Some(first))
        };
        self.field_after(start, alias, name)
    }

    /// フィールドの、名前の後ろ。
    fn field_after(&mut self, start: TextRange, alias: Option<Name>, name: Option<Name>) -> Field {
        self.skip_inner_holes(&[Kind::ParenL, Kind::At, Kind::BraceL]);
        let arguments = self.arguments(false);
        let directives = self.directives(false);
        self.skip_inner_holes(&[Kind::At, Kind::BraceL]);
        let selection_set = self.selection_set();
        Field {
            range: self.since(start),
            alias,
            name,
            arguments,
            directives,
            selection_set,
        }
    }

    fn spread(&mut self) -> Selection {
        let start = self.bump();
        if self.kind() == Kind::Name && self.word() != "on" {
            let name = self.name();
            let directives = self.directives(false);
            return Selection::Spread(FragmentSpread {
                range: self.since(start),
                name,
                directives,
            });
        }
        let on = self.eat_word("on");
        if on.is_none() && !matches!(self.kind(), Kind::At | Kind::BraceL) {
            self.expected(Expected::Name);
            return Selection::Spread(FragmentSpread {
                range: self.since(start),
                name: None,
                directives: Vec::new(),
            });
        }
        let type_condition = on.and_then(|_| self.name());
        let directives = self.directives(false);
        let selection_set = self.required_selection_set();
        Selection::Inline(InlineFragment {
            range: self.since(start),
            on,
            type_condition,
            directives,
            selection_set,
        })
    }

    fn fragment(&mut self, start: TextRange, description: Option<StringValue>) -> Fragment {
        let keyword = self.bump();
        // `on` という名前のフラグメントは作れない。
        let name = if self.word() == "on" {
            self.expected(Expected::Name);
            None
        } else {
            self.name()
        };
        let mut type_condition = None;
        self.skip_holes();
        if self.eat_word("on").is_some() {
            type_condition = self.name();
        } else {
            self.expected(Expected::Token("on"));
        }
        let directives = self.directives(false);
        let selection_set = self.required_selection_set();
        Fragment {
            range: self.since(start),
            description,
            keyword,
            name,
            type_condition,
            directives,
            selection_set,
        }
    }

    // 引数と値。

    fn arguments(&mut self, is_constant: bool) -> Arguments {
        if self.kind() != Kind::ParenL {
            return Arguments::default();
        }
        let mut items = Vec::new();
        let read = |parser: &mut Self| parser.argument(is_constant);
        let (range, is_closed) = self.list(Kind::ParenR, Expected::Argument, &mut items, read);
        Arguments {
            range: Some(range),
            is_closed,
            items,
        }
    }

    /// 引数か、オブジェクトのフィールド。
    fn argument(&mut self, is_constant: bool) -> Option<Argument> {
        let start = self.eat(Kind::Name)?;
        let colon = self.expect(Kind::Colon, ":");
        let value = colon.and_then(|_| {
            // `a: b: 1` の `b` は、次の引数の名前。
            if self.kind() == Kind::Name && self.kind_after(1) == Kind::Colon {
                self.expected(Expected::Value);
                return None;
            }
            self.value(is_constant)
        });
        Some(Argument {
            range: self.since(start),
            name: Name { range: start },
            colon,
            value,
        })
    }

    fn directives(&mut self, is_constant: bool) -> Vec<Directive> {
        let mut directives = Vec::new();
        self.skip_inner_holes(&[Kind::At, Kind::BraceL]);
        while let Some(start) = self.eat(Kind::At) {
            let name = self.name();
            let arguments = self.arguments(is_constant);
            directives.push(Directive {
                range: self.since(start),
                name,
                arguments,
            });
        }
        directives
    }

    fn default_value(&mut self) -> Option<Value> {
        self.eat(Kind::Equals)?;
        self.value(true)
    }

    fn value(&mut self, is_constant: bool) -> Option<Value> {
        if self.eat(Kind::Hole).is_some() {
            return None;
        }
        let value = self.value_or_none(is_constant);
        if value.is_none() {
            self.expected(Expected::Value);
        }
        value
    }

    fn value_or_none(&mut self, is_constant: bool) -> Option<Value> {
        match self.kind() {
            Kind::Dollar => {
                let variable = self.variable();
                if is_constant {
                    self.error(variable.range, ErrorKind::VariableInConstant);
                }
                Some(Value::Variable(variable))
            }
            Kind::Int => Some(Value::Int(self.bump())),
            Kind::Float => Some(Value::Float(self.bump())),
            Kind::String | Kind::BlockString => Some(Value::String(self.string())),
            Kind::Name => {
                let range = self.bump();
                Some(match range.of(self.source) {
                    "true" | "false" => Value::Boolean(range),
                    "null" => Value::Null(range),
                    _ => Value::Enum(Name { range }),
                })
            }
            Kind::BracketL => {
                let start = self.range();
                let list = self.nested(|parser| {
                    let mut items = Vec::new();
                    let (range, is_closed) =
                        parser.group(Kind::BracketR, Expected::Value, &mut items, |parser| {
                            parser.value_or_none(is_constant)
                        });
                    ListValue {
                        range,
                        is_closed,
                        items,
                    }
                });
                Some(Value::List(list.unwrap_or_else(|| ListValue {
                    range: self.since(start),
                    is_closed: true,
                    items: Vec::new(),
                })))
            }
            Kind::BraceL => {
                let start = self.range();
                let object = self.nested(|parser| {
                    let mut fields = Vec::new();
                    let (range, is_closed) =
                        parser.group(Kind::BraceR, Expected::Argument, &mut fields, |parser| {
                            parser.argument(is_constant)
                        });
                    ObjectValue {
                        range,
                        is_closed,
                        fields,
                    }
                });
                Some(Value::Object(object.unwrap_or_else(|| ObjectValue {
                    range: self.since(start),
                    is_closed: true,
                    fields: Vec::new(),
                })))
            }
            _ => None,
        }
    }

    /// 選択と値の並び。引数などと違い、空でもよい。
    fn group<T>(
        &mut self,
        close: Kind,
        expected: Expected,
        items: &mut Vec<T>,
        item: impl FnMut(&mut Self) -> Option<T>,
    ) -> (TextRange, bool) {
        if self.kind_after(1) == close {
            let open = self.bump();
            self.bump();
            return (self.since(open), true);
        }
        self.list(close, expected, items, item)
    }

    // 型の参照。

    /// 書かれていなければ、誤りにして `None`。
    fn ty(&mut self) -> Option<Type> {
        let start = self.range();
        let ty = match self.kind() {
            // 後ろに `:` か `(` があれば、次のフィールドの名前。
            Kind::Name if !matches!(self.kind_after(1), Kind::Colon | Kind::ParenL) => {
                Type::Named(Name { range: self.bump() })
            }
            Kind::BracketL => {
                let item = self.nested(|parser| {
                    let open = parser.bump();
                    let item = parser.ty();
                    parser.skip_holes();
                    if parser.eat(Kind::BracketR).is_none() {
                        parser.error(open, ErrorKind::Unclosed('['));
                    }
                    item
                });
                Type::List {
                    range: self.since(start),
                    item: item.flatten().map(Box::new),
                }
            }
            Kind::Hole => {
                self.bump();
                self.eat(Kind::Bang);
                return None;
            }
            _ => {
                self.expected(Expected::Type);
                return None;
            }
        };
        if self.eat(Kind::Bang).is_none() {
            return Some(ty);
        }
        Some(Type::NonNull {
            range: self.since(start),
            item: Box::new(ty),
        })
    }

    // 型システム。

    fn schema(
        &mut self,
        start: TextRange,
        description: Option<StringValue>,
        extend: Option<TextRange>,
    ) -> SchemaDefinition {
        let keyword = self.bump();
        let directives = self.directives(true);
        let mut roots = Vec::new();
        let mut body = None;
        if self.kind() == Kind::BraceL {
            let read = Self::root_operation;
            let list = self.list(Kind::BraceR, Expected::OperationType, &mut roots, read);
            body = Some(list.0);
        } else if extend.is_none() {
            self.expected(Expected::Token("{"));
        } else if directives.is_empty() && !self.is_near_hole() {
            self.error(keyword, ErrorKind::EmptyExtension);
        }
        SchemaDefinition {
            range: self.since(start),
            description,
            extend,
            keyword,
            directives,
            body,
            roots,
        }
    }

    fn root_operation(&mut self) -> Option<RootOperation> {
        let start = self.eat(Kind::Name)?;
        if OperationKind::of(start.of(self.source)).is_none() {
            self.error(start, ErrorKind::Expected(Expected::OperationType));
        }
        let colon = self.expect(Kind::Colon, ":");
        let ty = colon.and_then(|_| self.name());
        Some(RootOperation {
            range: self.since(start),
            operation: Name { range: start },
            ty,
        })
    }

    fn type_definition(
        &mut self,
        start: TextRange,
        description: Option<StringValue>,
        extend: Option<TextRange>,
        kind: TypeKind,
    ) -> TypeDefinition {
        let keyword = self.bump();
        let mut node = TypeDefinition {
            range: keyword,
            description,
            extend,
            kind,
            keyword,
            name: self.name(),
            implements: None,
            interfaces: Vec::new(),
            directives: Vec::new(),
            body: None,
            fields: Vec::new(),
            inputs: Vec::new(),
            values: Vec::new(),
            members: Vec::new(),
        };
        if matches!(kind, TypeKind::Object | TypeKind::Interface) {
            node.implements = self.eat_word("implements");
            if node.implements.is_some() {
                self.names(Kind::Amp, &mut node.interfaces);
            }
        }
        node.directives = self.directives(true);
        self.skip_inner_holes(&[Kind::At, Kind::BraceL]);
        let opens = self.kind() == Kind::BraceL;
        let start_of_body = self.range();
        let body = match kind {
            TypeKind::Object | TypeKind::Interface if opens => {
                let read = Self::field_definition;
                Some(
                    self.list(Kind::BraceR, Expected::Field, &mut node.fields, read)
                        .0,
                )
            }
            TypeKind::Input if opens => {
                let read = Self::input_value;
                Some(
                    self.list(Kind::BraceR, Expected::Field, &mut node.inputs, read)
                        .0,
                )
            }
            TypeKind::Enum if opens => {
                let read = Self::enum_value;
                Some(
                    self.list(Kind::BraceR, Expected::EnumValue, &mut node.values, read)
                        .0,
                )
            }
            TypeKind::Union if self.eat(Kind::Equals).is_some() => {
                self.names(Kind::Pipe, &mut node.members);
                Some(self.since(start_of_body))
            }
            _ => None,
        };
        node.body = body;
        if let Some(name) = node.name.filter(|_| extend.is_some())
            && body.is_none()
            && node.directives.is_empty()
            && node.implements.is_none()
            && !self.is_near_hole()
        {
            self.error(name.range, ErrorKind::EmptyExtension);
        }
        node.range = self.since(start);
        node
    }

    /// `separator` で区切った名前。先頭にも区切りを書ける。
    fn names(&mut self, separator: Kind, names: &mut Vec<Name>) {
        self.eat(separator);
        loop {
            names.extend(self.name());
            if self.eat(separator).is_none() {
                return;
            }
        }
    }

    /// 説明の後に名前があるか。
    fn starts_member(&self) -> bool {
        self.kind_after(usize::from(self.is_string())) == Kind::Name
    }

    fn field_definition(&mut self) -> Option<FieldDefinition> {
        if !self.starts_member() {
            return None;
        }
        let start = self.range();
        let description = self.description();
        let name = self.name()?;
        let (arguments, arguments_range) = self.argument_definitions();
        let ty = self.expect(Kind::Colon, ":").and_then(|_| self.ty());
        let directives = self.directives(true);
        Some(FieldDefinition {
            range: self.since(start),
            description,
            name,
            arguments,
            arguments_range,
            ty,
            directives,
        })
    }

    fn argument_definitions(&mut self) -> (Vec<InputValueDefinition>, Option<TextRange>) {
        let mut arguments = Vec::new();
        if self.kind() != Kind::ParenL {
            return (arguments, None);
        }
        let read = Self::input_value;
        let list = self.list(Kind::ParenR, Expected::Argument, &mut arguments, read);
        (arguments, Some(list.0))
    }

    fn input_value(&mut self) -> Option<InputValueDefinition> {
        if !self.starts_member() {
            return None;
        }
        let start = self.range();
        let description = self.description();
        let name = self.name()?;
        let ty = self.expect(Kind::Colon, ":").and_then(|_| self.ty());
        let default = self.default_value();
        let directives = self.directives(true);
        Some(InputValueDefinition {
            range: self.since(start),
            description,
            name,
            ty,
            default,
            directives,
        })
    }

    fn enum_value(&mut self) -> Option<EnumValueDefinition> {
        if !self.starts_member() {
            return None;
        }
        let start = self.range();
        let description = self.description();
        let name = self.name()?;
        if matches!(name.range.of(self.source), "true" | "false" | "null") {
            self.error(name.range, ErrorKind::Expected(Expected::EnumValue));
        }
        let directives = self.directives(true);
        Some(EnumValueDefinition {
            range: self.since(start),
            description,
            name,
            directives,
        })
    }

    fn directive_definition(
        &mut self,
        start: TextRange,
        description: Option<StringValue>,
        extend: Option<TextRange>,
    ) -> DirectiveDefinition {
        let keyword = self.bump();
        let mut node = DirectiveDefinition {
            range: keyword,
            description,
            extend,
            keyword,
            name: self.expect(Kind::At, "@").and_then(|_| self.name()),
            arguments: Vec::new(),
            arguments_range: None,
            directives: Vec::new(),
            repeatable: None,
            on: None,
            locations: Vec::new(),
        };
        if extend.is_none() {
            (node.arguments, node.arguments_range) = self.argument_definitions();
        }
        node.directives = self.directives(true);
        if extend.is_some() {
            if let Some(name) = node.name
                && node.directives.is_empty()
                && !self.is_near_hole()
            {
                self.error(name.range, ErrorKind::EmptyExtension);
            }
            node.range = self.since(start);
            return node;
        }
        node.repeatable = self.eat_word("repeatable");
        node.on = self.eat_word("on");
        if node.on.is_some() {
            self.names(Kind::Pipe, &mut node.locations);
            for location in &node.locations {
                if DirectiveLocation::of(location.range.of(self.source)).is_none() {
                    let expected = ErrorKind::Expected(Expected::DirectiveLocation);
                    self.error(location.range, expected);
                }
            }
        } else {
            self.expected(Expected::Token("on"));
        }
        node.range = self.since(start);
        node
    }
}
