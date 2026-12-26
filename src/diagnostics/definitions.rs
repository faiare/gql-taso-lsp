//! 同じファイルの中の、宣言の重複と、`extend` の相手。
//!
//! ほかのファイルとの重複は、スキーマの写しかもしれないので、誤りにしない。

use foldhash::HashMap;

use super::checker::Checker;
use super::directives::is_once;
use super::{Diagnostic, Repair};
use crate::frameworks::is_implicit_type;
use crate::index::TypeEntry;
use crate::locale::localized;
use crate::syntax::ast::*;

pub fn check(checker: &Checker) {
    let locale = checker.locale;
    let definitions = checker.types().filter(|(node, _)| node.extend.is_none());
    checker.duplicates(
        definitions.filter_map(|(node, _)| node.name),
        "duplicate-type",
        |name| {
            localized!(
                locale,
                "Another type in this file is named `{name}`",
                "型 `{name}` が、このファイルにもう 1 つある"
            )
        },
    );
    let directives = checker.sound().filter_map(|definition| match definition {
        Definition::Directive(node) => Some(node),
        _ => None,
    });
    let directives: Vec<_> = directives.collect();
    let names = directives.iter().filter(|node| node.extend.is_none());
    checker.duplicates(
        names.filter_map(|node| node.name),
        "duplicate-directive",
        |name| {
            localized!(
                locale,
                "Another directive in this file is named `@{name}`",
                "ディレクティブ `@{name}` が、このファイルにもう 1 つある"
            )
        },
    );
    let mut parts: HashMap<(u32, &str), Vec<&[Directive]>> = HashMap::default();
    for node in directives {
        arguments(checker, &node.arguments);
        if let Some(name) = node.name {
            let section = checker.section(name.range).range.start;
            let key = (section, checker.tree.text(name));
            let parts = parts.entry(key).or_default();
            // 重複した定義は、別のもの。
            if node.extend.is_some() || parts.is_empty() {
                parts.push(&node.directives);
            }
        }
    }
    for parts in parts.values() {
        repeated(checker, parts);
    }
    let mut sections: Vec<Vec<&SchemaDefinition>> = Vec::new();
    for definition in checker.sound() {
        if let Definition::Schema(node) = definition {
            let here = checker.section(node.range).range;
            match sections.last_mut() {
                Some(last) if checker.section(last[0].range).range == here => last.push(node),
                _ => sections.push(vec![node]),
            }
        }
    }
    for schemas in &sections {
        check_schemas(checker, schemas);
    }
    types(checker);
}

/// 1 つの文書の `schema`。
fn check_schemas(checker: &Checker, schemas: &[&SchemaDefinition]) {
    let locale = checker.locale;
    let mut definitions = schemas.iter().filter(|node| node.extend.is_none());
    if let Some(first) = definitions.next() {
        for node in definitions {
            let message = localized!(
                locale,
                "There can be only one `schema` in a file",
                "`schema` が、このファイルにもう 1 つある"
            );
            checker.add(
                Diagnostic::error(node.keyword, "duplicate-schema", message)
                    .related(checker.here(first.keyword), checker.first_text()),
            );
        }
    }
    let roots = schemas.iter().flat_map(|node| &node.roots);
    checker.duplicates(roots.map(|root| root.operation), "duplicate-root", |name| {
        localized!(
            locale,
            "The type of `{name}` is already given",
            "`{name}` の型を 2 度書いている"
        )
    });
    let parts: Vec<_> = schemas.iter().map(|node| &*node.directives).collect();
    repeated(checker, &parts);
}

