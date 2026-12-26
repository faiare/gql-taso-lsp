//! どこにも宣言のない名前。

use super::checker::Checker;
use super::{Diagnostic, Repair};
use crate::frameworks::{adds_arguments, is_client_directive, is_implicit_field, is_implicit_type};
use crate::index::{FieldSummary, InputSummary, TypeEntry};
use crate::locale::localized;
use crate::resolve::{ArgumentOwner, Occurrence, Symbol, walk_certain};
use crate::syntax::ast::{Definition, TypeKind};

pub fn check(checker: &Checker) {
    // 名前は書かれた順に届くので、定義も前から順に見ていけばよい。
    let mut definitions = checker.sound().peekable();
    walk_certain(checker.tree, checker.schema, |occurrence| {
        let start = occurrence.range.start;
        while definitions
            .next_if(|definition| definition.range().end <= start)
            .is_some()
        {}
        let Some(definition) = definitions.peek() else {
            return;
        };
        if checker.is_done() || occurrence.is_definition || !definition.range().contains(start) {
            return;
        }
        let is_query = matches!(
            definition,
            Definition::Operation(_) | Definition::Fragment(_)
        );
        let knows = if is_query {
            checker.knows_queries
        } else {
            checker.knows_types
        };
        if let Some(diagnostic) = unknown(checker, occurrence, knows) {
            checker.add(diagnostic);
        }
    });
}

/// `knows` は、宣言が揃っているか。
fn unknown(checker: &Checker, occurrence: Occurrence, knows: bool) -> Option<Diagnostic> {
    let schema = checker.schema;
    let locale = checker.locale;
    let report = |code, message: String, (hint, names): (String, Vec<String>)| {
        let repair = (!names.is_empty()).then_some(Repair::Replace(names));
        Some(Diagnostic::error(occurrence.range, code, message + &hint).repaired(repair))
    };
    // 定義がどこかほかにもあるかもしれない型では、足りないと言えない。
    let whole = |owner: Option<&str>| owner.and_then(|owner| checker.whole(owner));
    let is_absent = |found: bool| (knows && !found).then_some(());
    match occurrence.symbol {
        Symbol::Type(name) => {
            is_absent(schema.ty(name).is_some() || is_implicit_type(name))?;
            let names = schema.types().map(|entry| &**entry.name());
            let hint = checker.suggest(name, names.filter(|name| !name.starts_with("__")));
            let message = localized!(
                locale,
                "Unknown type `{name}`",
                "型 `{name}` が見つからない"
            );
            report("unknown-type", message, hint)
        }
        Symbol::Field { owner, name } => {
            let entry = whole(owner).filter(|entry| entry.kind().is_composite())?;
            let ty = entry.name();
            is_absent(schema.field(ty, name).is_some() || is_implicit_field(name))?;
            let fields = schema.fields(ty).map(|(_, field)| &*field.name);
            let mut hint = checker.suggest(name, fields.filter(|name| !name.starts_with("__")));
            if let Some(types) = having(checker, entry, name) {
                hint = (
                    localized!(locale, ". It is on {types}", "。{types} にはある"),
                    Vec::new(),
                );
            }
            let message = localized!(
                locale,
                "`{ty}` has no field `{name}`",
                "`{ty}` にフィールド `{name}` はない"
            );
            report("unknown-field", message, hint)
        }
        Symbol::Argument { owner, name } => {
            let (label, declared) = match owner {
                ArgumentOwner::Field { owner, field } => {
                    let fields = whole(owner)?.name();
                    let fields = schema.fields_named(fields, field);
                    let fields: Vec<(_, &FieldSummary)> = fields.collect();
                    if fields.iter().any(|(path, _)| schema.hides_inputs(path)) {
                        return None;
                    }
                    let fields: Vec<_> = fields.into_iter().map(|(_, field)| field).collect();
                    let changes = |field: &&FieldSummary| {
                        field.is_rewritten
                            || field.directives.iter().any(|name| adds_arguments(name))
                    };
                    if fields.iter().any(changes) {
                        return None;
                    }
                    let inputs = fields.iter().map(|field| &*field.arguments);
                    (format!("`{field}`"), inputs.collect::<Vec<_>>())
                }
                ArgumentOwner::Directive(directive) => {
                    let all = schema.directive(directive).iter();
                    if all.clone().any(|one| schema.hides_inputs(&one.path)) {
                        return None;
                    }
                    let inputs = all.map(|declared| &*declared.item.arguments);
                    (format!("`@{directive}`"), inputs.collect())
                }
            };
            if declared.is_empty() {
                return None;
            }
            let inputs = || declared.iter().copied().flatten().map(|input| &*input.name);
            is_absent(inputs().any(|known| known == name))?;
            let message = localized!(
                locale,
                "{label} has no argument `{name}`",
                "{label} に引数 `{name}` はない"
            );
            report("unknown-argument", message, checker.suggest(name, inputs()))
        }
        Symbol::InputField { owner, name } => {
            let entry = whole(owner)?;
            let mut parts = entry.parts().iter();
            if parts.any(|part| schema.hides_inputs(&part.path)) {
                return None;
            }
            let ty = entry.name();
            let names = || {
                entry
                    .inputs()
                    .map(|(_, input): (_, &InputSummary)| &*input.name)
            };
            is_absent(names().any(|known| known == name))?;
            let message = localized!(
                locale,
                "`{ty}` has no field `{name}`",
                "`{ty}` にフィールド `{name}` はない"
            );
            report(
                "unknown-input-field",
                message,
                checker.suggest(name, names()),
            )
        }
        Symbol::EnumValue { owner, name } => {
            let entry = whole(owner)?;
            let ty = entry.name();
            let names = || entry.values().map(|(_, value)| &*value.name);
            is_absent(names().any(|known| known == name))?;
            let message = localized!(
                locale,
                "`{ty}` has no value `{name}`",
                "`{ty}` に値 `{name}` はない"
            );
            report(
                "unknown-enum-value",
                message,
                checker.suggest(name, names()),
            )
        }
        Symbol::Directive(name) => {
            is_absent(!schema.directive(name).is_empty() || is_client_directive(name))?;
            let names = schema.directives().map(|declared| &*declared.item.name);
            let message = localized!(
                locale,
                "Unknown directive `@{name}`",
                "ディレクティブ `@{name}` が見つからない"
            );
            report("unknown-directive", message, checker.suggest(name, names))
        }
        Symbol::Fragment(name) => {
            // 型と違い、スキーマがなくても言える。
            let is_whole = checker.section(occurrence.range).holes.is_empty();
            if !is_whole || !schema.has_all_fragments() || !schema.fragment(name).is_empty() {
                return None;
            }
            let names = schema.fragments().filter_map(|all| all.first());
            let hint = checker.suggest(name, names.map(|declared| &*declared.item.name));
            let message = localized!(
                locale,
                "Unknown fragment `{name}`",
                "フラグメント `{name}` が見つからない"
            );
            report("unknown-fragment", message, hint)
        }
        Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => None,
    }
}

/// interface か union の `entry` の値になりうる型のうち、フィールド `name` のあるもの。
fn having(checker: &Checker, entry: &TypeEntry, name: &str) -> Option<String> {
    if entry.kind() == TypeKind::Object {
        return None;
    }
    let types = checker.schema.possible_types(entry.name());
    let types = types
        .into_iter()
        .filter(|ty| checker.schema.field(ty, name).is_some());
    let types: Vec<String> = types.take(3).map(|ty| format!("`{ty}`")).collect();
    (!types.is_empty()).then(|| types.join(&localized!(checker.locale, ", ", "・")))
}
