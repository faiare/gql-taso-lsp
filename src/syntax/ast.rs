//! 構文木。文字列を持たず、ソースの中の範囲だけを持つ（[`super::Tree::text`] で読む）。
//!
//! 書きかけで欠けている名前や値は `None`。深さは解析器が [`super::MAX_DEPTH`] までに抑えるので、
//! 再帰でたどってよい。

use crate::text::TextRange;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Name {
    pub range: TextRange,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    pub definitions: Vec<Definition>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Definition {
    Operation(Operation),
    Fragment(Fragment),
    Schema(SchemaDefinition),
    Type(TypeDefinition),
    Directive(DirectiveDefinition),
}

impl Definition {
    /// 説明を含む全体。
    #[must_use]
    pub fn range(&self) -> TextRange {
        match self {
            Self::Operation(node) => node.range,
            Self::Fragment(node) => node.range,
            Self::Schema(node) => node.range,
            Self::Type(node) => node.range,
            Self::Directive(node) => node.range,
        }
    }

    /// 操作かフラグメントか。ほかは、スキーマの側の宣言。
    #[must_use]
    pub fn is_query(&self) -> bool {
        matches!(self, Self::Operation(_) | Self::Fragment(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OperationKind {
    Query,
    Mutation,
    Subscription,
}

impl OperationKind {
    pub const ALL: [Self; 3] = [Self::Query, Self::Mutation, Self::Subscription];

    #[must_use]
    pub fn of(keyword: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.keyword() == keyword)
    }

    #[must_use]
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Mutation => "mutation",
            Self::Subscription => "subscription",
        }
    }

    /// `schema` の定義がないときの、ルートの型の名前。
    #[must_use]
    pub fn default_type(self) -> &'static str {
        match self {
            Self::Query => "Query",
            Self::Mutation => "Mutation",
            Self::Subscription => "Subscription",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Operation {
    pub range: TextRange,
    pub description: Option<StringValue>,
    pub kind: OperationKind,
    /// `query` など。`{ … }` だけの短い書き方なら `None`。
    pub keyword: Option<TextRange>,
    pub name: Option<Name>,
    pub variables: Vec<VariableDefinition>,
    /// 変数の一覧の `( … )`。
    pub variables_range: Option<TextRange>,
    pub directives: Vec<Directive>,
    pub selection_set: Option<SelectionSet>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fragment {
    pub range: TextRange,
    pub description: Option<StringValue>,
    pub keyword: TextRange,
    pub name: Option<Name>,
    pub type_condition: Option<Name>,
    pub directives: Vec<Directive>,
    pub selection_set: Option<SelectionSet>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VariableDefinition {
    pub range: TextRange,
    pub description: Option<StringValue>,
    pub variable: Variable,
    pub ty: Option<Type>,
    pub default: Option<Value>,
    pub directives: Vec<Directive>,
}

/// `$name`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variable {
    /// `$` を含む。
    pub range: TextRange,
    pub name: Option<Name>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectionSet {
    /// `{` から `}` まで。閉じていなければ、中身の終わりまで。
    pub range: TextRange,
    pub is_closed: bool,
    pub selections: Vec<Selection>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Selection {
    Field(Field),
    Spread(FragmentSpread),
    Inline(InlineFragment),
}

impl Selection {
    #[must_use]
    pub fn range(&self) -> TextRange {
        match self {
            Self::Field(node) => node.range,
            Self::Spread(node) => node.range,
            Self::Inline(node) => node.range,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub range: TextRange,
    pub alias: Option<Name>,
    /// 別名の後が書きかけなら `None`。
    pub name: Option<Name>,
    pub arguments: Arguments,
    pub directives: Vec<Directive>,
    pub selection_set: Option<SelectionSet>,
}

impl Field {
    /// 結果の中の名前。
    #[must_use]
    pub fn response_name(&self) -> Option<Name> {
        self.alias.or(self.name)
    }
}

/// `...Name`。
#[derive(Clone, Debug, PartialEq)]
pub struct FragmentSpread {
    pub range: TextRange,
    pub name: Option<Name>,
    pub directives: Vec<Directive>,
}

/// `... on Type { … }`。
#[derive(Clone, Debug, PartialEq)]
pub struct InlineFragment {
    pub range: TextRange,
    /// `on` があるのに型がなければ、`on` だけがある。
    pub on: Option<TextRange>,
    pub type_condition: Option<Name>,
    pub directives: Vec<Directive>,
    pub selection_set: Option<SelectionSet>,
}

/// `( … )` の中の引数。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Arguments {
    /// 書いていなければ `None`。
    pub range: Option<TextRange>,
    pub is_closed: bool,
    pub items: Vec<Argument>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Argument {
    pub range: TextRange,
    pub name: Name,
    pub colon: Option<TextRange>,
    pub value: Option<Value>,
}

/// `@name(…)`。
#[derive(Clone, Debug, PartialEq)]
pub struct Directive {
    pub range: TextRange,
    pub name: Option<Name>,
    pub arguments: Arguments,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Variable(Variable),
    Int(TextRange),
    Float(TextRange),
    String(StringValue),
    Boolean(TextRange),
    Null(TextRange),
    Enum(Name),
    List(ListValue),
    Object(ObjectValue),
}

impl Value {
    #[must_use]
    pub fn range(&self) -> TextRange {
        match self {
            Self::Variable(node) => node.range,
            Self::Int(range) | Self::Float(range) | Self::Boolean(range) | Self::Null(range) => {
                *range
            }
            Self::String(node) => node.range,
            Self::Enum(name) => name.range,
            Self::List(node) => node.range,
            Self::Object(node) => node.range,
        }
    }
}

/// 引用符を含む文字列。中身は [`super::strings::value`] で読む。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StringValue {
    pub range: TextRange,
    /// `"""` で囲んだものか。
    pub is_block: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListValue {
    pub range: TextRange,
    pub is_closed: bool,
    pub items: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObjectValue {
    pub range: TextRange,
    pub is_closed: bool,
    /// 形は引数と同じ。
    pub fields: Vec<Argument>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Named(Name),
    List {
        range: TextRange,
        /// `[` の後が書きかけなら `None`。
        item: Option<Box<Type>>,
    },
    NonNull {
        range: TextRange,
        item: Box<Type>,
    },
}

impl Type {
    #[must_use]
    pub fn range(&self) -> TextRange {
        match self {
            Self::Named(name) => name.range,
            Self::List { range, .. } | Self::NonNull { range, .. } => *range,
        }
    }

    /// リストと `!` を外した、いちばん内側の型。
    #[must_use]
    pub fn name(&self) -> Option<Name> {
        match self {
            Self::Named(name) => Some(*name),
            Self::List { item, .. } => item.as_ref()?.name(),
            Self::NonNull { item, .. } => item.name(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaDefinition {
    pub range: TextRange,
    pub description: Option<StringValue>,
    /// `extend`。
    pub extend: Option<TextRange>,
    pub keyword: TextRange,
    pub directives: Vec<Directive>,
    /// `{ … }`。
    pub body: Option<TextRange>,
    pub roots: Vec<RootOperation>,
}

/// `query: Query`。
#[derive(Clone, Debug, PartialEq)]
pub struct RootOperation {
    pub range: TextRange,
    /// `query` など。知らない名前でも残す。
    pub operation: Name,
    pub ty: Option<Name>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypeKind {
    Scalar,
    Object,
    Interface,
    Union,
    Enum,
    Input,
}

impl TypeKind {
    pub const ALL: [Self; 6] = [
        Self::Scalar,
        Self::Object,
        Self::Interface,
        Self::Union,
        Self::Enum,
        Self::Input,
    ];

    #[must_use]
    pub fn of(keyword: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.keyword() == keyword)
    }

    #[must_use]
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
            Self::Object => "type",
            Self::Interface => "interface",
            Self::Union => "union",
            Self::Enum => "enum",
            Self::Input => "input",
        }
    }

    /// 選択 `{ … }` ができる型か。
    #[must_use]
    pub fn is_composite(self) -> bool {
        matches!(self, Self::Object | Self::Interface | Self::Union)
    }

    /// 引数や変数に使える型か。
    #[must_use]
    pub fn is_input(self) -> bool {
        matches!(self, Self::Scalar | Self::Enum | Self::Input)
    }

    /// フィールドの結果に使える型か。
    #[must_use]
    pub fn is_output(self) -> bool {
        self != Self::Input
    }
}

/// 6 種類の型の、定義と拡張（`extend`）。種類に合わない項目は、いつも空。
#[derive(Clone, Debug, PartialEq)]
pub struct TypeDefinition {
    pub range: TextRange,
    pub description: Option<StringValue>,
    /// `extend`。
    pub extend: Option<TextRange>,
    pub kind: TypeKind,
    /// `type` など。
    pub keyword: TextRange,
    pub name: Option<Name>,
    /// `implements`。
    pub implements: Option<TextRange>,
    pub interfaces: Vec<Name>,
    pub directives: Vec<Directive>,
    /// `{ … }`。union では `=` から最後の型まで。
    pub body: Option<TextRange>,
    /// type と interface のフィールド。
    pub fields: Vec<FieldDefinition>,
    /// input のフィールド。
    pub inputs: Vec<InputValueDefinition>,
    /// enum の値。
    pub values: Vec<EnumValueDefinition>,
    /// union の型。
    pub members: Vec<Name>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldDefinition {
    pub range: TextRange,
    pub description: Option<StringValue>,
    pub name: Name,
    pub arguments: Vec<InputValueDefinition>,
    /// `( … )`。
    pub arguments_range: Option<TextRange>,
    pub ty: Option<Type>,
    pub directives: Vec<Directive>,
}

/// 引数か、input のフィールド。
#[derive(Clone, Debug, PartialEq)]
pub struct InputValueDefinition {
    pub range: TextRange,
    pub description: Option<StringValue>,
    pub name: Name,
    pub ty: Option<Type>,
    pub default: Option<Value>,
    pub directives: Vec<Directive>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnumValueDefinition {
    pub range: TextRange,
    pub description: Option<StringValue>,
    pub name: Name,
    pub directives: Vec<Directive>,
}

/// ディレクティブの定義と拡張（`extend`）。拡張は、名前とディレクティブだけを持つ。
#[derive(Clone, Debug, PartialEq)]
pub struct DirectiveDefinition {
    pub range: TextRange,
    pub description: Option<StringValue>,
    /// `extend`。
    pub extend: Option<TextRange>,
    pub keyword: TextRange,
    pub name: Option<Name>,
    pub arguments: Vec<InputValueDefinition>,
    /// `( … )`。
    pub arguments_range: Option<TextRange>,
    /// 定義そのものに付けたディレクティブ。
    pub directives: Vec<Directive>,
    pub repeatable: Option<TextRange>,
    pub on: Option<TextRange>,
    /// 知らない名前でも残す。
    pub locations: Vec<Name>,
}

/// ディレクティブを書ける場所。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DirectiveLocation {
    Query,
    Mutation,
    Subscription,
    Field,
    FragmentDefinition,
    FragmentSpread,
    InlineFragment,
    VariableDefinition,
    Schema,
    Scalar,
    Object,
    FieldDefinition,
    ArgumentDefinition,
    Interface,
    Union,
    Enum,
    EnumValue,
    InputObject,
    InputFieldDefinition,
    DirectiveDefinition,
}

impl DirectiveLocation {
    pub const ALL: [(Self, &'static str); 20] = [
        (Self::Query, "QUERY"),
        (Self::Mutation, "MUTATION"),
        (Self::Subscription, "SUBSCRIPTION"),
        (Self::Field, "FIELD"),
        (Self::FragmentDefinition, "FRAGMENT_DEFINITION"),
        (Self::FragmentSpread, "FRAGMENT_SPREAD"),
        (Self::InlineFragment, "INLINE_FRAGMENT"),
        (Self::VariableDefinition, "VARIABLE_DEFINITION"),
        (Self::Schema, "SCHEMA"),
        (Self::Scalar, "SCALAR"),
        (Self::Object, "OBJECT"),
        (Self::FieldDefinition, "FIELD_DEFINITION"),
        (Self::ArgumentDefinition, "ARGUMENT_DEFINITION"),
        (Self::Interface, "INTERFACE"),
        (Self::Union, "UNION"),
        (Self::Enum, "ENUM"),
        (Self::EnumValue, "ENUM_VALUE"),
        (Self::InputObject, "INPUT_OBJECT"),
        (Self::InputFieldDefinition, "INPUT_FIELD_DEFINITION"),
        (Self::DirectiveDefinition, "DIRECTIVE_DEFINITION"),
    ];

    #[must_use]
    pub fn of(name: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find_map(|(location, written)| (written == name).then_some(location))
    }

    #[must_use]
    pub fn name(self) -> &'static str {
        let mut all = Self::ALL.into_iter();
        all.find_map(|(location, name)| (location == self).then_some(name))
            .unwrap_or_default()
    }

    /// クエリの側の場所か。ほかは、スキーマの側。
    #[must_use]
    pub fn is_executable(self) -> bool {
        (self as u8) <= Self::VariableDefinition as u8
    }

    #[must_use]
    pub fn of_operation(kind: OperationKind) -> Self {
        match kind {
            OperationKind::Query => Self::Query,
            OperationKind::Mutation => Self::Mutation,
            OperationKind::Subscription => Self::Subscription,
        }
    }

    #[must_use]
    pub fn of_type(kind: TypeKind) -> Self {
        match kind {
            TypeKind::Scalar => Self::Scalar,
            TypeKind::Object => Self::Object,
            TypeKind::Interface => Self::Interface,
            TypeKind::Union => Self::Union,
            TypeKind::Enum => Self::Enum,
            TypeKind::Input => Self::InputObject,
        }
    }
}
