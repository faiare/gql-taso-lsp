//! 実装する interface のフィールドが揃っているか。仕様の「IsValidImplementation」。

use std::path::Path;

use foldhash::{HashMap, HashSet};

use super::checker::Checker;
use super::{Diagnostic, Inserted, Repair};
use crate::describe::Describer;
use crate::frameworks::adds_arguments;
use crate::index::{FieldSummary, InputSummary, Part, TypeEntry, TypeView};
use crate::locale::localized;
use crate::syntax::ast::{FieldDefinition, Name, TypeDefinition, TypeKind};
use crate::text::TextRange;

/// 名前ごとの、重なった宣言のすべて。
type Fields<'a> = HashMap<&'a str, Vec<Part<'a, FieldSummary>>>;

pub fn check(checker: &Checker) {
    // 同じ型を分けて書いたものや、同じ interface を実装する型で、数え直さない。
    let mut own_fields: HashMap<TextRange, &FieldSummary> = HashMap::default();
    let mut known: HashSet<&str> = HashSet::default();
    let mut interfaces: HashMap<&str, Fields> = HashMap::default();
    for (node, name) in checker.types() {
        if checker.is_done() {
            return;
        }
        if !matches!(node.kind, TypeKind::Object | TypeKind::Interface) {
            continue;
        }
        let Some(own) = checker.whole(name) else {
            continue;
        };
        for interface in &node.interfaces {
            let text = checker.tree.text(*interface);
            let Some(entry) = checker.whole(text) else {
                continue;
            };
            if entry.kind() != TypeKind::Interface {
                continue;
            }
            if text == name {
                let message = localized!(
                    checker.locale,
                    "`{name}` cannot implement itself",
                    "`{name}` は、自分自身を実装できない"
                );
                checker.error(interface.range, "interface-cycle", message);
                continue;
            }
            ancestors(checker, own, entry, *interface);
            missing(checker, node, own, entry, *interface);
        }
        let mut above: Vec<&TypeEntry> = Vec::new();
        for (_, interface) in own.interfaces() {
            let entry = checker
                .whole(&interface.name)
                .filter(|entry| entry.kind() == TypeKind::Interface && entry.name() != own.name());
            above.extend(entry.filter(|entry| !above.iter().any(|one| one.name() == entry.name())));
        }
        if above.is_empty() {
            continue;
        }
        if known.insert(name) {
            let written = own.fields().filter(|(path, _)| ***path == *checker.path);
            own_fields.extend(written.map(|(_, field)| (field.name_range, field)));
        }
        for entry in above {
            let expected = interfaces.entry(entry.name()).or_insert_with(|| {
                let mut fields = Fields::default();
                for (path, field) in entry.fields() {
                    fields.entry(&field.name).or_default().push((path, field));
                }
                fields
            });
            for node in &node.fields {
                let own = own_fields.get(&node.name.range).copied();
                let expected = expected.get(checker.tree.text(node.name));
                let (Some(own), Some(expected)) = (own, expected) else {
                    continue;
                };
                if !own.is_rewritten && !expected.iter().any(|(_, field)| field.is_rewritten) {
                    field_of(checker, node, own, entry, expected);
                }
            }
        }
    }
}

/// `entry` の、どの定義にもあるもの。
///
/// 定義が 1 つなら、拡張のものも含める。重なっていれば、拡張がどの定義のものか分からない。
fn common<'a, T>(
    entry: &'a TypeEntry,
    items: impl Iterator<Item = Part<'a, T>>,
    name: impl Fn(&T) -> &str,
) -> Vec<Part<'a, T>> {
    let items: Vec<Part<T>> = items.collect();
    let definitions: Vec<_> = entry.definitions().collect();
    // 同じファイルに定義が 2 つあれば、重複の誤りになっている。
    let written: HashSet<(&Path, &str)> = if definitions.len() > 1 {
        let items = items.iter().copied();
        items.map(|(path, item)| (&**path, name(item))).collect()
    } else {
        HashSet::default()
    };
    let is_everywhere = |item: &T| {
        definitions.len() == 1
            || definitions
                .iter()
                .all(|definition| written.contains(&(&*definition.path, name(item))))
    };
    let mut known: HashSet<&str> = HashSet::default();
    let found = items.iter().copied();
    found
        .filter(|(_, item)| is_everywhere(item) && known.insert(name(item)))
        .collect()
}

