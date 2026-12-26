//! 構文木に書かれた名前が、何を指すか。
//!
//! 定義・ホバー・参照・色分けは、どれもここで見つけた [`Occurrence`] から答える。名前の読み方の規則を、
//! 機能ごとに書かない。

use crate::frameworks::hides_field;
use crate::index::{FieldSummary, InputSummary, Schema, TypeRef};
use crate::syntax::Tree;
use crate::syntax::ast::*;
use crate::text::TextRange;

/// 名前の指すもの。`owner` が分からなければ `None`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Symbol<'a> {
    Type(&'a str),
    /// type か interface のフィールド。`owner` は、書かれた所の型。フィールドの宣言が、`owner` の実装する
    /// interface にもあることがある。
    Field {
        owner: Option<&'a str>,
        name: &'a str,
    },
    Argument {
        owner: ArgumentOwner<'a>,
        name: &'a str,
    },
    /// input のフィールド。
    InputField {
        owner: Option<&'a str>,
        name: &'a str,
    },
    EnumValue {
        owner: Option<&'a str>,
        name: &'a str,
    },
    Directive(&'a str),
    Fragment(&'a str),
    Operation(&'a str),
    /// `definition` は、変数の書かれた操作かフラグメントの始まり。
    Variable {
        definition: u32,
        name: &'a str,
    },
    /// 結果の中の別名。
    Alias(&'a str),
}

impl<'a> Symbol<'a> {
    #[must_use]
    pub fn name(self) -> &'a str {
        match self {
            Self::Type(name)
            | Self::Directive(name)
            | Self::Fragment(name)
            | Self::Operation(name)
            | Self::Alias(name)
            | Self::Field { name, .. }
            | Self::Argument { name, .. }
            | Self::InputField { name, .. }
            | Self::EnumValue { name, .. }
            | Self::Variable { name, .. } => name,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArgumentOwner<'a> {
    Field {
        owner: Option<&'a str>,
        field: &'a str,
    },
    Directive(&'a str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occurrence<'a> {
    /// 名前の範囲。変数の `$` とディレクティブの `@` は含まない。
    pub range: TextRange,
    pub symbol: Symbol<'a>,
    /// 宣言か。`extend` の後の名前は、宣言でない。
    pub is_definition: bool,
}

/// `tree` に書かれたすべての名前を、書かれた順に `found` に渡す。
///
/// 宣言が重なって食い違うときは、初めのものの型とみなす。
pub fn walk<'a>(tree: &'a Tree, schema: &'a Schema, found: impl FnMut(Occurrence<'a>)) {
    walk_as(Reading::First, tree, schema, found);
}

/// [`walk`] と同じだが、`owner` は、確かに分かるときだけ書く。
pub fn walk_certain<'a>(tree: &'a Tree, schema: &'a Schema, found: impl FnMut(Occurrence<'a>)) {
    walk_as(Reading::Certain, tree, schema, found);
}

fn walk_as<'a>(
    reading: Reading,
    tree: &'a Tree,
    schema: &'a Schema,
    found: impl FnMut(Occurrence<'a>),
) {
    let mut walker = Walker {
        reading,
        tree,
        schema,
        found,
        definition: 0,
    };
    for definition in &tree.document.definitions {
        walker.definition = definition.range().start;
        walker.definition(definition);
    }
}

/// 重なった宣言の読み方。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// 初めの 1 つ。
    First,
    /// 食い違うものと、書かれたとおりでないものは、分からないとする。
    Certain,
}

/// 重なった宣言の、どれもが指す型の名前。食い違うか、型のないものがあれば `None`。
#[must_use]
pub fn agreed<'a>(types: impl IntoIterator<Item = Option<&'a TypeRef>>) -> Option<&'a str> {
    let mut types = types.into_iter().map(|ty| ty.map(|ty| &*ty.name));
    let first = types.next()??;
    types.all(|other| other == Some(first)).then_some(first)
}

