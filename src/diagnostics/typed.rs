//! 書かれた所の、確かな型。
//!
//! 名前が何を指すかは [`crate::resolve`] が読む。ここでは、値や選択の全体を、それを受け取る宣言と組にする。

use crate::index::{FieldSummary, Schema, TypeView};
use crate::resolve::{certain_field_type, is_hidden, possible_roots};
use crate::syntax::Tree;
use crate::syntax::ast::*;

/// 選んだフィールド。
pub struct FieldSite<'a> {
    pub node: &'a Field,
    /// `node` の名前の文字列。
    pub name: &'a str,
    /// 書かれた所の型の名前。
    pub owner: Option<&'a str>,
    /// 重なった宣言のすべて。分からないか、なければ空。
    pub declared: Vec<&'a FieldSummary>,
}

/// 値が満たすべきもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expected<'a> {
    pub ty: TypeView<'a>,
    /// 引数か input のフィールドに、既定の値があるか。
    pub has_default: bool,
    /// `@oneOf` の input のフィールドの値か。
    pub in_one_of: bool,
}

impl<'a> Expected<'a> {
    pub fn plain(ty: TypeView<'a>) -> Self {
        Self {
            ty,
            has_default: false,
            in_one_of: false,
        }
    }
}

/// 引数か、既定の値。
pub struct Position<'a> {
    pub value: &'a Value,
    /// 重なった宣言ごとのもの。分からなければ空。同じものは 1 つにする。
    pub expected: Vec<Expected<'a>>,
}

pub enum Site<'a> {
    Field(FieldSite<'a>),
    Spread {
        node: &'a FragmentSpread,
        owner: Option<&'a str>,
    },
    Inline {
        node: &'a InlineFragment,
        owner: Option<&'a str>,
    },
    /// 1 か所に付いたディレクティブ。
    Directives {
        nodes: &'a [Directive],
        location: DirectiveLocation,
    },
    Value(Position<'a>),
}

/// `definition` の中を、書かれた順に `found` に渡す。
pub fn visit<'a>(
    tree: &'a Tree,
    schema: &'a Schema,
    definition: &'a Definition,
    found: &mut dyn FnMut(Site<'a>),
) {
    let mut visitor = Visitor {
        tree,
        schema,
        found,
    };
    match definition {
        Definition::Operation(node) => visitor.operation(node),
        Definition::Fragment(node) => visitor.fragment(node),
        Definition::Schema(node) => {
            visitor.directives(&node.directives, DirectiveLocation::Schema);
        }
        Definition::Type(node) => visitor.type_definition(node),
        Definition::Directive(node) => {
            visitor.inputs(&node.arguments, DirectiveLocation::ArgumentDefinition);
            visitor.directives(&node.directives, DirectiveLocation::DirectiveDefinition);
        }
    }
}

/// [`visit`] の、フラグメント 1 つだけのもの。
pub fn visit_fragment<'a>(
    tree: &'a Tree,
    schema: &'a Schema,
    node: &'a Fragment,
    found: &mut dyn FnMut(Site<'a>),
) {
    let mut visitor = Visitor {
        tree,
        schema,
        found,
    };
    visitor.fragment(node);
}

/// 同じものを 1 つにした、重なった宣言の求めるもの。型のない宣言があれば、分からないので空。
pub fn merged<'a>(all: impl Iterator<Item = Option<Expected<'a>>>) -> Vec<Expected<'a>> {
    let mut found = Vec::new();
    for expected in all {
        let Some(expected) = expected else {
            return Vec::new();
        };
        if !found.contains(&expected) {
            found.push(expected);
        }
    }
    found
}

struct Visitor<'a, 'f> {
    tree: &'a Tree,
    schema: &'a Schema,
    found: &'f mut dyn FnMut(Site<'a>),
}

