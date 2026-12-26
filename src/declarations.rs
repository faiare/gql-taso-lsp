//! 名前の指すものの、宣言されている所。

use std::path::Path;
use std::sync::Arc;

use foldhash::{HashSet, HashSetExt as _};

use crate::index::{Index, InputSummary, Role, Schema, is_introspection};
use crate::resolve::{self, ArgumentOwner, Occurrence, Symbol};
use crate::sources::Sources;
use crate::syntax::Tree;
use crate::syntax::ast::{Definition, Type, TypeKind};
use crate::text::TextRange;
use crate::variables;

/// ファイルの中の場所。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub path: Arc<Path>,
    pub range: TextRange,
}

/// 名前を尋ねられたファイルと、そこから見えるもの。
#[derive(Clone, Copy)]
pub struct Origin<'a> {
    pub index: &'a Index,
    pub sources: &'a dyn Sources,
    pub path: &'a Path,
    pub tree: &'a Tree,
}

impl<'a> Origin<'a> {
    #[must_use]
    pub fn schema(&self) -> &'a Schema {
        self.index.schema(self.path)
    }

    /// カーソル `offset` にある名前。
    #[must_use]
    pub fn at(&self, offset: u32) -> Option<Occurrence<'a>> {
        resolve::at(self.tree, self.schema(), offset)
    }

    /// `range` が、[`Self::schema`] に入っていない型の宣言の中か。
    ///
    /// 設定がスキーマとして指していないファイルに書かれたもの。同じ名前の型とは、別のものかもしれない。
    #[must_use]
    pub fn is_apart(&self, range: TextRange) -> bool {
        self.index.role(self.path) != Role::Schema
            && type_definitions(self.tree).any(|definition| definition.contains_range(range))
    }
}

/// スキーマの側の宣言と拡張の範囲。
pub(crate) fn type_definitions(tree: &Tree) -> impl Iterator<Item = TextRange> {
    let definitions = tree.document.definitions.iter();
    let definitions = definitions.filter(|definition| {
        !matches!(
            definition,
            Definition::Operation(_) | Definition::Fragment(_)
        )
    });
    definitions.map(Definition::range)
}

/// `items` のうち、利用者に見せる宣言。
///
/// introspection の JSON は、書き出したもの。元の SDL もあれば、そちらだけを見せる。
pub(crate) fn shown<T>(items: impl Iterator<Item = T>, path: impl Fn(&T) -> &Path) -> Vec<T> {
    let mut items: Vec<T> = items.collect();
    if items.iter().any(|item| !is_introspection(path(item))) {
        items.retain(|item| !is_introspection(path(item)));
    }
    items
}

/// `occurrence` の指すものの宣言の、名前の書かれた所。ファイルと位置の順。
///
/// 初めからある型なら、[`crate::index::BUILTIN`] の中。introspection の JSON は、ほかにないときだけ含む。
/// 型の `extend` は、定義がどこにもないときだけ含む。
/// フラグメントの中の変数では、それを使う操作の宣言。
#[must_use]
pub fn declarations(occurrence: Occurrence, origin: &Origin) -> Vec<Place> {
    match occurrence.symbol {
        Symbol::Operation(_) | Symbol::Alias(_) => vec![Place {
            path: origin.path.into(),
            range: occurrence.range,
        }],
        Symbol::Variable { definition, name } => {
            let mut found = Vec::new();
            variables::declared(origin, definition, name, |path, _, variable| {
                found.extend(variable.variable.name.map(|name| Place {
                    path: path.clone(),
                    range: name.range,
                }));
            });
            sorted(found)
        }
        symbol => declared(symbol, origin.schema()),
    }
}

/// [`declarations`] のうち、スキーマとフラグメントの宣言。ほかは空。
pub(crate) fn declared(symbol: Symbol, schema: &Schema) -> Vec<Place> {
    shown(written(symbol, schema).into_iter(), |place| &place.path)
}