/// 操作のルートの型になりうるものの名前。1 つなら確か。
///
/// `schema` に書いていなくても、決まった名前の型があれば含める。別のスキーマのものかもしれない。
#[must_use]
pub fn possible_roots(schema: &Schema, kind: OperationKind) -> Vec<&str> {
    let roots = schema
        .schemas()
        .iter()
        .flat_map(|(_, schema)| &schema.roots);
    let roots = roots.filter(|(known, _)| *known == kind);
    let mut names: Vec<&str> = roots.map(|(_, root)| &*root.name).collect();
    let default = schema.ty(kind.default_type());
    names.extend(
        default
            .filter(|entry| entry.kind() == TypeKind::Object)
            .map(|entry| &**entry.name()),
    );
    names.sort_unstable();
    names.dedup();
    names
}

/// 型 `owner` のフィールド `name` の宣言のすべてが指す、結果の型の名前。
#[must_use]
pub fn certain_field_type<'a>(schema: &'a Schema, owner: &str, name: &str) -> Option<&'a str> {
    agreed(schema.fields_named(owner, name).map(|(_, field)| {
        let is_as_written = !field.is_rewritten;
        field.ty.as_ref().filter(|_| is_as_written)
    }))
}

/// スキーマにないディレクティブが付いていて、フィールドを照合できないか。
#[must_use]
pub fn is_hidden(directives: &[Directive], tree: &Tree, schema: &Schema) -> bool {
    let names = directives.iter().filter_map(|node| node.name);
    let mut names = names.map(|name| tree.text(name));
    names.any(|name| schema.directive(name).is_empty() && hides_field(name))
}

/// カーソル `offset` にある名前。
#[must_use]
pub fn at<'a>(tree: &'a Tree, schema: &'a Schema, offset: u32) -> Option<Occurrence<'a>> {
    let mut hit = None;
    walk(tree, schema, |occurrence| {
        // 続けて書かれた名前の境では、始まる方を選ぶ。
        if occurrence.range.touches(offset) && (hit.is_none() || occurrence.range.start == offset) {
            hit = Some(occurrence);
        }
    });
    hit
}

struct Walker<'a, F> {
    reading: Reading,
    tree: &'a Tree,
    schema: &'a Schema,
    found: F,
    definition: u32,
}