/// interface の実装する interface も、書かなければならない。
fn ancestors(checker: &Checker, own: &TypeEntry, entry: &TypeEntry, at: Name) {
    let (name, interface) = (own.name(), entry.name());
    for (_, above) in common(entry, entry.interfaces(), |reference| &reference.name) {
        let above = &above.name;
        if above == interface {
            continue;
        }
        if above == name {
            let message = localized!(
                checker.locale,
                "`{interface}` already implements `{name}`",
                "`{interface}` が `{name}` を実装しているので、互いに実装することになる"
            );
            checker.error(at.range, "interface-cycle", message);
        } else if !own.interfaces().any(|(_, known)| known.name == *above) {
            let message = localized!(
                checker.locale,
                "`{name}` must also implement `{above}`, because `{interface}` does",
                "`{interface}` が `{above}` を実装しているので、`{name}` も `{above}` を実装する"
            );
            checker.error(at.range, "missing-interface", message);
        }
    }
}

fn missing(checker: &Checker, node: &TypeDefinition, own: &TypeEntry, entry: &TypeEntry, at: Name) {
    // フレームワークが足すかもしれない。
    if !checker.schema.is_closed() {
        return;
    }
    let written: HashSet<&str> = own.fields().map(|(_, field)| &*field.name).collect();
    let missing = common(entry, entry.fields(), |field| &field.name);
    let missing: Vec<_> = missing
        .into_iter()
        .filter(|(_, field)| !written.contains(&*field.name))
        .collect();
    if missing.is_empty() {
        return;
    }
    let shown: Vec<_> = missing
        .iter()
        .map(|(_, field)| format!("`{}`", field.name))
        .collect();
    let shown = shown.join(&localized!(checker.locale, ", ", "・"));
    let (name, interface) = (own.name(), entry.name());
    let message = localized!(
        checker.locale,
        "`{name}` lacks {shown} of `{interface}`",
        "`{name}` に、`{interface}` の {shown} がない"
    );
    let describer = Describer::new(checker.sources);
    let fields = missing
        .iter()
        .map(|(path, field)| describer.field(path, field));
    let (at_end, text) = insertion(checker, node, &fields.collect::<Vec<_>>());
    let names = missing.iter().map(|(_, field)| field.name.to_string());
    let repair = Repair::Insert {
        at: at_end,
        text,
        what: Inserted::Fields(names.collect()),
    };
    checker.add(
        Diagnostic::error(at.range, "missing-interface-field", message).repaired(Some(repair)),
    );
}

/// フィールドを足す位置と、書く文。
fn insertion(checker: &Checker, node: &TypeDefinition, fields: &[String]) -> (u32, String) {
    let source = &*checker.tree.source;
    let (Some(body), Some(last)) = (node.body, node.fields.last()) else {
        let lines: String = fields.iter().map(|field| format!("  {field}\n")).collect();
        return match node.body {
            Some(body) => (body.start + 1, format!("\n{lines}")),
            None => (node.range.end, format!(" {{\n{lines}}}")),
        };
    };
    let end = last.range.end as usize;
    let start = last.range.start as usize;
    let line = source[..start].rfind('\n').map_or(0, |at| at + 1);
    let indent = &source[line..start];
    if line <= body.start as usize || !indent.trim().is_empty() {
        let fields: String = fields.iter().map(|field| format!(", {field}")).collect();
        return (last.range.end, fields);
    }
    // 行末のコメントは、いまのフィールドに付けたままにする。
    let rest = source[end..].split('\n').next().unwrap_or_default();
    let is_free = rest.trim_start().is_empty() || rest.trim_start().starts_with('#');
    let at = if is_free {
        last.range.end + u32::try_from(rest.trim_end().len()).unwrap_or(0)
    } else {
        last.range.end
    };
    let fields = fields.iter().map(|field| format!("\n{indent}{field}"));
    (at, fields.collect())
}

