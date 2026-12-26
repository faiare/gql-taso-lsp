//! subscription のルートのフィールドは、ちょうど 1 つ。仕様の「Single Root Field」。

use std::path::Path;

use foldhash::HashSet;

use super::checker::Checker;
use super::operations::start;
use crate::locale::localized;
use crate::resolve::possible_roots;
use crate::syntax::Tree;
use crate::syntax::ast::*;
use crate::text::TextRange;

pub fn check(checker: &Checker) {
    for node in checker.operations() {
        if node.kind == OperationKind::Subscription {
            check_operation(checker, node);
        }
    }
}

/// 展開したフラグメントの中の選択。
#[derive(Clone, Copy)]
struct Selected<'a> {
    selection: &'a Selection,
    path: &'a Path,
    tree: &'a Tree,
    /// ほかのファイルのものなら、調べるファイルの中の、広げた所。
    spread: Option<TextRange>,
}

fn check_operation(checker: &Checker, node: &Operation) {
    let locale = checker.locale;
    let Some(set) = &node.selection_set else {
        return;
    };
    let root = match *possible_roots(checker.schema, node.kind) {
        [root] => Some(root),
        // できない操作として、もう知らせている。
        [] if checker.knows_queries => return,
        _ => None,
    };
    let mut left: Vec<Selected> = Vec::new();
    push(&mut left, set, checker.path, checker.tree, None);
    let mut visited: HashSet<*const Fragment> = HashSet::default();
    let mut names: Vec<&str> = Vec::new();
    // 分からないものがあれば、足りないとは言えない。
    let mut is_known = true;
    while let Some(selected) = left.pop() {
        let Selected {
            selection,
            path,
            tree,
            spread,
        } = selected;
        let directives = match selection {
            Selection::Field(node) => &node.directives,
            Selection::Spread(node) => &node.directives,
            Selection::Inline(node) => &node.directives,
        };
        for directive in directives {
            let name = directive.name.map_or("", |name| tree.text(name));
            if matches!(name, "skip" | "include") {
                let message = localized!(
                    locale,
                    "`@{name}` cannot be used on the root field of a subscription",
                    "subscription のルートでは `@{name}` を使えない"
                );
                let range = spread.unwrap_or(directive.range);
                checker.error(range, "subscription-root", message);
            }
        }
        match selection {
            Selection::Field(node) => {
                let (Some(name), Some(response)) = (node.name, node.response_name()) else {
                    continue;
                };
                let range = spread.unwrap_or(TextRange::new(response.range.start, name.range.end));
                let response = tree.text(response);
                if tree.text(name).starts_with("__") {
                    let message = localized!(
                        locale,
                        "The root field of a subscription cannot be an introspection field",
                        "subscription のルートでは、スキーマを調べるフィールドを選べない"
                    );
                    checker.error(range, "subscription-root", message);
                }
                if !names.is_empty() && !names.contains(&response) {
                    let message = localized!(
                        locale,
                        "A subscription can have only one root field",
                        "subscription のルートで選べるフィールドは 1 つだけ"
                    );
                    checker.error(range, "subscription-root", message);
                }
                names.push(response);
            }
            Selection::Spread(node) => {
                let Some(name) = node.name else {
                    is_known = false;
                    continue;
                };
                let Some(source) = checker.fragment(path, tree.text(name)) else {
                    is_known = false;
                    continue;
                };
                is_known &= !source.has_holes();
                if !visited.insert(source.node) {
                    continue;
                }
                let condition = source.node.type_condition;
                let condition = condition.map(|name| source.tree.text(name));
                match applies(checker, condition, root) {
                    Some(true) => {}
                    Some(false) => continue,
                    None => {
                        is_known = false;
                        continue;
                    }
                }
                if let Some(set) = &source.node.selection_set {
                    let is_own = source.path == checker.path;
                    let spread = spread.or((!is_own).then_some(name.range));
                    push(&mut left, set, source.path, source.tree, spread);
                }
            }
            Selection::Inline(node) => {
                let condition = node.type_condition.map(|name| tree.text(name));
                let does_apply = if node.on.is_none() {
                    Some(true)
                } else {
                    applies(checker, condition, root)
                };
                match (does_apply, &node.selection_set) {
                    (Some(true), Some(set)) => push(&mut left, set, path, tree, spread),
                    (Some(_), _) => {}
                    (None, _) => is_known = false,
                }
            }
        }
    }
    if names.is_empty() && is_known {
        let message = localized!(
            locale,
            "A subscription must select one root field",
            "subscription のルートで、フィールドを 1 つ選ぶ"
        );
        checker.error(start(node), "subscription-root", message);
    }
}

/// 書かれた順に取り出せるように積む。
fn push<'a>(
    left: &mut Vec<Selected<'a>>,
    set: &'a SelectionSet,
    path: &'a Path,
    tree: &'a Tree,
    spread: Option<TextRange>,
) {
    left.extend(set.selections.iter().rev().map(|selection| Selected {
        selection,
        path,
        tree,
        spread,
    }));
}

/// 型の条件が、ルートの型に当てはまるか。分からなければ `None`。
fn applies(checker: &Checker, condition: Option<&str>, root: Option<&str>) -> Option<bool> {
    let (condition, root) = (condition?, root?);
    if condition == root {
        return Some(true);
    }
    checker.whole(condition)?;
    let possible = checker.schema.possible_types(condition);
    Some(possible.iter().any(|name| &***name == root))
}
