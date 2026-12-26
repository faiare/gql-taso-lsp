//! 宣言の中の型の種類と、名前の決まり。仕様の 3 章の「Type Validation」。

use super::checker::Checker;
use crate::locale::localized;
use crate::syntax::ast::*;

pub fn check(checker: &Checker) {
    for definition in checker.sound() {
        match definition {
            Definition::Schema(node) => roots(checker, node),
            Definition::Type(node) => ty(checker, node),
            Definition::Directive(node) => {
                if node.extend.is_none() {
                    reserved(checker, node.name);
                }
                inputs(checker, &node.arguments);
            }
            Definition::Operation(_) | Definition::Fragment(_) => {}
        }
    }
}

/// `__` で始まる名前。
fn reserved(checker: &Checker, name: Option<Name>) {
    let Some(name) = name else {
        return;
    };
    let text = checker.tree.text(name);
    if text.starts_with("__") {
        let message = localized!(
            checker.locale,
            "Names starting with `__` are reserved by GraphQL",
            "`__` で始まる名前は、GraphQL が使うもの"
        );
        checker.error(name.range, "reserved-name", message);
    }
}

fn roots(checker: &Checker, node: &SchemaDefinition) {
    let locale = checker.locale;
    for root in &node.roots {
        let Some(name) = root.ty else {
            continue;
        };
        let text = checker.tree.text(name);
        if let Some(kind) = checker.kind(text)
            && kind != TypeKind::Object
        {
            let kind = kind.keyword();
            let message = localized!(
                locale,
                "The root type `{text}` must be a type, not a {kind}",
                "`{text}` は {kind} なので、ルートの型にできない"
            );
            checker.error(name.range, "invalid-root-type", message);
        }
    }
    let types = node.roots.iter().filter(|root| {
        // 同じ操作を 2 度書いたものは、その重複として知らせる。
        let operation = checker.tree.text(root.operation);
        let first = node
            .roots
            .iter()
            .find(|other| checker.tree.text(other.operation) == operation);
        first.is_some_and(|first| std::ptr::eq(first, *root))
    });
    let types: Vec<Name> = types.filter_map(|root| root.ty).collect();
    checker.duplicates(types, "duplicate-root-type", |name| {
        localized!(
            locale,
            "`{name}` is already the root type of another operation",
            "`{name}` は、ほかの操作のルートの型になっている"
        )
    });
}

fn ty(checker: &Checker, node: &TypeDefinition) {
    let locale = checker.locale;
    let Some(name) = node.name else {
        return;
    };
    let text = checker.tree.text(name);
    // 初めからある型も書き出すスキーマがある。
    if let Some(builtin) = checker.schema.ty(text)
        && text.starts_with("__")
        && !builtin.is_builtin()
        && !is_introspection(text)
        && node.extend.is_none()
    {
        reserved(checker, Some(name));
    }
    empty(checker, node, name);
    for field in &node.fields {
        reserved(checker, Some(field.name));
        if let Some((name, kind)) = kind(checker, field.ty.as_ref())
            && !kind.is_output()
        {
            let text = checker.tree.text(name);
            let message = localized!(
                locale,
                "A field cannot return `{text}`, which is an input",
                "`{text}` は input なので、フィールドの結果の型にできない"
            );
            checker.error(name.range, "invalid-field-type", message);
        }
        inputs(checker, &field.arguments);
    }
    inputs(checker, &node.inputs);
    one_of(checker, node, text);
    for value in &node.values {
        reserved(checker, Some(value.name));
    }
    for member in &node.members {
        let text = checker.tree.text(*member);
        if let Some(kind) = checker.kind(text)
            && kind != TypeKind::Object
        {
            let kind = kind.keyword();
            let message = localized!(
                locale,
                "A union can contain only types, and `{text}` is a {kind}",
                "union に書けるのは type だけで、`{text}` は {kind}"
            );
            checker.error(member.range, "invalid-member", message);
        }
    }
    for interface in &node.interfaces {
        let text = checker.tree.text(*interface);
        if let Some(kind) = checker.kind(text)
            && kind != TypeKind::Interface
        {
            let kind = kind.keyword();
            let message = localized!(
                locale,
                "Only interfaces can be implemented, and `{text}` is a {kind}",
                "実装できるのは interface だけで、`{text}` は {kind}"
            );
            checker.error(interface.range, "invalid-interface", message);
        }
    }
}