/// [`declared`] に、SDL と重なる introspection の JSON も加えたもの。
pub(crate) fn written(symbol: Symbol, schema: &Schema) -> Vec<Place> {
    let mut found: Vec<Place> = Vec::new();
    let mut add = |path: &Arc<Path>, range| {
        found.push(Place {
            path: path.clone(),
            range,
        });
    };
    match symbol {
        Symbol::Type(name) => {
            if let Some(entry) = schema.ty(name) {
                let mut definitions = entry.definitions().peekable();
                if definitions.peek().is_some() {
                    definitions.for_each(|part| add(&part.path, part.item.name_range));
                } else {
                    let parts = entry.parts().iter();
                    parts.for_each(|part| add(&part.path, part.item.name_range));
                }
            }
        }
        Symbol::Field { owner, name } => {
            let fields = owner.into_iter();
            let fields = fields.flat_map(|owner| schema.fields_named(owner, name));
            // 書かれない `__typename` などには、見せる場所がない。
            let is_written = |name: &str| !name.starts_with("__");
            fields
                .filter(|_| is_written(name))
                .for_each(|(path, field)| add(path, field.name_range));
        }
        Symbol::Argument { owner, name } => {
            let is_written = match owner {
                ArgumentOwner::Field { field, .. } => !field.starts_with("__"),
                ArgumentOwner::Directive(_) => true,
            };
            let inputs = arguments(schema, owner, name).filter(|_| is_written);
            inputs.for_each(|(path, input)| add(path, input.name_range));
        }
        Symbol::InputField { owner, name } => {
            let entry = owner.and_then(|owner| schema.ty(owner));
            let inputs = entry.into_iter().flat_map(|entry| entry.inputs());
            inputs
                .filter(|(_, input)| *input.name == *name)
                .for_each(|(path, input)| add(path, input.name_range));
        }
        Symbol::EnumValue { owner, name } => {
            let entry = owner.and_then(|owner| schema.ty(owner));
            let values = entry.into_iter().flat_map(|entry| entry.values());
            values
                .filter(|(_, value)| *value.name == *name)
                .for_each(|(path, value)| add(path, value.name_range));
        }
        Symbol::Directive(name) => {
            let all = schema.directive(name).iter();
            all.for_each(|declared| add(&declared.path, declared.item.name_range));
        }
        Symbol::Fragment(name) => {
            let all = schema.fragment(name).iter();
            all.for_each(|declared| add(&declared.path, declared.item.name_range));
        }
        Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => {}
    }
    sorted(found)
}

fn sorted(mut places: Vec<Place>) -> Vec<Place> {
    places.sort_unstable();
    places.dedup();
    places
}

/// `occurrence` の指すものの型の宣言。型の名前では、その型。
#[must_use]
pub fn type_declarations(occurrence: Occurrence, origin: &Origin) -> Vec<Place> {
    let schema = origin.schema();
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| names.push(name.to_owned());
    match occurrence.symbol {
        Symbol::Type(name) => add(name),
        Symbol::Field { owner, name } => {
            let fields = owner.into_iter();
            let fields = fields.flat_map(|owner| schema.fields_named(owner, name));
            let types = fields.filter_map(|(_, field)| field.ty.as_ref());
            types.for_each(|ty| add(&ty.name));
        }
        Symbol::Argument { owner, name } => {
            let inputs = arguments(schema, owner, name);
            let types = inputs.filter_map(|(_, input)| input.ty.as_ref());
            types.for_each(|ty| add(&ty.name));
        }
        Symbol::InputField { owner, name } => {
            let entry = owner.and_then(|owner| schema.ty(owner));
            let inputs = entry.into_iter().flat_map(|entry| entry.inputs());
            let inputs = inputs.filter(|(_, input)| *input.name == *name);
            let types = inputs.filter_map(|(_, input)| input.ty.as_ref());
            types.for_each(|ty| add(&ty.name));
        }
        Symbol::EnumValue { owner, .. } => owner.into_iter().for_each(add),
        Symbol::Fragment(name) => {
            let types = schema.fragment(name).iter();
            let types = types.filter_map(|declared| declared.item.type_condition.as_ref());
            types.for_each(|ty| add(&ty.name));
        }
        Symbol::Variable { definition, name } => {
            variables::declared(origin, definition, name, |_, tree, variable| {
                if let Some(name) = variable.ty.as_ref().and_then(Type::name) {
                    add(tree.text(name));
                }
            });
        }
        Symbol::Alias(_) => {
            // 別名のすぐ後に、フィールドの名前がある。
            return match aliased(occurrence, origin) {
                Some(field) => type_declarations(field, origin),
                None => Vec::new(),
            };
        }
        Symbol::Directive(_) | Symbol::Operation(_) => {}
    }
    let places = names.iter();
    sorted(
        places
            .flat_map(|name| declared(Symbol::Type(name), schema))
            .collect(),
    )
}

