//! 引数の重複と、足りない必須の引数。

use super::checker::Checker;
use super::typed::FieldSite;
use super::{Diagnostic, Inserted, Repair};
use crate::index::InputSummary;
use crate::locale::localized;
use crate::syntax::ast::{Arguments, Name};
use crate::text::TextRange;

pub fn check_field(checker: &Checker, field: &FieldSite) {
    let Some(name) = field.node.name else {
        return;
    };
    let declared = field.declared.iter().map(|field| &*field.arguments);
    let label = format!("`{}`", field.name);
    let declared: Vec<_> = declared.collect();
    check(checker, &field.node.arguments, &declared, name, &label);
}

/// `name` は、引数を取るもの。`label` は、それを見せる文。
pub fn check(
    checker: &Checker,
    node: &Arguments,
    declared: &[&[InputSummary]],
    name: Name,
    label: &str,
) {
    let names = node.items.iter().map(|argument| argument.name);
    checker.duplicates(names, "duplicate-argument", |name| {
        localized!(
            checker.locale,
            "The argument `{name}` is written twice",
            "引数 `{name}` を 2 度書いている"
        )
    });
    let Some((first, rest)) = declared.split_first() else {
        return;
    };
    let is_given = |name: &str| {
        let mut items = node.items.iter();
        items.any(|argument| checker.tree.text(argument.name) == name)
    };
    let is_required_by = |inputs: &[InputSummary], name: &str| {
        let mut inputs = inputs.iter();
        inputs.any(|input| *input.name == *name && input.is_required())
    };
    let required = first.iter().filter(|input| {
        input.is_required()
            && !is_given(&input.name)
            && rest
                .iter()
                .all(|inputs| is_required_by(inputs, &input.name))
    });
    let required: Vec<_> = required.collect();
    if required.is_empty() {
        return;
    }
    let names = missing(checker, &required);
    let message = localized!(
        checker.locale,
        "{label} requires {names}",
        "{label} に必須の {names} がない"
    );
    let repair = match node.range {
        Some(range) if node.is_closed => {
            let last = node.items.last().map(|argument| argument.range.end);
            Some(sample::insertion(checker, &required, last, range.start + 1))
        }
        Some(_) => None,
        None => {
            let text = sample::written(checker, &required);
            Some(Repair::Insert {
                at: name.range.end,
                text: format!("({text})"),
                what: Inserted::Arguments(sample::names(&required)),
            })
        }
    };
    let range = TextRange::new(name.range.start, name.range.end);
    checker.add(Diagnostic::error(range, "missing-argument", message).repaired(repair));
}

/// 足りないものと、その型。
pub fn missing(checker: &Checker, required: &[&InputSummary]) -> String {
    let shown = required.iter().map(|input| match &input.ty {
        Some(ty) => format!("`{}: {ty}`", input.name),
        None => format!("`{}`", input.name),
    });
    let shown: Vec<_> = shown.collect();
    shown.join(&localized!(checker.locale, ", ", "・"))
}

/// 書き足す値。型に合う、いちばん短いものにする。
pub mod sample {
    use super::*;
    use crate::diagnostics::checker::required_inputs;
    use crate::index::TypeView;
    use crate::syntax::ast::TypeKind;

    /// 必須のものだけをたどる深さ。
    const DEPTH: u32 = 5;

    pub fn names(required: &[&InputSummary]) -> Vec<String> {
        required
            .iter()
            .map(|input| input.name.to_string())
            .collect()
    }

    /// `a: 0, b: ""`。
    pub fn written(checker: &Checker, required: &[&InputSummary]) -> String {
        inputs(checker, required, DEPTH)
    }

    /// 閉じた括弧の中に書き足す。`last` は、いまの最後のものの終わり、`start` は、開いた括弧の後。
    pub fn insertion(
        checker: &Checker,
        required: &[&InputSummary],
        last: Option<u32>,
        start: u32,
    ) -> Repair {
        let text = written(checker, required);
        Repair::Insert {
            at: last.unwrap_or(start),
            text: match last {
                Some(_) => format!(", {text}"),
                None => text,
            },
            what: Inserted::Arguments(names(required)),
        }
    }

    fn inputs(checker: &Checker, required: &[&InputSummary], depth: u32) -> String {
        let all = required.iter().map(|input| {
            let value = input.ty.as_ref().map(|ty| value(checker, ty.view(), depth));
            format!("{}: {}", input.name, value.unwrap_or_default())
        });
        all.collect::<Vec<_>>().join(", ")
    }

    fn value(checker: &Checker, ty: TypeView, depth: u32) -> String {
        if ty.nullable().item().is_some() {
            return "[]".into();
        }
        let entry = checker.whole(ty.name);
        match (ty.name, entry.map(|entry| (entry, entry.kind()))) {
            ("Int" | "Float", _) => "0".into(),
            ("Boolean", _) => "false".into(),
            (_, Some((entry, TypeKind::Enum))) => {
                let value = entry.values().next();
                value.map_or_else(String::new, |(_, value)| value.name.to_string())
            }
            (_, Some((entry, TypeKind::Input))) => {
                let Some(depth) = depth.checked_sub(1) else {
                    return "{}".into();
                };
                let mut required = required_inputs(entry);
                if entry.has_directive("oneOf") {
                    required = entry.inputs().map(|(_, input)| input).take(1).collect();
                }
                match &*inputs(checker, &required, depth) {
                    "" => "{}".to_owned(),
                    fields => format!("{{ {fields} }}"),
                }
            }
            _ => "\"\"".into(),
        }
    }
}
