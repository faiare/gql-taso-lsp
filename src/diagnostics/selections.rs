//! 選択 `{ … }` の要る所と、書けない所。

use super::checker::Checker;
use super::typed::FieldSite;
use super::{Diagnostic, Inserted, Repair};
use crate::locale::localized;
use crate::resolve::certain_field_type;
use crate::syntax::ast::TypeKind;

pub fn check(checker: &Checker, field: &FieldSite) {
    let (Some(owner), Some(name)) = (field.owner, field.node.name) else {
        return;
    };
    let Some(ty) = certain_field_type(checker.schema, owner, field.name) else {
        return;
    };
    let Some(kind) = checker.kind(ty) else {
        return;
    };
    let field_name = field.name;
    match &field.node.selection_set {
        None if kind.is_composite() => {
            let message = localized!(
                checker.locale,
                "`{field_name}` of type `{ty}` needs a selection of fields",
                "`{field_name}`（`{ty}`）には、フィールドの選択 `{{ }}` が要る"
            );
            let inner = if checker.schema.field(ty, "id").is_some() {
                "id"
            } else {
                "__typename"
            };
            let repair = Repair::Insert {
                at: field.node.range.end,
                text: format!(" {{ {inner} }}"),
                what: Inserted::Selection,
            };
            checker.add(
                Diagnostic::error(name.range, "missing-selection", message).repaired(Some(repair)),
            );
        }
        Some(set) if matches!(kind, TypeKind::Scalar | TypeKind::Enum) => {
            let message = localized!(
                checker.locale,
                "`{field_name}` of type `{ty}` has no fields to select",
                "`{field_name}`（`{ty}`）には、選べるフィールドがない"
            );
            checker.error(set.range, "unexpected-selection", message);
        }
        _ => {}
    }
}
