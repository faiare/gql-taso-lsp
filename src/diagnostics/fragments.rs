//! フラグメントの定義と、それを広げる所。

use std::path::Path;

use foldhash::HashMap;

use super::checker::{Checker, Source, spreads_of};
use super::graph::components;
use super::{Diagnostic, Tag};
use crate::locale::localized;
use crate::syntax::ast::*;
use crate::text::TextRange;

pub fn check(checker: &Checker) {
    let locale = checker.locale;
    let names = checker.own_fragments().filter_map(|node| node.name);
    checker.duplicates(names, "duplicate-fragment", |name| {
        localized!(
            locale,
            "Another fragment in this file is named `{name}`",
            "フラグメント `{name}` が、このファイルにもう 1 つある"
        )
    });
    unused(checker);
    cyclic(checker);
    for node in checker.own_fragments() {
        check_condition(checker, node.type_condition);
    }
}

/// どこでも広げていないもの。
fn unused(checker: &Checker) {
    let schema = checker.schema;
    // 読めていない所で使っているかもしれない。
    if !schema.has_all_uses() || checker.own_fragments().next().is_none() {
        return;
    }
    let operations = schema.operations().iter().map(|one| &one.item.spreads);
    let fragments = schema.fragments().flatten().map(|one| &one.item.spreads);
    let used: foldhash::HashSet<&str> = operations
        .chain(fragments)
        .flat_map(|spreads| spreads.iter().map(|name| &**name))
        .collect();
    for name in checker.own_fragments().filter_map(|node| node.name) {
        let text = checker.tree.text(name);
        if !used.contains(text) {
            let message = localized!(
                checker.locale,
                "The fragment `{text}` is not used",
                "フラグメント `{text}` は使われていない"
            );
            checker.add(Diagnostic::hint(
                name.range,
                "unused-fragment",
                message,
                Tag::Unnecessary,
            ));
        }
    }
}

/// 自分の中で、自分を広げるもの。
fn cyclic(checker: &Checker) {
    let own = checker.own_fragments().filter_map(|node| {
        let name = checker.tree.text(node.name?);
        checker.fragment(checker.path, name)
    });
    let mut nodes: Vec<Source> = Vec::new();
    let mut numbers: HashMap<*const Fragment, usize> = HashMap::default();
    for source in own {
        numbers.entry(source.node).or_insert_with(|| {
            nodes.push(source);
            nodes.len() - 1
        });
    }
    let count = nodes.len();
    let mut edges: Vec<Vec<usize>> = Vec::new();
    // 調べるファイルのフラグメントの、広げる所。
    let mut spreads: Vec<(usize, Name, usize)> = Vec::new();
    while let Some(source) = nodes.get(edges.len()).copied() {
        let from = edges.len();
        let mut targets = Vec::new();
        for name in spreads_of(source.node.selection_set.as_ref()) {
            let Some(target) = checker.fragment(source.path, source.tree.text(name)) else {
                continue;
            };
            let number = *numbers.entry(target.node).or_insert_with(|| {
                nodes.push(target);
                nodes.len() - 1
            });
            targets.push(number);
            if from < count {
                spreads.push((from, name, number));
            }
        }
        edges.push(targets);
    }
    let components = components(&edges);
    for (from, name, target) in spreads {
        if components[from] == components[target] {
            let text = checker.tree.text(name);
            let message = localized!(
                checker.locale,
                "`{text}` spreads itself in a cycle",
                "`{text}` を広げると、元のフラグメントに戻り、終わらない"
            );
            checker.error(name.range, "fragment-cycle", message);
        }
    }
}

pub fn check_spread(checker: &Checker, node: &FragmentSpread, owner: Option<&str>) {
    let (Some(name), Some(owner)) = (node.name, owner) else {
        return;
    };
    let text = checker.tree.text(name);
    let conditions = conditions(checker, checker.path, text);
    // どの宣言でも、当てはまらないか。
    let is_impossible = |condition: &Option<&str>| {
        condition.is_some_and(|condition| never(checker, owner, condition))
    };
    if !conditions.is_empty() && conditions.iter().all(is_impossible) {
        let condition = conditions[0].unwrap_or_default();
        impossible(checker, name.range, owner, condition);
    }
}

/// `...name` の指しうるフラグメントの、型の条件。
fn conditions<'a>(checker: &Checker<'a>, from: &Path, name: &str) -> Vec<Option<&'a str>> {
    let all = checker.schema.fragment(name);
    let own: Vec<_> = all.iter().filter(|one| *one.path == *from).collect();
    let all = if own.is_empty() {
        all.iter().collect()
    } else {
        own
    };
    let conditions = all.iter().map(|one| one.item.type_condition.as_ref());
    conditions
        .map(|condition| condition.map(|name| &*name.name))
        .collect()
}

pub fn check_inline(checker: &Checker, node: &InlineFragment, owner: Option<&str>) {
    check_condition(checker, node.type_condition);
    let (Some(name), Some(owner)) = (node.type_condition, owner) else {
        return;
    };
    let condition = checker.tree.text(name);
    if never(checker, owner, condition) {
        impossible(checker, name.range, owner, condition);
    }
}

fn check_condition(checker: &Checker, name: Option<Name>) {
    let Some(name) = name else {
        return;
    };
    let text = checker.tree.text(name);
    if let Some(kind) = checker.kind(text)
        && !kind.is_composite()
    {
        let kind = kind.keyword();
        let message = localized!(
            checker.locale,
            "A fragment cannot be on `{text}`, which is a {kind}",
            "`{text}` は {kind} なので、フラグメントの型にできない"
        );
        checker.error(name.range, "invalid-fragment-type", message);
    }
}

/// 型 `owner` の値が、型 `condition` になることがないか。
fn never(checker: &Checker, owner: &str, condition: &str) -> bool {
    if !checker.knows_queries || owner == condition {
        return false;
    }
    let is_composite = |name| checker.kind(name).is_some_and(TypeKind::is_composite);
    if !is_composite(owner) || !is_composite(condition) {
        return false;
    }
    let owners = checker.schema.possible_types(owner);
    let conditions = checker.schema.possible_types(condition);
    // 実装する型が手元に 1 つもなければ、書き足す途中かもしれない。
    !owners.is_empty()
        && !conditions.is_empty()
        && owners
            .iter()
            .all(|name| conditions.binary_search(name).is_err())
}

fn impossible(checker: &Checker, range: TextRange, owner: &str, condition: &str) {
    let message = localized!(
        checker.locale,
        "`{owner}` can never be `{condition}`",
        "`{owner}` が `{condition}` になることはない"
    );
    checker.error(range, "impossible-fragment", message);
}