impl<'a, F: FnMut(Occurrence<'a>)> Walker<'a, F> {
    fn emit(&mut self, name: Name, symbol: Symbol<'a>, is_definition: bool) {
        (self.found)(Occurrence {
            range: name.range,
            symbol,
            is_definition,
        });
    }

    fn type_name(&mut self, name: Name) -> &'a str {
        let text = self.tree.text(name);
        self.emit(name, Symbol::Type(text), false);
        text
    }

    /// 返すのは、いちばん内側の型の名前。
    fn ty(&mut self, ty: Option<&Type>) -> Option<&'a str> {
        ty.and_then(Type::name).map(|name| self.type_name(name))
    }

    fn definition(&mut self, definition: &'a Definition) {
        match definition {
            Definition::Operation(node) => {
                if let Some(name) = node.name {
                    let symbol = Symbol::Operation(self.tree.text(name));
                    self.emit(name, symbol, true);
                }
                for variable in &node.variables {
                    self.variable(variable.variable, true);
                    let ty = self.ty(variable.ty.as_ref());
                    self.value(variable.default.as_ref(), ty);
                    self.directives(&variable.directives);
                }
                self.directives(&node.directives);
                let root = match self.reading {
                    Reading::First => self.schema.root(node.kind).map(|name| &**name),
                    Reading::Certain => match *possible_roots(self.schema, node.kind) {
                        [root] => Some(root),
                        _ => None,
                    },
                };
                self.selection_set(node.selection_set.as_ref(), root);
            }
            Definition::Fragment(node) => {
                if let Some(name) = node.name {
                    let symbol = Symbol::Fragment(self.tree.text(name));
                    self.emit(name, symbol, true);
                }
                let owner = node.type_condition.map(|name| self.type_name(name));
                self.directives(&node.directives);
                self.selection_set(node.selection_set.as_ref(), owner);
            }
            Definition::Schema(node) => {
                self.directives(&node.directives);
                for root in &node.roots {
                    if let Some(name) = root.ty {
                        self.type_name(name);
                    }
                }
            }
            Definition::Type(node) => self.type_definition(node),
            Definition::Directive(node) => {
                let Some(name) = node.name else {
                    return;
                };
                let text = self.tree.text(name);
                self.emit(name, Symbol::Directive(text), node.extend.is_none());
                self.argument_definitions(&node.arguments, ArgumentOwner::Directive(text));
                self.directives(&node.directives);
            }
        }
    }

    fn type_definition(&mut self, node: &'a TypeDefinition) {
        let owner = node.name.map(|name| {
            let text = self.tree.text(name);
            self.emit(name, Symbol::Type(text), node.extend.is_none());
            text
        });
        for name in &node.interfaces {
            self.type_name(*name);
        }
        self.directives(&node.directives);
        for field in &node.fields {
            let name = self.tree.text(field.name);
            self.emit(field.name, Symbol::Field { owner, name }, true);
            let field_owner = ArgumentOwner::Field { owner, field: name };
            self.argument_definitions(&field.arguments, field_owner);
            self.ty(field.ty.as_ref());
            self.directives(&field.directives);
        }
        for input in &node.inputs {
            let name = self.tree.text(input.name);
            self.emit(input.name, Symbol::InputField { owner, name }, true);
            self.input_value(input);
        }
        for value in &node.values {
            let name = self.tree.text(value.name);
            self.emit(value.name, Symbol::EnumValue { owner, name }, true);
            self.directives(&value.directives);
        }
        for name in &node.members {
            self.type_name(*name);
        }
    }

    fn argument_definitions(
        &mut self,
        nodes: &'a [InputValueDefinition],
        owner: ArgumentOwner<'a>,
    ) {
        for node in nodes {
            let name = self.tree.text(node.name);
            self.emit(node.name, Symbol::Argument { owner, name }, true);
            self.input_value(node);
        }
    }

    /// 名前の後ろ。
    fn input_value(&mut self, node: &'a InputValueDefinition) {
        let ty = self.ty(node.ty.as_ref());
        self.value(node.default.as_ref(), ty);
        self.directives(&node.directives);
    }

    fn selection_set(&mut self, set: Option<&'a SelectionSet>, owner: Option<&'a str>) {
        for selection in set.iter().flat_map(|set| &set.selections) {
            match selection {
                Selection::Field(node) => self.field(node, owner),
                Selection::Spread(node) => {
                    if let Some(name) = node.name {
                        let symbol = Symbol::Fragment(self.tree.text(name));
                        self.emit(name, symbol, false);
                    }
                    self.directives(&node.directives);
                }
                Selection::Inline(node) => {
                    let condition = node.type_condition.map(|name| self.type_name(name));
                    self.directives(&node.directives);
                    // `on` だけが書かれていれば、型は分からない。
                    let inner = if node.on.is_some() { condition } else { owner };
                    let inner = inner.filter(|_| self.is_checked(&node.directives));
                    self.selection_set(node.selection_set.as_ref(), inner);
                }
            }
        }
    }

    fn field(&mut self, node: &'a Field, owner: Option<&'a str>) {
        if let Some(alias) = node.alias {
            let symbol = Symbol::Alias(self.tree.text(alias));
            self.emit(alias, symbol, true);
        }
        let Some(name) = node.name else {
            return self.selection_set(node.selection_set.as_ref(), None);
        };
        let text = self.tree.text(name);
        let owner = owner.filter(|_| self.is_checked(&node.directives));
        self.emit(name, Symbol::Field { owner, name: text }, false);
        let declared = self.fields(owner, text);
        let field_owner = ArgumentOwner::Field { owner, field: text };
        let inputs = declared.iter().map(|field| &*field.arguments);
        self.arguments(&node.arguments, field_owner, &inputs.collect::<Vec<_>>());
        self.directives(&node.directives);
        let ty = match self.reading {
            Reading::First => agreed(declared.iter().map(|field| field.ty.as_ref())),
            Reading::Certain => {
                owner.and_then(|owner| certain_field_type(self.schema, owner, text))
            }
        };
        self.selection_set(node.selection_set.as_ref(), ty);
    }

    /// 選んだフィールドを、スキーマと照合できるか。
    fn is_checked(&self, directives: &[Directive]) -> bool {
        self.reading == Reading::First || !is_hidden(directives, self.tree, self.schema)
    }

    /// 読む宣言。[`Reading::First`] なら、多くても 1 つ。
    fn read<T>(&self, all: impl Iterator<Item = T>) -> Vec<T> {
        all.take(match self.reading {
            Reading::First => 1,
            Reading::Certain => usize::MAX,
        })
        .collect()
    }

    fn fields(&self, owner: Option<&'a str>, name: &'a str) -> Vec<&'a FieldSummary> {
        let schema = self.schema;
        let all = owner.into_iter();
        let all = all.flat_map(|owner| schema.fields_named(owner, name));
        self.read(all.map(|(_, field)| field))
    }

    /// 型 `name` の種類。
    fn kind(&self, name: Option<&str>) -> Option<TypeKind> {
        let entry = self.schema.ty(name?)?;
        (self.reading == Reading::First || entry.has_one_kind()).then(|| entry.kind())
    }

    fn directives(&mut self, nodes: &'a [Directive]) {
        for node in nodes {
            let Some(name) = node.name else {
                continue;
            };
            let text = self.tree.text(name);
            self.emit(name, Symbol::Directive(text), false);
            let schema = self.schema;
            let declared = schema.directive(text).iter();
            let inputs = self.read(declared.map(|declared| &*declared.item.arguments));
            self.arguments(&node.arguments, ArgumentOwner::Directive(text), &inputs);
        }
    }

    /// `declared` は、宣言ごとの引数。
    fn arguments(
        &mut self,
        node: &'a Arguments,
        owner: ArgumentOwner<'a>,
        declared: &[&'a [InputSummary]],
    ) {
        for argument in &node.items {
            let name = self.tree.text(argument.name);
            self.emit(argument.name, Symbol::Argument { owner, name }, false);
            let inputs = declared.iter().copied().flatten();
            let inputs = inputs.filter(|input| *input.name == *name);
            let ty = agreed(inputs.map(|input| input.ty.as_ref()));
            self.value(argument.value.as_ref(), ty);
        }
    }

    fn variable(&mut self, node: Variable, is_definition: bool) {
        if let Some(name) = node.name {
            let symbol = Symbol::Variable {
                definition: self.definition,
                name: self.tree.text(name),
            };
            self.emit(name, symbol, is_definition);
        }
    }

    /// `ty` は、値の型の、リストと `!` を外した名前。
    fn value(&mut self, value: Option<&'a Value>, ty: Option<&'a str>) {
        match value {
            Some(Value::Variable(node)) => self.variable(*node, false),
            Some(Value::Enum(name)) => {
                let is_enum = self.kind(ty) == Some(TypeKind::Enum);
                let symbol = Symbol::EnumValue {
                    owner: ty.filter(|_| is_enum),
                    name: self.tree.text(*name),
                };
                self.emit(*name, symbol, false);
            }
            Some(Value::List(list)) => {
                for item in &list.items {
                    self.value(Some(item), ty);
                }
            }
            Some(Value::Object(object)) => {
                let is_input = self.kind(ty) == Some(TypeKind::Input);
                let owner = ty.filter(|_| is_input);
                for field in &object.fields {
                    let name = self.tree.text(field.name);
                    self.emit(field.name, Symbol::InputField { owner, name }, false);
                    let entry = owner.and_then(|owner| self.schema.ty(owner));
                    let inputs = entry.into_iter().flat_map(|entry| entry.inputs());
                    let inputs = self.read(inputs.filter(|(_, input)| *input.name == *name));
                    let ty = agreed(inputs.iter().map(|(_, input)| input.ty.as_ref()));
                    self.value(field.value.as_ref(), ty);
                }
            }
            _ => {}
        }
    }
}
