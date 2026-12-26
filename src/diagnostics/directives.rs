//! ディレクティブを付けられる場所と、重複と、引数。

use super::Diagnostic;
use super::arguments;
use super::checker::Checker;
use crate::frameworks::is_client_directive;
use crate::index::{Declared, DirectiveSummary, is_introspection};
use crate::locale::localized;
use crate::syntax::ast::{Directive, DirectiveLocation};

/// `nodes` は、1 か所に付いたもの。
pub fn check(checker: &Checker, nodes: &[Directive], location: DirectiveLocation) {
    let locale = checker.locale;
    for (at, node) in nodes.iter().enumerate() {
        let Some(name) = node.name else {
            continue;
        };
        let text = checker.tree.text(name);
        let declared = checker.schema.directive(text);
        let inputs = declared.iter().map(|declared| &*declared.item.arguments);
        let inputs: Vec<_> = inputs.collect();
        let label = format!("`@{text}`");
        arguments::check(checker, &node.arguments, &inputs, name, &label);
        if declared.is_empty() {
            continue;
        }
        // 知らない場所しか書かれていない宣言は、判断に使えない。
        let mut locations = declared.iter().map(|declared| &declared.item.locations);
        let is_client = location.is_executable() && is_client_directive(text);
        if !is_client && locations.all(|known| !known.is_empty() && !known.contains(&location)) {
            let place = location.name();
            let message = localized!(
                locale,
                "`@{text}` cannot be used on {place}",
                "`@{text}` は {place} には付けられない"
            );
            checker.error(node.range, "misplaced-directive", message);
        }
        let first = nodes[..at].iter().find(|other| {
            other
                .name
                .is_some_and(|name| checker.tree.text(name) == text)
        });
        if let Some(first) = first
            && declared.iter().all(is_once)
        {
            let message = localized!(
                locale,
                "`@{text}` can be used only once here",
                "`@{text}` は 1 か所に 1 度だけ付けられる"
            );
            checker.add(
                Diagnostic::error(node.range, "repeated-directive", message)
                    .related(checker.here(first.range), checker.first_text()),
            );
        }
    }
}

/// 1 か所に 1 度だけと言えるか。introspection の JSON は、`isRepeatable` を含まないことがある。
pub fn is_once(declared: &Declared<DirectiveSummary>) -> bool {
    !declared.item.is_repeatable && !is_introspection(&declared.path)
}
