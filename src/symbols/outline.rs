//! 1 つのファイルの宣言を、書かれた入れ子のまま集める。
//!
//! 索引を使わず、構文木だけを読む。書きかけのものも、名前があれば集める。

use std::borrow::Cow;

use super::Kind;
use crate::syntax::Tree;
use crate::syntax::ast::*;
use crate::text::TextRange;

/// 宣言 1 つ。
#[derive(Debug, PartialEq, Eq)]
pub struct Item<'a> {
    /// ディレクティブは `@` を、フラグメントの展開は `...` を付ける。名前のない操作では `query` など。
    pub name: Cow<'a, str>,
    pub kind: Kind,
    /// フィールドの型か、`extend type` などのキーワード。
    pub detail: Option<String>,
    pub is_deprecated: bool,
    /// 説明を含む全体。
    pub range: TextRange,
    /// 名前だけの範囲。いつも [`Self::range`] の中にある。
    pub name_range: TextRange,
    pub children: Vec<Item<'a>>,
}

/// `tree` の宣言。名前のまだないものは除き、その中の宣言は外側に入れる。
#[must_use]
pub fn outline(tree: &Tree) -> Vec<Item<'_>> {
    let outliner = Outliner { tree };
    let definitions = tree.document.definitions.iter();
    definitions
        .flat_map(|definition| outliner.definition(definition))
        .collect()
}

struct Outliner<'a> {
    tree: &'a Tree,
}

impl<'a> Outliner<'a> {
    /// `range` の字句を、空白 1 つずつで区切ったもの。
    fn text(&self, range: TextRange) -> String {
        let words = range.of(&self.tree.source).split_whitespace();
        words.collect::<Vec<_>>().join(" ")
    }

    fn definition(&self, node: &Definition) -> Vec<Item<'a>> {
        let (kind, detail, name, children, directives) = match node {
            Definition::Operation(node) => return vec![self.operation(node)],
            Definition::Fragment(node) => {
                let condition = node.type_condition;
                (
                    Kind::Fragment,
                    condition.map(|name| format!("on {}", self.tree.text(name))),
                    node.name,
                    self.selections(node.selection_set.as_ref()),
                    &node.directives,
                )
            }
            Definition::Schema(node) => {
                return vec![Item {
                    name: "schema".into(),
                    kind: Kind::Schema,
                    detail: node.extend.map(|_| "extend".into()),
                    is_deprecated: false,
                    range: node.range,
                    name_range: node.keyword,
                    children: node.roots.iter().map(|root| self.root(root)).collect(),
                }];
            }
            Definition::Type(node) => (
                node.kind.into(),
                Some(extended(node.extend, node.kind.keyword())),
                node.name,
                self.members(node),
                &node.directives,
            ),
            Definition::Directive(node) => (
                Kind::Directive,
                Some(extended(node.extend, "directive")),
                node.name,
                Vec::new(),
                &node.directives,
            ),
        };
        let Some(name) = name else {
            return children;
        };
        let sigil = if kind == Kind::Directive { "@" } else { "" };
        vec![Item {
            name: format!("{sigil}{}", self.tree.text(name)).into(),
            kind,
            detail,
            is_deprecated: self.is_deprecated(directives),
            range: node.range(),
            name_range: name.range,
            children,
        }]
    }

    fn operation(&self, node: &Operation) -> Item<'a> {
        let keyword = node.kind.keyword();
        let named = node.name.map(|name| (self.tree.text(name), name.range));
        // 短い書き方なら、`{`。
        let start = TextRange::at(node.range.start as usize, 1);
        let (name, name_range) = named.unwrap_or((keyword, node.keyword.unwrap_or(start)));
        Item {
            name: name.into(),
            kind: Kind::Operation,
            detail: named.map(|_| keyword.to_owned()),
            is_deprecated: false,
            range: node.range,
            name_range,
            children: self.selections(node.selection_set.as_ref()),
        }
    }

    /// 1 段目の選択。その中までは集めない。
    fn selections(&self, set: Option<&SelectionSet>) -> Vec<Item<'a>> {
        let selections = set.iter().flat_map(|set| &set.selections);
        let items = selections.filter_map(|selection| {
            let (name, name_range): (Cow<str>, _) = match selection {
                Selection::Field(node) => {
                    let name = node.response_name()?;
                    (self.tree.text(name).into(), name.range)
                }
                Selection::Spread(node) => {
                    let name = node.name?;
                    (format!("...{}", self.tree.text(name)).into(), name.range)
                }
                Selection::Inline(node) => match node.type_condition {
                    Some(name) => (
                        format!("... on {}", self.tree.text(name)).into(),
                        name.range,
                    ),
                    None => {
                        let start = TextRange::at(node.range.start as usize, "...".len());
                        ("...".into(), start)
                    }
                },
            };
            Some(Item {
                name,
                kind: Kind::Selection,
                detail: None,
                is_deprecated: false,
                range: selection.range(),
                name_range,
                children: Vec::new(),
            })
        });
        items.collect()
    }

    fn root(&self, node: &RootOperation) -> Item<'a> {
        Item {
            name: self.tree.text(node.operation).into(),
            kind: Kind::Field,
            detail: node.ty.map(|name| self.tree.text(name).to_owned()),
            is_deprecated: false,
            range: node.range,
            name_range: node.operation.range,
            children: Vec::new(),
        }
    }

    fn members(&self, node: &TypeDefinition) -> Vec<Item<'a>> {
        let member = |name: Name, range, kind, ty: Option<&Type>, directives: &[Directive]| Item {
            name: self.tree.text(name).into(),
            kind,
            detail: ty.map(|ty| self.text(ty.range())),
            is_deprecated: self.is_deprecated(directives),
            range,
            name_range: name.range,
            children: Vec::new(),
        };
        let fields = node.fields.iter().map(|node| {
            let ty = node.ty.as_ref();
            member(node.name, node.range, Kind::Field, ty, &node.directives)
        });
        let inputs = node.inputs.iter().map(|node| {
            let ty = node.ty.as_ref();
            member(node.name, node.range, Kind::Field, ty, &node.directives)
        });
        let values = node.values.iter();
        let values = values.map(|node| {
            member(
                node.name,
                node.range,
                Kind::EnumValue,
                None,
                &node.directives,
            )
        });
        fields.chain(inputs).chain(values).collect()
    }

    fn is_deprecated(&self, directives: &[Directive]) -> bool {
        let mut names = directives.iter().filter_map(|directive| directive.name);
        names.any(|name| self.tree.text(name) == "deprecated")
    }
}

fn extended(extend: Option<TextRange>, keyword: &str) -> String {
    if extend.is_some() {
        format!("extend {keyword}")
    } else {
        keyword.to_owned()
    }
}
