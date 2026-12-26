//! 非推奨のフィールド・引数・enum の値の使用。誤りではない。

use super::checker::Checker;
use super::{Diagnostic, Tag};
use crate::declarations::find;
use crate::index::Name;
use crate::locale::localized;
use crate::resolve::{Symbol, walk_certain};

pub fn check(checker: &Checker) {
    walk_certain(checker.tree, checker.schema, |occurrence| {
        // 型とフラグメントには、`@deprecated` を付けられない。スキーマのファイルの名前のほとんどは型。
        let is_never = matches!(occurrence.symbol, Symbol::Type(_) | Symbol::Fragment(_));
        if occurrence.is_definition || is_never {
            return;
        }
        let Some(reason) = reason(checker, occurrence.symbol) else {
            return;
        };
        let name = occurrence.symbol.name();
        let message = if reason.is_empty() {
            localized!(
                checker.locale,
                "`{name}` is deprecated",
                "`{name}` は非推奨"
            )
        } else {
            localized!(
                checker.locale,
                "`{name}` is deprecated: {reason}",
                "`{name}` は非推奨: {reason}"
            )
        };
        let range = occurrence.range;
        checker.add(Diagnostic::hint(
            range,
            "deprecated",
            message,
            Tag::Deprecated,
        ));
    });
}

/// すべての宣言が非推奨のときの、初めの理由。
fn reason<'a>(checker: &Checker<'a>, symbol: Symbol<'a>) -> Option<&'a Name> {
    let mut all = find(symbol, checker.schema).map(|(_, item)| item.deprecated());
    let first = all.next()??;
    all.all(|other| other.is_some()).then_some(first)
}
