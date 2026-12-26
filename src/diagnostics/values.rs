//! 値が、書かれた所の型に合うか。
//!
//! 仕様の「Values of Correct Type」と、型の節ごとの「Input Coercion」。

use super::arguments::{missing, sample};
use super::checker::{Checker, required_inputs};
use super::typed::{Expected, Position, merged};
use super::{Diagnostic, Repair};
use crate::index::{TypeEntry, TypeView, type_ref};
use crate::locale::localized;
use crate::syntax::ast::*;
use crate::syntax::strings;

/// 食い違う宣言のそれぞれを試す、入れ子の深さ。1 段ごとに、試す数が掛け算で増える。
const CHOICES: u32 = 3;

pub fn check(checker: &Checker, position: &Position) {
    check_fields(checker, position.value);
    let views: Vec<TypeView> = position.expected.iter().map(|one| one.ty).collect();
    let mut found = Vec::new();
    any_of(checker, position.value, &views, CHOICES, &mut found);
    checker.add_all(found);
}

/// 変数と、スキーマの側の引数とフィールドの、既定の値。
pub fn check_defaults(checker: &Checker) {
    let check = |ty: Option<&Type>, default: Option<&Value>| {
        let Some(default) = default else {
            return;
        };
        check_fields(checker, default);
        if let Some(ty) = ty.and_then(|ty| type_ref(checker.tree, ty)) {
            let mut found = Vec::new();
            mismatches(checker, default, ty.view(), CHOICES, &mut found);
            checker.add_all(found);
        }
    };
    let check_inputs = |nodes: &[InputValueDefinition]| {
        for node in nodes {
            check(node.ty.as_ref(), node.default.as_ref());
        }
    };
    for definition in checker.sound() {
        match definition {
            Definition::Operation(node) => {
                for variable in &node.variables {
                    check(variable.ty.as_ref(), variable.default.as_ref());
                }
            }
            Definition::Type(node) => {
                node.fields
                    .iter()
                    .for_each(|field| check_inputs(&field.arguments));
                check_inputs(&node.inputs);
            }
            Definition::Directive(node) => check_inputs(&node.arguments),
            Definition::Fragment(_) | Definition::Schema(_) => {}
        }
    }
}

/// 1 つの `{ … }` に、同じ名前を 2 度書いた所。型が分からなくても言える。
fn check_fields(checker: &Checker, value: &Value) {
    match value {
        Value::List(list) => {
            for item in &list.items {
                check_fields(checker, item);
            }
        }
        Value::Object(object) => {
            let names = object.fields.iter().map(|field| field.name);
            checker.duplicates(names, "duplicate-input-field", |name| {
                localized!(
                    checker.locale,
                    "The field `{name}` is written twice",
                    "フィールド `{name}` を 2 度書いている"
                )
            });
            for value in object
                .fields
                .iter()
                .filter_map(|field| field.value.as_ref())
            {
                check_fields(checker, value);
            }
        }
        _ => {}
    }
}

/// `types` のどれとも合わなければ、初めの型での誤りを `found` に足す。
fn any_of(
    checker: &Checker,
    value: &Value,
    types: &[TypeView],
    choices: u32,
    found: &mut Vec<Diagnostic>,
) {
    let choices = if types.len() > 1 {
        match choices.checked_sub(1) {
            Some(left) => left,
            None => return,
        }
    } else {
        choices
    };
    let mut first = None;
    for ty in types {
        let mut wrong = Vec::new();
        mismatches(checker, value, *ty, choices, &mut wrong);
        if wrong.is_empty() {
            return;
        }
        first.get_or_insert(wrong);
    }
    found.extend(first.into_iter().flatten());
}