/// スキーマを調べるための、仕様で決まった型の名前か。
fn is_introspection(name: &str) -> bool {
    matches!(
        name,
        "__Schema"
            | "__Type"
            | "__TypeKind"
            | "__Field"
            | "__InputValue"
            | "__EnumValue"
            | "__Directive"
            | "__DirectiveLocation"
    )
}

/// 拡張を合わせても、中身のない型。
fn empty(checker: &Checker, node: &TypeDefinition, name: Name) {
    let text = checker.tree.text(name);
    let mut roots = OperationKind::ALL.into_iter();
    // ルートの型は空で定義し、ほかの所で足す流儀がある。
    let is_root = roots.any(|kind| kind.default_type() == text);
    if node.extend.is_some() || is_root || !checker.schema.is_closed() {
        return;
    }
    let Some(entry) = checker.whole(text) else {
        return;
    };
    let is_empty = match entry.kind() {
        TypeKind::Scalar => false,
        TypeKind::Object | TypeKind::Interface => entry.fields().next().is_none(),
        TypeKind::Union => entry.members().next().is_none(),
        TypeKind::Enum => entry.values().next().is_none(),
        TypeKind::Input => entry.inputs().next().is_none(),
    };
    if is_empty {
        let message = localized!(
            checker.locale,
            "`{text}` has no contents",
            "`{text}` に中身がない"
        );
        checker.error(name.range, "empty-type", message);
    }
}

/// いちばん内側の型の名前と、種類。
fn kind(checker: &Checker, ty: Option<&Type>) -> Option<(Name, TypeKind)> {
    let name = ty?.name()?;
    Some((name, checker.kind(checker.tree.text(name))?))
}

/// 引数か、input のフィールド。
fn inputs(checker: &Checker, nodes: &[InputValueDefinition]) {
    let locale = checker.locale;
    for node in nodes {
        reserved(checker, Some(node.name));
        if let Some((name, kind)) = kind(checker, node.ty.as_ref())
            && !kind.is_input()
        {
            let text = checker.tree.text(name);
            let kind = kind.keyword();
            let message = localized!(
                locale,
                "`{text}` is a {kind} and cannot be used for input",
                "`{text}` は {kind} なので、入力の型にできない"
            );
            checker.error(name.range, "invalid-input-type", message);
        }
        let deprecated = node.directives.iter().find(|directive| {
            let name = directive.name.map(|name| checker.tree.text(name));
            name == Some("deprecated")
        });
        if let Some(deprecated) = deprecated
            && node.default.is_none()
            && matches!(node.ty, Some(Type::NonNull { .. }))
        {
            let name = checker.tree.text(node.name);
            let message = localized!(
                locale,
                "`{name}` is required and cannot be deprecated",
                "`{name}` は必須なので、非推奨にできない"
            );
            checker.error(deprecated.range, "deprecated-required", message);
        }
    }
}

/// `@oneOf` の input は、どのフィールドも省けて、既定の値を持たない。
fn one_of(checker: &Checker, node: &TypeDefinition, name: &str) {
    let locale = checker.locale;
    let own = node.directives.iter().find(|directive| {
        let name = directive.name.map(|name| checker.tree.text(name));
        name == Some("oneOf")
    });
    if let (Some(own), Some(_)) = (own, node.extend) {
        let message = localized!(
            locale,
            "`@oneOf` cannot be added by an extension",
            "`@oneOf` は、extend では足せない"
        );
        checker.error(own.range, "misplaced-directive", message);
    }
    // 重なった定義のうち、付いているものだけに当てはまる。
    let is_one_of = own.is_some()
        || (node.extend.is_some()
            && checker.whole(name).is_some_and(|entry| {
                let mut definitions = entry.definitions();
                definitions.all(|part| part.item.directives.iter().any(|name| &**name == "oneOf"))
            }));
    if !is_one_of || node.kind != TypeKind::Input {
        return;
    }
    for input in &node.inputs {
        let name = checker.tree.text(input.name);
        if let Some(ty @ Type::NonNull { .. }) = &input.ty {
            let message = localized!(
                locale,
                "`{name}` must be nullable in an input with `@oneOf`",
                "`@oneOf` の input では、`{name}` の型に `!` を付けられない"
            );
            checker.error(ty.range(), "one-of-field", message);
        }
        if let Some(default) = &input.default {
            let message = localized!(
                locale,
                "`{name}` cannot have a default value in an input with `@oneOf`",
                "`@oneOf` の input では、`{name}` に既定の値を書けない"
            );
            checker.error(default.range(), "one-of-field", message);
        }
    }
}
