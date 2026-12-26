//! 構文木に書かれた名前が、何を指すか。
//!
//! 定義・ホバー・参照・色分けは、どれもここで見つけた [`Occurrence`] から答える。名前の読み方の規則を、
//! 機能ごとに書かない。

use std::borrow::Cow;

use crate::frameworks::hides_field;
use crate::index::{FieldSummary, InputSummary, Schema, TypeRef, Wrapper, unwrapped};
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

    /// 持ち主の型。引数では、フィールドの持ち主。
    #[must_use]
    pub fn owner(self) -> Option<&'a str> {
        match self {
            Self::Field { owner, .. }
            | Self::InputField { owner, .. }
            | Self::EnumValue { owner, .. }
            | Self::Argument {
                owner: ArgumentOwner::Field { owner, .. },
                ..
            } => owner,
            _ => None,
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

/// 値の入る所の型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot<'a> {
    /// リストと `!` を外した名前。
    pub name: &'a str,
    /// 外側から順の、リストと `!`。
    pub wrappers: Cow<'a, [Wrapper]>,
    /// 書かなければ、既定の値が使われる。
    pub has_default: bool,
    /// `@oneOf` の input のフィールド。`null` にできない。
    pub is_one_of: bool,
}

impl<'a> Slot<'a> {
    fn declared(input: &'a InputSummary) -> Option<Self> {
        let TypeRef { name, wrappers, .. } = input.ty.as_ref()?;
        Some(Self {
            name,
            wrappers: Cow::Borrowed(wrappers),
            has_default: input.default.is_some(),
            is_one_of: false,
        })
    }

    /// 既定の値を書く所。
    fn default_of(tree: &'a Tree, ty: Option<&Type>) -> Option<Self> {
        let (name, wrappers) = unwrapped(ty?)?;
        Some(Self {
            name: tree.text(name),
            wrappers: wrappers.into(),
            has_default: false,
            is_one_of: false,
        })
    }

    /// 値がリストのときの、中の値の入る所。
    fn item(&self) -> Self {
        let list = self.wrappers.iter().position(|w| *w == Wrapper::List);
        let inner = list.map_or(&[][..], |list| &self.wrappers[list + 1..]);
        Self {
            name: self.name,
            wrappers: inner.to_vec().into(),
            has_default: false,
            is_one_of: false,
        }
    }

    /// `null` を書けないか。
    #[must_use]
    pub fn is_non_null(&self) -> bool {
        self.is_one_of || self.wrappers.first() == Some(&Wrapper::NonNull)
    }
}

/// 構文木をたどって見つけたものを、書かれた順に受け取る。名前だけでよければ [`walk`] を使う。
pub trait Visitor<'a> {
    fn name(&mut self, occurrence: Occurrence<'a>);

    /// 選択 `{ … }`。`owner` は、選ばれる型。
    fn selections(&mut self, _set: &'a SelectionSet, _owner: Option<&'a str>) {}

    /// フィールドかディレクティブに書いた引数。`declared` は、宣言されたもの。
    fn arguments(
        &mut self,
        _node: &'a Arguments,
        _owner: ArgumentOwner<'a>,
        _declared: Option<&'a [InputSummary]>,
    ) {
    }

    /// 値。リストとオブジェクトの中の値も、別に渡す。
    fn value(&mut self, _value: &'a Value, _slot: Option<&Slot<'a>>) {}

    /// 1 か所に続けて書いたディレクティブ。
    fn directives(&mut self, _nodes: &'a [Directive], _location: DirectiveLocation) {}
}

struct Names<F>(F);

impl<'a, F: FnMut(Occurrence<'a>)> Visitor<'a> for Names<F> {
    fn name(&mut self, occurrence: Occurrence<'a>) {
        self.0(occurrence);
    }
}

/// `tree` に書かれたすべての名前を、書かれた順に `found` に渡す。
///
/// 宣言が重なって食い違うときは、初めのものの型とみなす。
pub fn walk<'a>(tree: &'a Tree, schema: &'a Schema, found: impl FnMut(Occurrence<'a>)) {
    visit(tree, schema, &mut Names(found));
}