fn mismatches(
    checker: &Checker,
    value: &Value,
    ty: TypeView,
    choices: u32,
    found: &mut Vec<Diagnostic>,
) {
    match value {
        // 変数の型は `variables` が調べる。
        Value::Variable(_) => return,
        Value::Null(range) => {
            if ty.is_non_null() {
                let message = localized!(
                    checker.locale,
                    "`{ty}` cannot be null",
                    "`{ty}` に `null` は書けない"
                );
                found.push(Diagnostic::error(*range, "invalid-value", message));
            }
            return;
        }
        _ => {}
    }
    let ty = ty.nullable();
    if let Some(item) = ty.item() {
        match value {
            Value::List(list) => {
                for value in &list.items {
                    mismatches(checker, value, item, choices, found);
                }
            }
            // 1 つの値は、それだけのリストとして読まれる。
            value => mismatches(checker, value, item, choices, found),
        }
        return;
    }
    let Some(entry) = checker.whole(ty.name) else {
        return;
    };
    match entry.kind() {
        TypeKind::Scalar => {
            if !is_scalar(checker, value, ty.name) {
                found.push(invalid(checker, value, ty));
            }
        }
        TypeKind::Enum => {
            if !matches!(value, Value::Enum(_)) {
                // 引用符で囲んだだけなら、外せばよい。
                let inner = match value {
                    Value::String(string) => Some(strings::value(&checker.tree.source, *string)),
                    _ => None,
                };
                let inner = inner.filter(|name| entry.values().any(|(_, v)| *v.name == **name));
                let repair = inner.map(|name| Repair::Replace(vec![name.into_owned()]));
                found.push(invalid(checker, value, ty).repaired(repair));
            }
        }
        TypeKind::Input => match value {
            Value::Object(object) => fields(checker, object, entry, choices, found),
            _ => found.push(invalid(checker, value, ty)),
        },
        // 引数に使えない型。宣言の側の誤り。
        TypeKind::Object | TypeKind::Interface | TypeKind::Union => {}
    }
}

fn invalid(checker: &Checker, value: &Value, ty: TypeView) -> Diagnostic {
    let range = value.range();
    let written = range.of(&checker.tree.source);
    let mut shown: String = written.lines().next().unwrap_or_default().into();
    if let Some((end, _)) = shown.char_indices().nth(30) {
        shown.truncate(end);
    }
    if shown.len() < written.len() {
        shown.push('…');
    }
    let message = localized!(
        checker.locale,
        "`{shown}` is not a value of `{ty}`",
        "`{shown}` は `{ty}` の値ではない"
    );
    Diagnostic::error(range, "invalid-value", message)
}

/// 初めからあるスカラーの値か。ほかのスカラーは、どんな値を受け取るか分からない。
fn is_scalar(checker: &Checker, value: &Value, name: &str) -> bool {
    let text = value.range().of(&checker.tree.source);
    match name {
        "Int" => matches!(value, Value::Int(_)) && text.parse::<i32>().is_ok(),
        "Float" => {
            matches!(value, Value::Int(_) | Value::Float(_))
                && text.parse::<f64>().is_ok_and(f64::is_finite)
        }
        "String" => matches!(value, Value::String(_)),
        "Boolean" => matches!(value, Value::Boolean(_)),
        "ID" => matches!(value, Value::String(_) | Value::Int(_)),
        _ => true,
    }
}

fn fields(
    checker: &Checker,
    object: &ObjectValue,
    entry: &TypeEntry,
    choices: u32,
    found: &mut Vec<Diagnostic>,
) {
    let mut known = Vec::new();
    for field in &object.fields {
        let name = checker.tree.text(field.name);
        let declared = entry.inputs().filter(|(_, input)| *input.name == *name);
        let mut declared = declared.peekable();
        // 知らない名前は `names` が調べる。
        if declared.peek().is_none() {
            continue;
        }
        known.push(field);
        let Some(value) = &field.value else {
            continue;
        };
        let expected =
            merged(declared.map(|(_, input)| Some(Expected::plain(input.ty.as_ref()?.view()))));
        let views: Vec<TypeView> = expected.iter().map(|one| one.ty).collect();
        any_of(checker, value, &views, choices, found);
    }
    let owner = entry.name();
    let is_given = |name: &str| {
        let mut fields = object.fields.iter();
        fields.any(|field| checker.tree.text(field.name) == name)
    };
    let required = required_inputs(entry);
    let required = required.into_iter().filter(|input| !is_given(&input.name));
    let required: Vec<_> = required.collect();
    if !required.is_empty() {
        let names = missing(checker, &required);
        let message = localized!(
            checker.locale,
            "`{owner}` requires {names}",
            "`{owner}` に必須の {names} がない"
        );
        let repair = object.is_closed.then(|| {
            let last = object.fields.last().map(|field| field.range.end);
            sample::insertion(checker, &required, last, object.range.start + 1)
        });
        found
            .push(Diagnostic::error(object.range, "missing-input-field", message).repaired(repair));
    }
    if !entry.has_directive("oneOf") {
        return;
    }
    let is_null = |field: &&Argument| matches!(field.value, Some(Value::Null(_)));
    if known.len() != object.fields.len() {
        return;
    }
    if known.len() != 1 || known.iter().any(is_null) {
        let message = localized!(
            checker.locale,
            "Exactly one field of `{owner}` must be given, and it cannot be null",
            "`{owner}` には、`null` でないフィールドをちょうど 1 つ書く"
        );
        found.push(Diagnostic::error(object.range, "one-of", message));
    }
}
