//! 構文解析。壊れた入力でも、読めた所までの木を返す。

pub mod ast;
pub mod lexer;
pub mod nodes;
mod parser;
pub mod strings;

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use crate::embedded::{self, Host, Section};
use crate::text::TextRange;
use ast::{Document, Name, StringValue};

/// 入れ子の深さの上限。これより深い所は読み飛ばす。木を再帰でたどっても、スタックがあふれない。
pub const MAX_DEPTH: usize = 200;

/// 索引に入れるファイルの種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    GraphQl,
    /// 中に GraphQL を埋め込んだもの。
    Embedded(Host),
}

impl Language {
    /// 拡張子で決める。扱わないものは `None`。
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "graphql" | "gql" | "graphqls" => Some(Self::GraphQl),
            "ts" | "mts" | "cts" => Some(Self::Embedded(Host::Script)),
            // `.js` にも JSX を書ける。
            "tsx" | "jsx" | "js" | "mjs" | "cjs" => Some(Self::Embedded(Host::ScriptWithJsx)),
            "vue" | "svelte" => Some(Self::Embedded(Host::Component)),
            _ => None,
        }
    }
}

/// 1 つのファイルの構文木。範囲は、どれもファイルの先頭から数える。
///
/// TypeScript などでは、`document` は、すべての [`Section`] の定義を並べたもの。定義も、ほかのものも、
/// 1 つの `Section` の中に収まる。`source` のほかの所は GraphQL でないので、字句を読むのも、文字を変えるのも、
/// `Section` の中だけにする。
///
/// `${…}` には何が入るか分からない。定義の外のものは読み飛ばし、中のものは、そこに何かが書かれているとして、
/// 誤りにせず、木にも残さない（名前や値は `None` になる）。足りないものや余るものを誤りと言う前に、
/// [`Self::has_holes`] を確かめる。
#[derive(Debug)]
pub struct Tree {
    pub source: Arc<str>,
    /// GraphQL の書かれた所。始まりの順。`.graphql` では、全体が 1 つ。空なら、GraphQL のないファイル。
    ///
    /// `${…}` の中にも書けるので、重なることがある。
    pub sections: Vec<Section>,
    /// 定義は、始まりの順。
    pub document: Document,
    /// `#` から行末まで。位置の順。
    pub comments: Vec<TextRange>,
    /// 位置の順。
    pub errors: Vec<SyntaxError>,
}

impl Tree {
    #[must_use]
    pub fn parse(source: impl Into<Arc<str>>, language: Language) -> Self {
        let source = source.into();
        let sections = match language {
            Language::GraphQl => vec![Section::whole(&source)],
            Language::Embedded(host) => embedded::sections(&source, host),
        };
        Self::of_sections(source, sections)
    }

    /// `source` の `sections` のそれぞれを、別の文書として読む。`sections` は、始まりの順。
    ///
    /// 埋め込んだ文書の一部を取り出して読み直すときは、`${…}` の位置も合わせて渡す。
    #[must_use]
    pub fn of_sections(source: Arc<str>, sections: Vec<Section>) -> Self {
        let mut tree = Self {
            source,
            sections,
            document: Document::default(),
            comments: Vec::new(),
            errors: Vec::new(),
        };
        for section in &tree.sections {
            let parsed = parser::parse(&tree.source, section);
            tree.document.definitions.extend(parsed.definitions);
            tree.comments.extend(parsed.comments);
            tree.errors.extend(parsed.errors);
        }
        // `${…}` の中の文書は、外側の途中に入る。
        if tree.sections.len() > 1 {
            let definitions = &mut tree.document.definitions;
            definitions.sort_by_key(|definition| definition.range().start);
            tree.comments.sort_unstable();
            tree.errors.sort_by_key(|error| error.range.start);
        }
        tree
    }

    /// GraphQL が書かれているか。空の `.graphql` も含む。
    #[must_use]
    pub fn has_graphql(&self) -> bool {
        !self.sections.is_empty()
    }

