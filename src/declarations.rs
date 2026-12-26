//! 名前の指すものの、宣言されている所。

use std::path::Path;
use std::sync::Arc;

use foldhash::{HashSet, HashSetExt as _};

use crate::index::{
    DirectiveSummary, FieldSummary, FragmentSummary, Index, InputSummary, Name, Role, Schema,
    TypeEntry, TypeSummary, ValueSummary, is_introspection,
};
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
    // 書かれない `__typename` などには、見せる場所がない。
    let is_hidden = match symbol {
        Symbol::Field { name, .. }
        | Symbol::Argument {
            owner: ArgumentOwner::Field { field: name, .. },
            ..
        } => name.starts_with("__"),
        _ => false,
    };
    let found = find(symbol, schema).filter(|_| !is_hidden);
    let places = found.map(|(path, item)| Place {
        path: path.clone(),
        range: item.name_range(),
    });
    sorted(places.collect())
}

/// スキーマとフラグメントの宣言 1 つ。
#[derive(Clone, Copy)]
pub(crate) enum Item<'a> {
    Type(&'a TypeSummary),
    Field(&'a FieldSummary),
    /// 引数か、input のフィールド。
    Input(&'a InputSummary),
    Value(&'a ValueSummary),
    Directive(&'a DirectiveSummary),
    Fragment(&'a FragmentSummary),
}

impl<'a> Item<'a> {
    fn name_range(self) -> TextRange {
        match self {
            Self::Type(item) => item.name_range,
            Self::Field(item) => item.name_range,
            Self::Input(item) => item.name_range,
            Self::Value(item) => item.name_range,
            Self::Directive(item) => item.name_range,
            Self::Fragment(item) => item.name_range,
        }
    }

    pub fn description(self) -> Option<TextRange> {
        match self {
            Self::Type(item) => item.description,
            Self::Field(item) => item.description,
            Self::Input(item) => item.description,
            Self::Value(item) => item.description,
            Self::Directive(item) => item.description,
            Self::Fragment(item) => item.description,
        }
    }

    /// `@deprecated` の理由。理由を書いていなければ空。
    pub fn deprecated(self) -> Option<&'a Name> {
        match self {
            Self::Field(item) => item.deprecated.as_ref(),
            Self::Input(item) => item.deprecated.as_ref(),
            Self::Value(item) => item.deprecated.as_ref(),
            Self::Directive(item) => item.deprecated.as_ref(),
            Self::Type(_) | Self::Fragment(_) => None,
        }
    }

    /// 値か結果の型の名前。フラグメントでは、型の条件。
    fn ty(self) -> Option<&'a Name> {
        match self {
            Self::Field(item) => item.ty.as_ref().map(|ty| &ty.name),
            Self::Input(item) => item.ty.as_ref().map(|ty| &ty.name),
            Self::Fragment(item) => item.type_condition.as_ref().map(|ty| &ty.name),
            Self::Type(_) | Self::Value(_) | Self::Directive(_) => None,
        }
    }
}

/// `symbol` の、重なった宣言のすべて。スキーマにもフラグメントにもないものでは空。
///
/// 型の `extend` は、定義がどこにもないときだけ含む。
pub(crate) fn find<'a>(
    symbol: Symbol<'a>,
    schema: &'a Schema,
) -> Box<dyn Iterator<Item = (&'a Arc<Path>, Item<'a>)> + 'a> {
    let fields = move |owner: Option<&'a str>, name| {
        let owner = owner.into_iter();
        owner.flat_map(move |owner| schema.fields_named(owner, name))
    };
    let entry = |name: Option<&str>| name.and_then(|name| schema.ty(name)).into_iter();
    match symbol {
        Symbol::Type(name) => {
            let parts = entry(Some(name)).flat_map(|entry| {
                let is_defined = entry.is_defined();
                let parts = entry.parts().iter();
                parts.filter(move |part| !(is_defined && part.item.is_extension))
            });
            Box::new(parts.map(|part| (&part.path, Item::Type(&part.item))))
        }
        Symbol::Field { owner, name } => {
            Box::new(fields(owner, name).map(|(path, field)| (path, Item::Field(field))))
        }
        Symbol::Argument { owner, name } => {
            let named = move |path: &'a Arc<Path>, inputs: &'a [InputSummary]| {
                let inputs = inputs.iter().filter(move |input| *input.name == *name);
                inputs.map(move |input| (path, Item::Input(input)))
            };
            match owner {
                ArgumentOwner::Field { owner, field } => {
                    let fields = fields(owner, field);
                    Box::new(fields.flat_map(move |(path, field)| named(path, &field.arguments)))
                }
                ArgumentOwner::Directive(name) => {
                    let all = schema.directive(name).iter();
                    Box::new(all.flat_map(move |one| named(&one.path, &one.item.arguments)))
                }
            }
        }
        Symbol::InputField { owner, name } => {
            let inputs = entry(owner).flat_map(TypeEntry::inputs);
            let inputs = inputs.filter(move |(_, input)| *input.name == *name);
            Box::new(inputs.map(|(path, input)| (path, Item::Input(input))))
        }
        Symbol::EnumValue { owner, name } => {
            let values = entry(owner).flat_map(TypeEntry::values);
            let values = values.filter(move |(_, value)| *value.name == *name);
            Box::new(values.map(|(path, value)| (path, Item::Value(value))))
        }
        Symbol::Directive(name) => {
            let all = schema.directive(name).iter();
            Box::new(all.map(|one| (&one.path, Item::Directive(&one.item))))
        }
        Symbol::Fragment(name) => {
            let all = schema.fragment(name).iter();
            Box::new(all.map(|one| (&one.path, Item::Fragment(&one.item))))
        }
        Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => {
            Box::new(std::iter::empty())
        }
    }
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
    match occurrence.symbol {
        Symbol::Type(name)
        | Symbol::EnumValue {
            owner: Some(name), ..
        } => names.push(name.to_owned()),
        Symbol::Variable { definition, name } => {
            variables::declared(origin, definition, name, |_, tree, variable| {
                let name = variable.ty.as_ref().and_then(Type::name);
                names.extend(name.map(|name| tree.text(name).to_owned()));
            });
        }
        Symbol::Alias(_) => {
            // 別名のすぐ後に、フィールドの名前がある。
            let field = aliased(occurrence, origin);
            return field.map_or_else(Vec::new, |field| type_declarations(field, origin));
        }
        symbol => {
            let types = find(symbol, schema).filter_map(|(_, item)| item.ty());
            names.extend(types.map(ToString::to_string));
        }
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
