//! 構文解析。壊れた入力でも、読めた所までの木を返す。

pub mod ast;
pub mod lexer;
pub mod nodes;
mod parser;
pub mod strings;

use std::path::Path;
use std::sync::Arc;

use crate::text::TextRange;
use ast::{Document, Name};

/// 入れ子の深さの上限。これより深い所は読み飛ばす。木を再帰でたどっても、スタックがあふれない。
pub const MAX_DEPTH: usize = 200;

/// 索引に入れるファイルの種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    GraphQl,
}

impl Language {
    /// 拡張子で決める。扱わないものは `None`。
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "graphql" | "gql" | "graphqls" => Some(Self::GraphQl),
            _ => None,
        }
    }
}

/// 1 つのファイルの構文木。範囲は、どれもファイルの先頭から数える。
#[derive(Debug)]
pub struct Tree {
    pub source: Arc<str>,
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
        match language {
            Language::GraphQl => {
                let whole = TextRange::at(0, source.len());
                Self::of_sections(source, &[whole])
            }
        }
    }

    /// `source` の `sections` のそれぞれを、別の文書として読む。
    fn of_sections(source: Arc<str>, sections: &[TextRange]) -> Self {
        let mut tree = Self {
            source,
            document: Document::default(),
            comments: Vec::new(),
            errors: Vec::new(),
        };
        for section in sections {
            let parsed = parser::parse(&tree.source, *section);
            tree.document.definitions.extend(parsed.definitions);
            tree.comments.extend(parsed.comments);
            tree.errors.extend(parsed.errors);
        }
        tree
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
