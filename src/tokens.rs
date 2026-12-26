//! 意味による色分け。
//!
//! 名前だけを答える。キーワードと値は、書き方だけで分かるので含まない。指すものの分からない名前は除く。

use std::ops::BitOr;

use foldhash::HashSet;

use crate::index::{BUILTIN, Schema};
use crate::resolve::{ArgumentOwner, Occurrence, Symbol, walk};
use crate::syntax::Tree;
use crate::syntax::ast::{Definition, Directive, InputValueDefinition, Name, TypeKind};
use crate::text::TextRange;

/// 色を分ける名前 1 つ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    /// すぐ前にある、変数の `$` とディレクティブの `@` を含む。
    pub range: TextRange,
    pub kind: TokenKind,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// type・union・input・scalar。
    Type,
    Interface,
    Enum,
    EnumMember,
    /// フィールドと、結果の中の別名。
    Property,
    /// フィールドとディレクティブの引数。
    Parameter,
    Variable,
    /// 操作とフラグメント。
    Function,
    /// ディレクティブ。
    Decorator,
}

/// 修飾の集まり。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers(u8);

impl Modifiers {
    pub const DECLARATION: Self = Self(1);
    pub const DEPRECATED: Self = Self(1 << 1);
    /// GraphQL に初めからあるもの。
    pub const DEFAULT_LIBRARY: Self = Self(1 << 2);

    #[must_use]
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    fn when(self, holds: bool) -> Self {
        if holds { self } else { Self::default() }
    }
}

impl BitOr for Modifiers {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// `tree` の名前すべて。ソースの順で、重ならない。
#[must_use]
pub fn tokens(tree: &Tree, schema: &Schema) -> Vec<Token> {
    let deprecated = deprecated(tree);
    let mut found = Vec::new();
    walk(tree, schema, |occurrence| {
        let Occurrence {
            range,
            symbol,
            is_definition,
        } = occurrence;
        let described = if is_definition {
            // 同じ名前の宣言がほかにもあれば、そちらでなく、書かれた所の修飾を付ける。
            declared_kind(symbol, schema).map(|kind| {
                let is_deprecated = deprecated.contains(&range.start);
                let modifiers = Modifiers::DEPRECATED.when(is_deprecated);
                (kind, modifiers | Modifiers::DECLARATION)
            })
        } else {
            described(symbol, schema)
        };
        if let Some((kind, modifiers)) = described {
            found.push(Token {
                range: with_sigil(tree, range, symbol),
                kind,
                modifiers,
            });
        }
    });
    // `${…}` の中の文書の名前は、外側の途中に入る。
    found.sort_unstable_by_key(|token| token.range.start);
    found
}

fn with_sigil(tree: &Tree, range: TextRange, symbol: Symbol) -> TextRange {
    let sigil = match symbol {
        Symbol::Variable { .. } => '$',
        Symbol::Directive(_) => '@',
        _ => return range,
    };
    if tree.source[..range.start as usize].ends_with(sigil) {
        TextRange::new(range.start - 1, range.end)
    } else {
        range
    }
}

/// `@deprecated` の付いた宣言の、名前の始まり。
fn deprecated(tree: &Tree) -> HashSet<u32> {
    let mut found = HashSet::default();
    let mut add = |name: Name, directives: &[Directive]| {
        let mut names = directives.iter().filter_map(|node| node.name);
        if names.any(|name| tree.text(name) == "deprecated") {
            found.insert(name.range.start);
        }
    };
    let inputs = |nodes: &[InputValueDefinition], add: &mut dyn FnMut(Name, &[Directive])| {
        nodes
            .iter()
            .for_each(|node| add(node.name, &node.directives));
    };
    for definition in &tree.document.definitions {
        match definition {
            Definition::Type(node) => {
                for field in &node.fields {
                    add(field.name, &field.directives);
                    inputs(&field.arguments, &mut add);
                }
                inputs(&node.inputs, &mut add);
                for value in &node.values {
                    add(value.name, &value.directives);
                }
            }
            Definition::Directive(node) => {
                if let Some(name) = node.name {
                    add(name, &node.directives);
                }
                inputs(&node.arguments, &mut add);
            }
            Definition::Operation(_) | Definition::Fragment(_) | Definition::Schema(_) => {}
        }
    }
    found
}

/// 宣言の種類は、どこにあるかだけで決まる。
fn declared_kind(symbol: Symbol, schema: &Schema) -> Option<TokenKind> {
    Some(match symbol {
        Symbol::Type(name) => type_kind(schema.ty(name)?.kind()),
        Symbol::Field { .. } | Symbol::InputField { .. } | Symbol::Alias(_) => TokenKind::Property,
        Symbol::Argument { .. } => TokenKind::Parameter,
        Symbol::EnumValue { .. } => TokenKind::EnumMember,
        Symbol::Directive(_) => TokenKind::Decorator,
        Symbol::Fragment(_) | Symbol::Operation(_) => TokenKind::Function,
        Symbol::Variable { .. } => TokenKind::Variable,
    })
}

fn type_kind(kind: TypeKind) -> TokenKind {
    match kind {
        TypeKind::Object | TypeKind::Union | TypeKind::Input | TypeKind::Scalar => TokenKind::Type,
        TypeKind::Interface => TokenKind::Interface,
        TypeKind::Enum => TokenKind::Enum,
    }
}

/// 使っている所の `symbol` の種類と、宣言から分かる修飾。
fn described(symbol: Symbol, schema: &Schema) -> Option<(TokenKind, Modifiers)> {
    let library = |path: &std::path::Path| {
        Modifiers::DEFAULT_LIBRARY.when(path == std::path::Path::new(BUILTIN))
    };
    let deprecated = |is_deprecated| Modifiers::DEPRECATED.when(is_deprecated);
    let kind = declared_kind(symbol, schema)?;
    let modifiers = match symbol {
        Symbol::Type(name) => Modifiers::DEFAULT_LIBRARY.when(schema.ty(name)?.is_builtin()),
        Symbol::Field { owner, name } => {
            let (path, field) = schema.field(owner?, name)?;
            library(path) | deprecated(field.deprecated.is_some())
        }
        Symbol::Argument { owner, name } => {
            let (path, arguments) = match owner {
                ArgumentOwner::Field { owner, field } => {
                    let (path, field) = schema.field(owner?, field)?;
                    (path, &field.arguments)
                }
                ArgumentOwner::Directive(directive) => {
                    let declared = schema.directive(directive).first()?;
                    (&declared.path, &declared.item.arguments)
                }
            };
            let input = arguments.iter().find(|input| *input.name == *name)?;
            library(path) | deprecated(input.deprecated.is_some())
        }
        Symbol::InputField { owner, name } => {
            let (path, input) = schema.input(owner?, name)?;
            library(path) | deprecated(input.deprecated.is_some())
        }
        Symbol::EnumValue { owner, name } => {
            let (path, value) = schema.value(owner?, name)?;
            library(path) | deprecated(value.deprecated.is_some())
        }
        Symbol::Directive(name) => {
            let declared = schema.directive(name).first()?;
            library(&declared.path) | deprecated(declared.item.deprecated.is_some())
        }
        Symbol::Fragment(name) => {
            schema.fragment(name).first()?;
            Modifiers::default()
        }
        Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => Modifiers::default(),
    };
    Some((kind, modifiers))
}