    /// TypeScript などに埋め込んだものか。GraphQL のないファイルも含む。
    #[must_use]
    pub fn is_embedded(&self) -> bool {
        self.sections != [Section::whole(&self.source)]
    }

    /// カーソル `offset` のある文書。`${…}` の中では、そこに埋め込まれたもの。GraphQL の外なら `None`。
    #[must_use]
    pub fn section_at(&self, offset: u32) -> Option<&Section> {
        let mut sections = self.sections_before(offset);
        sections.find(|section| section.touches(offset))
    }

    /// `range` のものである文書。`${…}` の中のものは、そこに埋め込まれたもの。
    #[must_use]
    pub fn section_of(&self, range: TextRange) -> Option<&Section> {
        let mut sections = self.sections_before(range.start);
        sections.find(|section| section.owns(range))
    }

    /// `offset` までに始まる文書。近い順。
    fn sections_before(&self, offset: u32) -> impl Iterator<Item = &Section> {
        let sections = &self.sections;
        let end = sections.partition_point(|section| section.range.start <= offset);
        sections[..end].iter().rev()
    }

    /// `range` の中に `${…}` があるか。
    ///
    /// 定義の範囲を渡せば、その定義に書かれていないものがありうるかが分かる。外側の [`Section::holes`] が
    /// 空でなければ、知らないフラグメントが、そこで足されているかもしれない。
    #[must_use]
    pub fn has_holes(&self, range: TextRange) -> bool {
        // 中の文書の `${…}` は、それを含む `${…}` の中にある。
        let mut around = self.sections_before(range.start);
        let around = around.find(|section| section.range.contains_range(range));
        around.is_some_and(|section| {
            let holes = &section.holes;
            let after = holes.partition_point(|hole| hole.start < range.start);
            holes[after..]
                .first()
                .is_some_and(|hole| hole.end <= range.end)
        })
    }

    /// `range` が、`${…}` の中か。
    #[must_use]
    pub fn has_holes_around(&self, range: TextRange) -> bool {
        self.holes().any(|hole| hole.contains_range(range))
    }

    /// `range` が `${…}` で終わるか。閉じる括弧に見えても、JavaScript のもの。
    #[must_use]
    pub fn ends_with_hole(&self, range: TextRange) -> bool {
        self.holes().any(|hole| hole.end == range.end)
    }

    fn holes(&self) -> impl Iterator<Item = &TextRange> {
        self.sections.iter().flat_map(|section| &section.holes)
    }

    /// 文字列の表す値。テンプレートの中なら、JavaScript のエスケープも読む。
    #[must_use]
    pub fn string(&self, string: StringValue) -> Cow<'_, str> {
        let section = self.section_at(string.range.start);
        if section.is_some_and(|section| section.is_template) {
            strings::embedded_value(string.range.of(&self.source), string.is_block).into()
        } else {
            strings::value(&self.source, string)
        }
    }

    #[must_use]
    pub fn text(&self, name: Name) -> &str {
        name.range.of(&self.source)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    pub range: TextRange,
    pub kind: ErrorKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    UnexpectedCharacter,
    InvalidNumber,
    InvalidEscape,
    UnterminatedString,
    /// この場所に書けるもの。
    Expected(Expected),
    /// 閉じていない括弧。範囲は、開いた括弧。
    Unclosed(char),
    /// 変わらない値の中の変数。
    VariableInConstant,
    /// `extend` の前の説明。
    DescriptionOnExtension,
    /// 何も足さない `extend`。
    EmptyExtension,
    TooDeep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expected {
    /// 決まった記号や単語。
    Token(&'static str),
    Definition,
    Name,
    Selection,
    Argument,
    Value,
    Type,
    Field,
    EnumValue,
    Variable,
    OperationType,
    DirectiveLocation,
    /// `extend` の後の、型の種類。
    Extension,
}