/// 型ごとの、定義と拡張。
fn types(checker: &Checker) {
    let mut groups: Vec<Vec<&TypeDefinition>> = Vec::new();
    // 同じ名前の定義がまた現れたら、別の組にする。型の重複として、もう知らせている。
    let mut numbers: HashMap<(u32, &str), (usize, bool)> = HashMap::default();
    for (node, name) in checker.types() {
        arguments_of_fields(checker, node);
        extension(checker, node, name);
        let is_definition = node.extend.is_none();
        let key = (checker.section(node.range).range.start, name);
        let number = numbers.get(&key).copied();
        match number {
            Some((number, has_definition)) if !(is_definition && has_definition) => {
                groups[number].push(node);
                numbers.insert(key, (number, has_definition || is_definition));
            }
            _ => {
                numbers.entry(key).or_insert((groups.len(), is_definition));
                groups.push(vec![node]);
            }
        }
    }
    let locale = checker.locale;
    for parts in groups {
        let fields = parts.iter().flat_map(|node| {
            let fields = node.fields.iter().map(|field| field.name);
            fields.chain(node.inputs.iter().map(|input| input.name))
        });
        checker.duplicates(fields, "duplicate-field", |name| {
            localized!(
                locale,
                "The field `{name}` is defined twice",
                "フィールド `{name}` を 2 度宣言している"
            )
        });
        let values = parts.iter().flat_map(|node| &node.values);
        checker.duplicates(
            values.map(|value| value.name),
            "duplicate-enum-value",
            |name| {
                localized!(
                    locale,
                    "The value `{name}` is defined twice",
                    "値 `{name}` を 2 度宣言している"
                )
            },
        );
        let members = parts.iter().flat_map(|node| node.members.iter().copied());
        checker.duplicates(members, "duplicate-member", |name| {
            localized!(
                locale,
                "`{name}` is already in this union",
                "`{name}` を、この union に 2 度書いている"
            )
        });
        let interfaces = parts
            .iter()
            .flat_map(|node| node.interfaces.iter().copied());
        checker.duplicates(interfaces, "duplicate-interface", |name| {
            localized!(
                locale,
                "`{name}` is already implemented",
                "`{name}` の実装を 2 度書いている"
            )
        });
        let parts: Vec<_> = parts.iter().map(|node| &*node.directives).collect();
        repeated(checker, &parts);
    }
}

fn arguments_of_fields(checker: &Checker, node: &TypeDefinition) {
    for field in &node.fields {
        arguments(checker, &field.arguments);
    }
}

fn arguments(checker: &Checker, nodes: &[InputValueDefinition]) {
    checker.duplicates(
        nodes.iter().map(|node| node.name),
        "duplicate-argument",
        |name| {
            localized!(
                checker.locale,
                "The argument `{name}` is defined twice",
                "引数 `{name}` を 2 度宣言している"
            )
        },
    );
}

/// 定義と拡張の両方に付けた、1 度だけのディレクティブ。1 か所の中の重複は `directives` が調べる。
fn repeated(checker: &Checker, parts: &[&[Directive]]) {
    let mut known: HashMap<&str, &Directive> = HashMap::default();
    for nodes in parts {
        let mut own: Vec<(&str, &Directive)> = Vec::new();
        for node in *nodes {
            let Some(name) = node.name.map(|name| checker.tree.text(name)) else {
                continue;
            };
            let declared = checker.schema.directive(name);
            if declared.is_empty() || !declared.iter().all(is_once) {
                continue;
            }
            if let Some(first) = known.get(name) {
                let message = localized!(
                    checker.locale,
                    "`@{name}` is already used on this definition",
                    "`@{name}` は、この定義にもう付いている"
                );
                checker.add(
                    Diagnostic::error(node.range, "repeated-directive", message)
                        .related(checker.here(first.range), checker.first_text()),
                );
            }
            own.push((name, node));
        }
        for (name, node) in own {
            known.entry(name).or_insert(node);
        }
    }
}

/// `extend` の相手。
fn extension(checker: &Checker, node: &TypeDefinition, name: &str) {
    let (Some(_), Some(at)) = (node.extend, node.name) else {
        return;
    };
    let locale = checker.locale;
    let entry = checker.schema.ty(name);
    let kinds = entry.into_iter().flat_map(TypeEntry::definitions);
    let kinds: Vec<TypeKind> = kinds.map(|definition| definition.item.kind).collect();
    if kinds.is_empty() {
        // ルートの型は、`extend` だけで書く流儀がある。
        let mut roots = OperationKind::ALL.into_iter();
        let is_root = roots.any(|kind| kind.default_type() == name);
        if !checker.knows_types || is_root || is_implicit_type(name) {
            return;
        }
        let defined = checker.schema.types();
        let defined = defined.filter(|entry| entry.definitions().next().is_some());
        let names = defined.map(|entry| &**entry.name());
        let (hint, names) = checker.suggest(name, names.filter(|name| !name.starts_with("__")));
        let message = localized!(
            locale,
            "The type `{name}` to extend is not defined",
            "拡張する型 `{name}` の定義が見つからない"
        );
        let repair = (!names.is_empty()).then_some(Repair::Replace(names));
        checker.add(Diagnostic::error(at.range, "unknown-type", message + &hint).repaired(repair));
    } else if !kinds.contains(&node.kind) {
        let (kind, written) = (kinds[0].keyword(), node.kind.keyword());
        let message = localized!(
            locale,
            "`{name}` is a {kind}, not a {written}",
            "`{name}` は {written} でなく {kind}"
        );
        let repair = Repair::Replace(vec![kind.to_owned()]);
        checker.add(
            Diagnostic::error(node.keyword, "mismatched-extension", message)
                .repaired((kinds.len() == 1).then_some(repair)),
        );
    }
}
