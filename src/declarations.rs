//! 名前の指すものの、宣言されている所。

use std::path::Path;
use std::sync::Arc;

use crate::index::{InputSummary, Schema, is_introspection};
use crate::resolve::{ArgumentOwner, Occurrence, Symbol, walk};
use crate::syntax::Tree;
use crate::text::TextRange;

/// ファイルの中の場所。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub path: Arc<Path>,
    pub range: TextRange,
}

/// `symbol` の宣言の、名前の書かれた所。ファイルと位置の順。
///
/// 初めからある型なら、[`crate::index::BUILTIN`] の中。introspection の JSON は、ほかにないときだけ含む。
///型の `extend` は、定義がどこにもないときだけ含む。
/// `path` と `tree` は、`symbol` の書かれたファイル。変数と別名は、そこだけから探す。
#[must_use]
pub fn declarations(symbol: Symbol, path: &Path, tree: &Tree, schema: &Schema) -> Vec<Place> {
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
            let mut add_named = |path: &Arc<Path>, inputs: &[InputSummary]| {
                let named = inputs.iter().filter(|input| *input.name == *name);
                named.for_each(|input| add(path, input.name_range));
            };
            match owner {
                ArgumentOwner::Field {
                    owner: Some(owner),
                    field,
                } if !field.starts_with("__") => {
                    let fields = schema.fields_named(owner, field);
                    fields.for_each(|(path, field)| add_named(path, &field.arguments));
                }
                ArgumentOwner::Field { .. } => {}
                ArgumentOwner::Directive(directive) => {
                    let all = schema.directive(directive).iter();
                    all.for_each(|declared| add_named(&declared.path, &declared.item.arguments));
                }
            }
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
        Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => {
            let path: Arc<Path> = path.into();
            walk(tree, schema, |occurrence: Occurrence| {
                if occurrence.is_definition && occurrence.symbol == symbol {
                    add(&path, occurrence.range);
                }
            });
        }
    }
    // introspection の JSON は、書き出したもの。元の SDL もあれば、そちらだけを見せる。
    let is_written = |place: &Place| !is_introspection(&place.path);
    if found.iter().any(is_written) {
        found.retain(is_written);
    }
    found.sort_unstable();
    found.dedup();
    found
}
