//! カーソルの場所に、何を書けるか。

use crate::index::{InputSummary, Schema};
use crate::resolve::{ArgumentOwner, Occurrence, Slot, Visitor, visit};
use crate::syntax::Tree;
use crate::syntax::ast::*;
use crate::syntax::lexer::Kind;
use crate::text::TextRange;

use super::marked::Marked;

/// 書ける型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// 引数と変数と input のフィールド。
    Input,
    /// フィールドの結果。
    Output,
    /// 決まった種類だけ。
    Kind(TypeKind),
}

/// 印の場所。`'a` は、印のある木か、索引のもの。
#[derive(Debug)]
pub enum Place<'a> {
    /// 書けるものがないか、分からない。新しい名前を付ける所も含む。
    Nothing,
    /// 決まった単語だけ。
    Words(Vec<&'static str>),
    Selection {
        owner: Option<&'a str>,
        /// 別名の後。フィールドだけを書ける。
        is_aliased: bool,
    },
    /// `...` の後。
    Spread { owner: Option<&'a str> },
    /// `on` の後。`owner` の型に重なるもの。`None` なら何でもよい。
    Condition { owner: Option<&'a str> },
    Argument {
        owner: ArgumentOwner<'a>,
        /// ほかに書いてある名前。
        written: Vec<&'a str>,
    },
    InputField {
        owner: &'a str,
        written: Vec<&'a str>,
    },
    Value {
        slot: Option<Slot<'a>>,
        /// `$` を書いてある。
        is_variable: bool,
        /// 変数を書けない。
        is_constant: bool,
    },
    Directive {
        location: DirectiveLocation,
        written: Vec<&'a str>,
    },
    /// `extend directive @` の後。
    KnownDirective,
    Type {
        wanted: Wanted,
        written: Vec<&'a str>,
    },
    /// interface を実装する型のフィールドの名前。
    Member(&'a TypeDefinition),
}

/// `definitions` は、もとの文書の定義。
#[must_use]
pub fn place<'a>(marked: &'a Marked, schema: &'a Schema, definitions: &[Definition]) -> Place<'a> {
    // `$` と `@` は、名前と合わせて 1 つの単語とみなす。
    let is_apart = |kind| {
        let previous = marked.previous.filter(|token| token.kind == kind);
        previous.is_some_and(|token| token.range.end != marked.marker.start)
    };
    if marked.is_text || is_apart(Kind::Dollar) || is_apart(Kind::At) {
        return Place::Nothing;
    }
    let mut finder = Finder {
        tree: &marked.tree,
        marker: marked.marker,
        place: None,
    };
    let nodes = &marked.tree.document.definitions;
    let marker = marked.marker;
    if let Some(node) = nodes
        .iter()
        .find(|node| node.range().contains_range(marker))
    {
        finder.definition(node);
        if finder.place.is_none() {
            visit(&marked.tree, schema, &mut finder);
        }
    }
    let is_constant = nodes.iter().any(|node| is_constant(node, marker));
    match finder.place {
        Some(Place::Value {
            slot, is_variable, ..
        }) => Place::Value {
            slot,
            is_variable,
            is_constant,
        },
        Some(place) => place,
        None => lost(marked, definitions),
    }
}

/// 印が、変数を書けない所にあるか。
fn is_constant(node: &Definition, marker: TextRange) -> bool {
    let is_inside = |range: TextRange| range.contains_range(marker);
    match node {
        Definition::Operation(node) => node.variables_range.is_some_and(is_inside),
        Definition::Fragment(_) => false,
        node => is_inside(node.range()),
    }
}

struct Finder<'a> {
    tree: &'a Tree,
    marker: TextRange,
    place: Option<Place<'a>>,
}

impl<'a> Finder<'a> {
    fn is_marker(&self, name: Name) -> bool {
        name.range == self.marker
    }

    fn has_marker(&self, names: &[Name]) -> bool {
        names.iter().any(|name| self.is_marker(*name))
    }

    /// 印のほかの名前。
    fn others(&self, names: impl IntoIterator<Item = Name>) -> Vec<&'a str> {
        let names = names.into_iter().filter(|name| !self.is_marker(*name));
        names.map(|name| self.tree.text(name)).collect()
    }

    fn found(&mut self, place: Place<'a>) {
        self.place = Some(place);
    }

    /// 名前の指すものが分からなくても、書き方だけで決まる場所。
    fn definition(&mut self, node: &'a Definition) {
        let is_type = |ty: &Option<Type>| {
            let name = ty.as_ref().and_then(Type::name);
            name.is_some_and(|name| name.range == self.marker)
        };
        let has_type = |nodes: &[InputValueDefinition]| nodes.iter().any(|node| is_type(&node.ty));
        let is_named = |name: Option<Name>| name.is_some_and(|name| name.range == self.marker);
        let of = |wanted| Place::Type {
            wanted,
            written: Vec::new(),
        };
        let place = match node {
            Definition::Operation(node) => {
                let mut variables = node.variables.iter();
                let is_found = variables.any(|variable| is_type(&variable.ty));
                is_found.then(|| of(Wanted::Input))
            }
            Definition::Fragment(node) => {
                is_named(node.type_condition).then_some(Place::Condition { owner: None })
            }
            Definition::Schema(node) => {
                let operations: Vec<_> = node.roots.iter().map(|root| root.operation).collect();
                if self.has_marker(&operations) {
                    let written = self.others(operations);
                    let words = OperationKind::ALL.map(OperationKind::keyword).into_iter();
                    let words = words.filter(|word| !written.contains(word));
                    Some(Place::Words(words.collect()))
                } else {
                    let is_found = node.roots.iter().any(|root| is_named(root.ty));
                    is_found.then(|| of(Wanted::Kind(TypeKind::Object)))
                }
            }
            Definition::Type(node) => {
                let list = |wanted, names: &[Name]| Place::Type {
                    wanted: Wanted::Kind(wanted),
                    written: self.others(names.iter().copied().chain(node.name)),
                };
                if is_named(node.name) {
                    let kind = Wanted::Kind(node.kind);
                    node.extend.map(|_| of(kind))
                } else if self.has_marker(&node.interfaces) {
                    Some(list(TypeKind::Interface, &node.interfaces))
                } else if self.has_marker(&node.members) {
                    Some(list(TypeKind::Object, &node.members))
                } else if node.fields.iter().any(|field| self.is_marker(field.name)) {
                    Some(Place::Member(node))
                } else if node.fields.iter().any(|field| is_type(&field.ty)) {
                    Some(of(Wanted::Output))
                } else {
                    let mut fields = node.fields.iter();
                    let is_found =
                        has_type(&node.inputs) || fields.any(|field| has_type(&field.arguments));
                    is_found.then(|| of(Wanted::Input))
                }
            }
            Definition::Directive(node) => {
                if is_named(node.name) {
                    node.extend.map(|_| Place::KnownDirective)
                } else if self.has_marker(&node.locations) {
                    let written = self.others(node.locations.iter().copied());
                    let all = DirectiveLocation::ALL.into_iter().map(|(_, name)| name);
                    let left = all.filter(|name| !written.contains(name));
                    Some(Place::Words(left.collect()))
                } else {
                    has_type(&node.arguments).then(|| of(Wanted::Input))
                }
            }
        };
        self.place = place;
    }
}

impl<'a> Visitor<'a> for Finder<'a> {
    fn name(&mut self, occurrence: Occurrence<'a>) {
        // ほかで場所の決まらない名前は、新しく付けるもの。
        if occurrence.range == self.marker && self.place.is_none() {
            self.found(Place::Nothing);
        }
    }

    fn selections(&mut self, set: &'a SelectionSet, owner: Option<&'a str>) {
        for selection in &set.selections {
            let (name, place) = match selection {
                Selection::Field(node) => {
                    let is_aliased = node.alias.is_some();
                    (node.name, Place::Selection { owner, is_aliased })
                }
                Selection::Spread(node) => (node.name, Place::Spread { owner }),
                Selection::Inline(node) => (node.type_condition, Place::Condition { owner }),
            };
            if name.is_some_and(|name| self.is_marker(name)) {
                self.found(place);
            }
        }
    }

    fn arguments(
        &mut self,
        node: &'a Arguments,
        owner: ArgumentOwner<'a>,
        _declared: Option<&'a [InputSummary]>,
    ) {
        let names: Vec<_> = node.items.iter().map(|item| item.name).collect();
        if self.has_marker(&names) {
            let written = self.others(names);
            self.found(Place::Argument { owner, written });
        }
    }

    fn value(&mut self, value: &'a Value, slot: Option<&Slot<'a>>) {
        let found = |is_variable| Place::Value {
            slot: slot.cloned(),
            is_variable,
            is_constant: false,
        };
        match value {
            Value::Enum(name) if self.is_marker(*name) => self.found(found(false)),
            Value::Variable(node) if node.name.is_some_and(|name| self.is_marker(name)) => {
                self.found(found(true));
            }
            Value::Object(node) => {
                let names: Vec<_> = node.fields.iter().map(|field| field.name).collect();
                if self.has_marker(&names) {
                    let written = self.others(names);
                    self.found(match slot {
                        Some(slot) => Place::InputField {
                            owner: slot.name,
                            written,
                        },
                        None => Place::Nothing,
                    });
                }
            }
            _ => {}
        }
    }

    fn directives(&mut self, nodes: &'a [Directive], location: DirectiveLocation) {
        let names: Vec<_> = nodes.iter().filter_map(|node| node.name).collect();
        if self.has_marker(&names) {
            let written = self.others(names);
            self.found(Place::Directive { location, written });
        }
    }
}