/// [`walk`] と同じだが、`owner` は、確かに分かるときだけ書く。
pub fn walk_certain<'a>(tree: &'a Tree, schema: &'a Schema, found: impl FnMut(Occurrence<'a>)) {
    visit_as(Reading::Certain, tree, schema, &mut Names(found));
}

/// `tree` に書かれたすべてのものを、書かれた順に `found` に渡す。
pub fn visit<'a>(tree: &'a Tree, schema: &'a Schema, found: &mut dyn Visitor<'a>) {
    visit_as(Reading::First, tree, schema, found);
}

fn visit_as<'a>(reading: Reading, tree: &'a Tree, schema: &'a Schema, found: &mut dyn Visitor<'a>) {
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

/// 操作のルートの型。1 つに決まらなければ `None`。
#[must_use]
pub fn certain_root(schema: &Schema, kind: OperationKind) -> Option<&str> {
    match *possible_roots(schema, kind) {
        [root] => Some(root),
        _ => None,
    }
}

/// 操作のルートの型になりうるものの名前。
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

/// 訪ねる側は `dyn` で受ける。型引数にすると、呼ぶ所の数だけ全体が複製される。
struct Walker<'a, 'v> {
    reading: Reading,
    tree: &'a Tree,
    schema: &'a Schema,
    found: &'v mut dyn Visitor<'a>,
    definition: u32,
}

impl<'a> Walker<'a, '_> {
    fn emit(&mut self, name: Name, symbol: Symbol<'a>, is_definition: bool) {
        self.found.name(Occurrence {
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

    fn ty(&mut self, ty: Option<&Type>) {
        if let Some(name) = ty.and_then(Type::name) {
            self.type_name(name);
        }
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
                    self.ty(variable.ty.as_ref());
                    let slot = Slot::default_of(self.tree, variable.ty.as_ref());
                    self.value(variable.default.as_ref(), slot);
                    let location = DirectiveLocation::VariableDefinition;
                    self.directives(&variable.directives, location);
                }
                let location = DirectiveLocation::of_operation(node.kind);
                self.directives(&node.directives, location);
                let root = match self.reading {
                    Reading::First => self.schema.root(node.kind).map(|name| &**name),
                    Reading::Certain => certain_root(self.schema, node.kind),
                };
                self.selection_set(node.selection_set.as_ref(), root);
            }
            Definition::Fragment(node) => {
                if let Some(name) = node.name {
                    let symbol = Symbol::Fragment(self.tree.text(name));
                    self.emit(name, symbol, true);
                }
                let owner = node.type_condition.map(|name| self.type_name(name));
                self.directives(&node.directives, DirectiveLocation::FragmentDefinition);
                self.selection_set(node.selection_set.as_ref(), owner);
            }
            Definition::Schema(node) => {
                self.directives(&node.directives, DirectiveLocation::Schema);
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
                self.directives(&node.directives, DirectiveLocation::DirectiveDefinition);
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
        self.directives(&node.directives, DirectiveLocation::of_type(node.kind));
        for field in &node.fields {
            let name = self.tree.text(field.name);
            self.emit(field.name, Symbol::Field { owner, name }, true);
            let field_owner = ArgumentOwner::Field { owner, field: name };
            self.argument_definitions(&field.arguments, field_owner);
            self.ty(field.ty.as_ref());
            self.directives(&field.directives, DirectiveLocation::FieldDefinition);
        }
        for input in &node.inputs {
            let name = self.tree.text(input.name);
            self.emit(input.name, Symbol::InputField { owner, name }, true);
            self.input_value(input, DirectiveLocation::InputFieldDefinition);
        }
        for value in &node.values {
            let name = self.tree.text(value.name);
            self.emit(value.name, Symbol::EnumValue { owner, name }, true);
            self.directives(&value.directives, DirectiveLocation::EnumValue);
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
            self.input_value(node, DirectiveLocation::ArgumentDefinition);
        }
    }

    /// 名前の後ろ。
    fn input_value(&mut self, node: &'a InputValueDefinition, location: DirectiveLocation) {
        self.ty(node.ty.as_ref());
        let slot = Slot::default_of(self.tree, node.ty.as_ref());
        self.value(node.default.as_ref(), slot);
        self.directives(&node.directives, location);
    }

    fn selection_set(&mut self, set: Option<&'a SelectionSet>, owner: Option<&'a str>) {
        if let Some(set) = set {
            self.found.selections(set, owner);
        }
        for selection in set.iter().flat_map(|set| &set.selections) {
            match selection {
                Selection::Field(node) => self.field(node, owner),
                Selection::Spread(node) => {
                    if let Some(name) = node.name {
                        let symbol = Symbol::Fragment(self.tree.text(name));
                        self.emit(name, symbol, false);
                    }
                    self.directives(&node.directives, DirectiveLocation::FragmentSpread);
                }
                Selection::Inline(node) => {
                    let condition = node.type_condition.map(|name| self.type_name(name));
                    self.directives(&node.directives, DirectiveLocation::InlineFragment);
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
        self.directives(&node.directives, DirectiveLocation::Field);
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

    /// 宣言 `inputs` の値の入る所。指す型が食い違えば `None`。
    fn slot(inputs: &[&'a InputSummary]) -> Option<Slot<'a>> {
        agreed(inputs.iter().map(|input| input.ty.as_ref()))?;
        Slot::declared(inputs.first()?)
    }

    fn directives(&mut self, nodes: &'a [Directive], location: DirectiveLocation) {
        if !nodes.is_empty() {
            self.found.directives(nodes, location);
        }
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
        if node.range.is_some() {
            self.found.arguments(node, owner, declared.first().copied());
        }
        for argument in &node.items {
            let name = self.tree.text(argument.name);
            self.emit(argument.name, Symbol::Argument { owner, name }, false);
            let inputs = declared.iter().copied().flatten();
            let inputs = inputs.filter(|input| *input.name == *name);
            let slot = Self::slot(&inputs.collect::<Vec<_>>());
            self.value(argument.value.as_ref(), slot);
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

    fn value(&mut self, value: Option<&'a Value>, slot: Option<Slot<'a>>) {
        let Some(value) = value else {
            return;
        };
        self.found.value(value, slot.as_ref());
        // 種類が `kind` のときだけの、型の名前。
        let owner = |kind| {
            let name = slot.as_ref()?.name;
            let entry = self.schema.ty(name)?;
            let is_certain = self.reading == Reading::First || entry.has_one_kind();
            (is_certain && entry.kind() == kind).then_some(name)
        };
        match value {
            Value::Variable(node) => self.variable(*node, false),
            Value::Enum(name) => {
                let symbol = Symbol::EnumValue {
                    owner: owner(TypeKind::Enum),
                    name: self.tree.text(*name),
                };
                self.emit(*name, symbol, false);
            }
            Value::List(list) => {
                for item in &list.items {
                    self.value(Some(item), slot.as_ref().map(Slot::item));
                }
            }
            Value::Object(object) => {
                let owner = owner(TypeKind::Input);
                let schema = self.schema;
                let entry = owner.and_then(|owner| schema.ty(owner));
                let is_one_of = entry.is_some_and(|entry| entry.has_directive("oneOf"));
                for field in &object.fields {
                    let name = self.tree.text(field.name);
                    self.emit(field.name, Symbol::InputField { owner, name }, false);
                    let inputs = entry.into_iter().flat_map(|entry| entry.inputs());
                    let inputs = inputs.map(|(_, input)| input);
                    let inputs = self.read(inputs.filter(|input| *input.name == *name));
                    let slot = Self::slot(&inputs).map(|slot| Slot { is_one_of, ..slot });
                    self.value(field.value.as_ref(), slot);
                }
            }
            _ => {}
        }
    }
}