impl<'a> Visitor<'a, '_> {
    fn operation(&mut self, node: &'a Operation) {
        for variable in &node.variables {
            // 変数の型は構文木にだけあり、値の形は `values` が別に調べる。
            self.directives(&variable.directives, DirectiveLocation::VariableDefinition);
        }
        self.directives(&node.directives, DirectiveLocation::of_operation(node.kind));
        let root = match *possible_roots(self.schema, node.kind) {
            [root] => Some(root),
            _ => None,
        };
        self.selections(node.selection_set.as_ref(), root);
    }

    fn fragment(&mut self, node: &'a Fragment) {
        self.directives(&node.directives, DirectiveLocation::FragmentDefinition);
        let owner = node.type_condition.map(|name| self.tree.text(name));
        self.selections(node.selection_set.as_ref(), owner);
    }

    fn type_definition(&mut self, node: &'a TypeDefinition) {
        self.directives(&node.directives, DirectiveLocation::of_type(node.kind));
        for field in &node.fields {
            self.inputs(&field.arguments, DirectiveLocation::ArgumentDefinition);
            self.directives(&field.directives, DirectiveLocation::FieldDefinition);
        }
        self.inputs(&node.inputs, DirectiveLocation::InputFieldDefinition);
        for value in &node.values {
            self.directives(&value.directives, DirectiveLocation::EnumValue);
        }
    }

    /// 引数か input のフィールドの宣言。既定の値は `values` が別に調べる。
    fn inputs(&mut self, nodes: &'a [InputValueDefinition], location: DirectiveLocation) {
        for node in nodes {
            self.directives(&node.directives, location);
        }
    }

    fn selections(&mut self, set: Option<&'a SelectionSet>, owner: Option<&'a str>) {
        for selection in set.iter().flat_map(|set| &set.selections) {
            match selection {
                Selection::Field(node) => self.field(node, owner),
                Selection::Spread(node) => {
                    (self.found)(Site::Spread { node, owner });
                    self.directives(&node.directives, DirectiveLocation::FragmentSpread);
                }
                Selection::Inline(node) => {
                    (self.found)(Site::Inline { node, owner });
                    self.directives(&node.directives, DirectiveLocation::InlineFragment);
                    let condition = node.type_condition.map(|name| self.tree.text(name));
                    let inner = if node.on.is_some() { condition } else { owner };
                    let inner = inner.filter(|_| self.is_checked(&node.directives));
                    self.selections(node.selection_set.as_ref(), inner);
                }
            }
        }
    }

    fn is_checked(&self, directives: &[Directive]) -> bool {
        !is_hidden(directives, self.tree, self.schema)
    }

    fn field(&mut self, node: &'a Field, owner: Option<&'a str>) {
        let schema = self.schema;
        let owner = owner.filter(|_| self.is_checked(&node.directives));
        let name = node.name.map_or("", |name| self.tree.text(name));
        let declared = owner.into_iter();
        let declared = declared.flat_map(|owner| schema.fields_named(owner, name));
        let declared: Vec<_> = declared.map(|(_, field)| field).collect();
        let inputs: Vec<_> = declared.iter().map(|field| &*field.arguments).collect();
        (self.found)(Site::Field(FieldSite {
            node,
            name,
            owner,
            declared,
        }));
        self.arguments(&node.arguments, &inputs);
        self.directives(&node.directives, DirectiveLocation::Field);
        let inner = owner.and_then(|owner| certain_field_type(schema, owner, name));
        self.selections(node.selection_set.as_ref(), inner);
    }

    fn directives(&mut self, nodes: &'a [Directive], location: DirectiveLocation) {
        if nodes.is_empty() {
            return;
        }
        (self.found)(Site::Directives { nodes, location });
        for node in nodes {
            let name = node.name.map_or("", |name| self.tree.text(name));
            let declared = self.schema.directive(name).iter();
            let inputs: Vec<_> = declared.map(|declared| &*declared.item.arguments).collect();
            self.arguments(&node.arguments, &inputs);
        }
    }

    /// `declared` は、宣言ごとの引数。
    fn arguments(&mut self, node: &'a Arguments, declared: &[&'a [crate::index::InputSummary]]) {
        for argument in &node.items {
            let Some(value) = &argument.value else {
                continue;
            };
            let name = self.tree.text(argument.name);
            let inputs = declared.iter().copied().flatten();
            let inputs = inputs.filter(|input| *input.name == *name);
            let expected = merged(inputs.map(|input| {
                Some(Expected {
                    ty: input.ty.as_ref()?.view(),
                    has_default: input.default.is_some(),
                    in_one_of: false,
                })
            }));
            (self.found)(Site::Value(Position { value, expected }));
        }
    }
}