/// 別名 `alias` の付いたフィールド。
#[must_use]
pub fn aliased<'a>(alias: Occurrence, origin: &Origin<'a>) -> Option<Occurrence<'a>> {
    let mut found = None;
    let mut is_next = false;
    resolve::walk(origin.tree, origin.schema(), |occurrence| {
        if is_next && matches!(occurrence.symbol, Symbol::Field { .. }) {
            found = Some(occurrence);
        }
        is_next = occurrence.range == alias.range;
    });
    found
}

/// 名前が `name` の引数の宣言。
pub(crate) fn arguments<'a>(
    schema: &'a Schema,
    owner: ArgumentOwner,
    name: &str,
) -> impl Iterator<Item = (&'a Arc<Path>, &'a InputSummary)> {
    let declared: Vec<(&Arc<Path>, &[InputSummary])> = match owner {
        ArgumentOwner::Field { owner, field } => {
            let fields = owner.into_iter();
            let fields = fields.flat_map(|owner| schema.fields_named(owner, field));
            fields
                .map(|(path, field)| (path, &*field.arguments))
                .collect()
        }
        ArgumentOwner::Directive(directive) => {
            let all = schema.directive(directive).iter();
            let all = all.map(|declared| (&declared.path, &*declared.item.arguments));
            all.collect()
        }
    };
    let all = declared.into_iter();
    let all = all.flat_map(|(path, inputs)| inputs.iter().map(move |input| (path, input)));
    all.filter(move |(_, input)| *input.name == *name)
}

/// `symbol` の実装。interface とそのフィールドでは、実装するすべての型と、そのフィールド。union では、
/// 含まれる型。type とそのフィールドでは、それ自身。ほかでは空。
#[must_use]
pub fn implementations(symbol: Symbol, schema: &Schema) -> Vec<Place> {
    let owner = match symbol {
        Symbol::Type(name) => Some(name),
        Symbol::Field { owner, .. } => owner,
        _ => None,
    };
    let Some(entry) = owner.and_then(|owner| schema.ty(owner)) else {
        return Vec::new();
    };
    let types: Vec<&str> = match entry.kind() {
        TypeKind::Object => vec![entry.name()],
        TypeKind::Union => entry.members().map(|(_, member)| &*member.name).collect(),
        TypeKind::Interface => {
            let mut known: HashSet<&str> = HashSet::new();
            let mut left = vec![&**entry.name()];
            while let Some(name) = left.pop() {
                let implementers = schema.implementers(name).iter().map(|name| &**name);
                left.extend(implementers.filter(|name| known.insert(name)));
            }
            known.into_iter().collect()
        }
        _ => Vec::new(),
    };
    let places = types.into_iter().flat_map(|owner| {
        let symbol = match symbol {
            Symbol::Field { name, .. } => Symbol::Field {
                owner: Some(owner),
                name,
            },
            _ => Symbol::Type(owner),
        };
        declared(symbol, schema)
    });
    sorted(places.collect())
}