/// `node` が、interface `entry` の同じ名前のフィールドに合うか。
///
/// `expected` は、その重なった宣言のすべて。
fn field_of(
    checker: &Checker,
    node: &FieldDefinition,
    field: &FieldSummary,
    entry: &TypeEntry,
    expected: &[Part<FieldSummary>],
) {
    let locale = checker.locale;
    let interface = entry.name();
    let name = &field.name;
    let report = |range, code, message| {
        let (path, first) = &expected[0];
        let place = crate::declarations::Place {
            path: (*path).clone(),
            range: first.name_range,
        };
        let related = localized!(
            locale,
            "Declared by `{interface}` here",
            "`{interface}` の宣言"
        );
        checker.add(Diagnostic::error(range, code, message).related(place, related));
    };
    if let (Some(ty), Some(written)) = (&field.ty, &node.ty) {
        let types = expected.iter().map(|(_, field)| field.ty.as_ref());
        let types: Option<Vec<_>> = types.collect();
        if let Some(types) = types
            && types
                .iter()
                .all(|expected| !is_subtype(checker, ty.view(), expected.view()))
        {
            let expected = types[0];
            let message = localized!(
                locale,
                "`{interface}.{name}` is `{expected}`, and `{ty}` does not fit it",
                "`{interface}.{name}` は `{expected}` なので、`{ty}` は合わない"
            );
            report(written.range(), "mismatched-interface-field", message);
        }
    }
    let first = &*expected[0].1.arguments;
    let argument = |inputs: &'_ [InputSummary], name: &str| {
        inputs.iter().position(|input| *input.name == *name)
    };
    for input in first {
        let name_of_input = &input.name;
        let all = expected.iter().map(|(_, field)| {
            argument(&field.arguments, name_of_input).map(|at| &field.arguments[at])
        });
        // どの宣言にもある引数だけを求める。
        let Some(all) = all.collect::<Option<Vec<_>>>() else {
            continue;
        };
        let Some(at) = argument(&field.arguments, name_of_input) else {
            if !field.directives.iter().any(|name| adds_arguments(name)) {
                let message = localized!(
                    locale,
                    "`{name}` lacks the argument `{name_of_input}` of `{interface}.{name}`",
                    "`{name}` に、`{interface}.{name}` の引数 `{name_of_input}` がない"
                );
                report(node.name.range, "missing-interface-argument", message);
            }
            continue;
        };
        let own = &field.arguments[at];
        let is_wrong = |other: &&InputSummary| match (&own.ty, &other.ty) {
            (Some(own), Some(other)) => !own.is_same(other),
            _ => false,
        };
        if let Some(expected) = &input.ty
            && all.iter().all(is_wrong)
        {
            let message = localized!(
                locale,
                "The argument `{name_of_input}` must be `{expected}`, as in `{interface}.{name}`",
                "引数 `{name_of_input}` は、`{interface}.{name}` と同じ `{expected}` にする"
            );
            report(own.name_range, "mismatched-interface-argument", message);
        }
    }
    for own in &field.arguments {
        let is_extra = |(_, field): &Part<FieldSummary>| {
            argument(&field.arguments, &own.name).is_none()
                && !field.directives.iter().any(|name| adds_arguments(name))
        };
        if own.is_required() && expected.iter().all(is_extra) {
            let own_name = &own.name;
            let message = localized!(
                locale,
                "The argument `{own_name}` cannot be required, because `{interface}.{name}` does not have it",
                "`{interface}.{name}` にない引数 `{own_name}` は、必須にできない"
            );
            report(own.name_range, "required-extra-argument", message);
        }
    }
    let is_kept = |(_, field): &Part<FieldSummary>| field.deprecated.is_none();
    if field.deprecated.is_some() && expected.iter().all(is_kept) {
        let message = localized!(
            locale,
            "`{name}` cannot be deprecated, because `{interface}.{name}` is not",
            "`{interface}.{name}` が非推奨でないので、`{name}` も非推奨にできない"
        );
        report(node.name.range, "deprecated-implementation", message);
    }
}

/// 仕様の「IsValidImplementationFieldType」。分からなければ `true`。
fn is_subtype(checker: &Checker, ty: TypeView, expected: TypeView) -> bool {
    if expected.is_non_null() && !ty.is_non_null() {
        return false;
    }
    let (ty, expected) = (ty.nullable(), expected.nullable());
    match (ty.item(), expected.item()) {
        (Some(ty), Some(expected)) => return is_subtype(checker, ty, expected),
        (None, None) => {}
        _ => return false,
    }
    if ty.name == expected.name {
        return true;
    }
    let (Some(own), Some(above)) = (checker.whole(ty.name), checker.whole(expected.name)) else {
        return true;
    };
    match above.kind() {
        TypeKind::Interface => own.interfaces().any(|(_, one)| one.name == *above.name()),
        TypeKind::Union => above.members().any(|(_, one)| one.name == *own.name()),
        _ => false,
    }
}