/// 印が木に残らなかった場所。決まった単語だけを書ける。
fn lost<'a>(marked: &Marked, definitions: &[Definition]) -> Place<'a> {
    let at = marked.marker.start;
    let Some(previous) = marked.previous else {
        return Place::Words(definition_words(definitions, false));
    };
    let nodes = marked.tree.document.definitions.iter();
    let node = nodes.rev().find(|node| node.range().start < at);
    // 前の字句が、定義の終わりか。違えば、どの定義にも入らなかったもの。
    let ends_node = node.is_some_and(|node| node.range().end == previous.range.end);
    if node.is_some_and(|node| node.range().end > at) {
        return Place::Nothing;
    }
    if !ends_node {
        let is_string = matches!(previous.kind, Kind::String | Kind::BlockString);
        return match previous.range.of(&marked.tree.source) {
            "extend" => {
                let types = TypeKind::ALL.map(TypeKind::keyword).into_iter();
                Place::Words(types.chain(["schema", "directive"]).collect())
            }
            _ if is_string || marked.starts_line => {
                Place::Words(definition_words(definitions, is_string))
            }
            _ => Place::Nothing,
        };
    }
    let mut words = Vec::new();
    let is_complete = match node {
        Some(Definition::Operation(node)) => node.selection_set.is_some(),
        Some(Definition::Fragment(node)) => {
            if node.name.is_some() && node.type_condition.is_none() && node.directives.is_empty() {
                words.push("on");
            }
            node.selection_set.is_some()
        }
        Some(Definition::Schema(node)) => node.body.is_some() || node.extend.is_some(),
        Some(Definition::Type(node)) => {
            let implements = matches!(node.kind, TypeKind::Object | TypeKind::Interface);
            let is_named = node.name.is_some_and(|name| name.range == previous.range);
            if implements && is_named {
                words.push("implements");
            }
            node.name.is_some()
        }
        Some(Definition::Directive(node)) => {
            if node.extend.is_none() && node.name.is_some() && node.on.is_none() {
                words.extend(node.repeatable.is_none().then_some("repeatable"));
                words.push("on");
            }
            node.extend.is_some() || !node.locations.is_empty()
        }
        None => true,
    };
    if is_complete && (marked.starts_line || previous.kind == Kind::BraceR) {
        words.extend(definition_words(definitions, false));
    }
    Place::Words(words)
}

/// 定義の始まりの単語。文書にある側（クエリかスキーマ）のものを先にする。
fn definition_words(definitions: &[Definition], is_described: bool) -> Vec<&'static str> {
    let operations = OperationKind::ALL.map(OperationKind::keyword).into_iter();
    let operations = operations.chain(["fragment"]);
    let types = ["type", "input", "enum", "interface", "union", "scalar"].into_iter();
    // 拡張には、説明を付けられない。
    let extend = (!is_described).then_some("extend");
    let types = types.chain(extend).chain(["schema", "directive"]);
    let is_executable =
        |node: &Definition| matches!(node, Definition::Operation(_) | Definition::Fragment(_));
    if definitions.iter().all(is_executable) {
        operations.chain(types).collect()
    } else {
        types.chain(operations).collect()
    }
}
