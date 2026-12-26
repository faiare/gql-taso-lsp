//! 操作の名前と種類。

use foldhash::HashMap;

use super::Diagnostic;
use super::checker::Checker;
use crate::locale::localized;
use crate::resolve::possible_roots;
use crate::syntax::ast::{Definition, Operation};
use crate::text::TextRange;

pub fn check(checker: &Checker) {
    let locale = checker.locale;
    let names = checker.operations().filter_map(|node| node.name);
    checker.duplicates(names, "duplicate-operation", |name| {
        localized!(
            locale,
            "Another operation in this file is named `{name}`",
            "操作 `{name}` が、このファイルにもう 1 つある"
        )
    });
    // 1 つの `.tsx` にも、別々の文書がいくつも書かれる。
    let mut counts: HashMap<TextRange, usize> = HashMap::default();
    for definition in &checker.tree.document.definitions {
        if let Definition::Operation(node) = definition {
            *counts.entry(checker.section(node.range).range).or_default() += 1;
        }
    }
    for node in checker.operations() {
        if node.name.is_none() && counts[&checker.section(node.range).range] > 1 {
            let message = localized!(
                locale,
                "An operation without a name must be the only one in the file",
                "名前のない操作は、ほかの操作と一緒に書けない"
            );
            checker.error(start(node), "lone-anonymous-operation", message);
        }
        if checker.knows_queries && possible_roots(checker.schema, node.kind).is_empty() {
            let kind = node.kind.keyword();
            let message = localized!(
                locale,
                "The schema does not support `{kind}` operations",
                "このスキーマでは `{kind}` の操作はできない"
            );
            checker.add(Diagnostic::error(
                start(node),
                "unsupported-operation",
                message,
            ));
        }
    }
}

/// 操作の始まりの、キーワードか `{`。
pub fn start(node: &Operation) -> TextRange {
    node.keyword.unwrap_or_else(|| {
        let set = node.selection_set.as_ref().map(|set| set.range);
        let start = set.unwrap_or(node.range).start;
        TextRange::new(start, start + 1)
    })
}
