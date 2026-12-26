//! 宣言の一覧。1 つのファイルのアウトライン（[`outline`]）と、索引からの検索（[`search`]）。

pub mod outline;
pub mod search;

use crate::syntax::ast::TypeKind;

/// 宣言の種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Schema,
    Object,
    Interface,
    Union,
    Enum,
    Input,
    Scalar,
    Directive,
    Operation,
    Fragment,
    /// type と interface と input のフィールドと、`schema` の操作。
    Field,
    EnumValue,
    /// 操作とフラグメントの中の選択。
    Selection,
}

impl From<TypeKind> for Kind {
    fn from(kind: TypeKind) -> Self {
        match kind {
            TypeKind::Scalar => Self::Scalar,
            TypeKind::Object => Self::Object,
            TypeKind::Interface => Self::Interface,
            TypeKind::Union => Self::Union,
            TypeKind::Enum => Self::Enum,
            TypeKind::Input => Self::Input,
        }
    }
}
