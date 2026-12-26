//! 非推奨のフィールド・引数・enum の値の使用。誤りではない。

use super::checker::Checker;
use super::{Diagnostic, Tag};
use crate::index::{InputSummary, Name};
use crate::locale::localized;
use crate::resolve::{ArgumentOwner, Symbol, walk_certain};

pub fn check(checker: &Checker) {
    walk_certain(checker.tree, checker.schema, |occurrence| {
        if occurrence.is_definition {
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
fn reason<'a>(checker: &Checker<'a>, symbol: Symbol) -> Option<&'a Name> {
    let schema = checker.schema;
    let named = |inputs: &'a [InputSummary], name: &str| {
        let mut inputs = inputs.iter();
        inputs.find(|input| *input.name == *name)
    };
    let all: Vec<Option<&Name>> = match symbol {
        Symbol::Field { owner, name } => schema
            .fields_named(owner?, name)
            .map(|(_, field)| field.deprecated.as_ref())
            .collect(),
        Symbol::Argument {
            owner:
                ArgumentOwner::Field {
                    owner: Some(owner),
                    field,
                },
            name,
        } => schema
            .fields_named(owner, field)
            .filter_map(|(_, field)| Some(named(&field.arguments, name)?.deprecated.as_ref()))
            .collect(),
        Symbol::Argument {
            owner: ArgumentOwner::Directive(directive),
            name,
        } => schema
            .directive(directive)
            .iter()
            .filter_map(|one| Some(named(&one.item.arguments, name)?.deprecated.as_ref()))
            .collect(),
        Symbol::InputField { owner, name } => {
            let inputs = schema.ty(owner?)?.inputs();
            let inputs = inputs.filter(|(_, input)| *input.name == *name);
            inputs.map(|(_, input)| input.deprecated.as_ref()).collect()
        }
        Symbol::EnumValue { owner, name } => {
            let values = schema.ty(owner?)?.values();
            let values = values.filter(|(_, value)| *value.name == *name);
            values.map(|(_, value)| value.deprecated.as_ref()).collect()
        }
        Symbol::Directive(name) => schema
            .directive(name)
            .iter()
            .map(|declared| declared.item.deprecated.as_ref())
            .collect(),
        _ => return None,
    };
    all.into_iter()
        .collect::<Option<Vec<_>>>()?
        .first()
        .copied()
}
