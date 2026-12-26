//! 名前の説明。

use std::path::Path;
use std::sync::Arc;

use crate::declarations::{Origin, aliased, arguments, shown};
use crate::describe::Describer;
use crate::index::{BUILTIN, InputSummary, Name, Schema, TypeEntry};
use crate::locale::{Locale, localized};
use crate::resolve::{ArgumentOwner, Occurrence, Symbol};
use crate::syntax::Tree;
use crate::syntax::ast::{Definition, Operation, StringValue, TypeKind, VariableDefinition};
use crate::syntax::strings;
use crate::text::TextRange;
use crate::variables;

/// 型の中身を見せる数。
const MEMBERS: usize = 20;

/// これより長い宣言は、行を分ける。
const WIDTH: usize = 80;

#[derive(Debug, PartialEq, Eq)]
pub struct Hover {
    /// 尋ねられた名前。
    pub range: TextRange,
    /// 宣言の形。
    pub code: String,
    /// `@deprecated` の理由。理由を書いていなければ空。
    pub deprecated: Option<String>,
    /// 書かれたままの説明。仕様では Markdown。
    pub description: Option<String>,
    /// 宣言しているファイル。1 つだけなら空。
    pub files: Vec<Arc<Path>>,
}

/// 集めている説明。同じ名前の宣言が重なっていれば、違う形のものを並べる。
struct Found<'a> {
    describer: Describer<'a>,
    locale: Locale,
    codes: Vec<String>,
    deprecated: Option<String>,
    description: Option<String>,
    files: Vec<Arc<Path>>,
}

/// カーソル `offset` にあるものの説明。伝えることがなければ `None`。
#[must_use]
pub fn hover(origin: &Origin, offset: u32, locale: Locale) -> Option<Hover> {
    let mut found = Found {
        describer: Describer::new(origin.sources),
        locale,
        codes: Vec::new(),
        deprecated: None,
        description: None,
        files: Vec::new(),
    };
    let range = if let Some(occurrence) = origin.at(offset) {
        found.occurrence(origin, occurrence);
        occurrence.range
    } else {
        let (range, root) = root_at(origin, offset)?;
        found.ty(origin.schema().ty(root)?);
        range
    };
    if found.codes.is_empty() {
        return None;
    }
    found.files.sort_unstable();
    found.files.dedup();
    if found.files.len() == 1 {
        found.files.clear();
    }
    Some(Hover {
        range,
        code: found.codes.join("\n"),
        deprecated: found.deprecated,
        description: found.description,
        files: found.files,
    })
}

/// `offset` にある `query` などのキーワードか、短い書き方の `{` と、そのルートの型。
fn root_at<'a>(origin: &Origin<'a>, offset: u32) -> Option<(TextRange, &'a str)> {
    let definitions = origin.tree.document.definitions.iter();
    let mut operations = definitions.filter_map(|definition| match definition {
        Definition::Operation(node) => Some(node),
        _ => None,
    });
    operations.find_map(|node| {
        let brace = node.selection_set.as_ref();
        let brace = brace.map(|set| TextRange::new(set.range.start, set.range.start + 1));
        let range = node.keyword.or(brace)?;
        let root = origin.schema().root(node.kind)?;
        range.touches(offset).then_some((range, &**root))
    })
}

/// `head(items)tail`。長ければ、1 行に 1 つずつ書く。
fn call(head: &str, items: &[String], tail: &str) -> String {
    if items.is_empty() {
        return format!("{head}{tail}");
    }
    let line = format!("{head}({}){tail}", items.join(", "));
    if line.chars().count() <= WIDTH {
        return line;
    }
    format!("{head}(\n  {}\n){tail}", items.join("\n  "))
}

/// 1 行にしたもの。
fn squeezed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 変数の宣言の `$name: Type = default`。
fn variable(tree: &Tree, node: &VariableDefinition) -> String {
    let mut text = node.variable.range.of(&tree.source).to_owned();
    if let Some(ty) = &node.ty {
        text += &format!(": {}", squeezed(ty.range().of(&tree.source)));
    }
    if let Some(default) = &node.default {
        text += &format!(" = {}", squeezed(default.range().of(&tree.source)));
    }
    text
}

impl Found<'_> {
    fn code(&mut self, code: String) {
        if !self.codes.contains(&code) {
            self.codes.push(code);
        }
    }

    /// 宣言の 1 つに書かれたことを足す。説明と理由は、初めのものを使う。
    fn declared(
        &mut self,
        path: &Arc<Path>,
        description: Option<TextRange>,
        deprecated: Option<&Name>,
    ) {
        if self.description.is_none() {
            self.description = self.describer.description(path, description);
        }
        if self.deprecated.is_none() {
            self.deprecated = deprecated.map(|reason| reason.to_string());
        }
        if **path != *Path::new(BUILTIN) {
            self.files.push(path.clone());
        }
    }

    /// 構文木にある説明。
    fn written(&mut self, tree: &Tree, description: Option<StringValue>) {
        if self.description.is_none()
            && let Some(string) = description
        {
            let value = strings::value(&tree.source, string);
            let value = value.trim();
            self.description = (!value.is_empty()).then(|| value.to_owned());
        }
    }

    fn occurrence(&mut self, origin: &Origin, occurrence: Occurrence) {
        let schema = origin.schema();
        match occurrence.symbol {
            Symbol::Type(name) => {
                if let Some(entry) = schema.ty(name) {
                    self.ty(entry);
                }
            }
            Symbol::Field { owner, name } => {
                let owners = owner.into_iter();
                let fields = owners.flat_map(|owner| {
                    let fields = schema.fields_named(owner, name);
                    fields.map(move |part| (owner, part))
                });
                for (owner, (path, field)) in shown(fields, |(_, (path, _))| path) {
                    let arguments = field.arguments.iter();
                    let arguments = arguments.map(|input| self.describer.input(path, input));
                    let arguments: Vec<_> = arguments.collect();
                    let ty = field.ty.as_ref().map(|ty| format!(": {ty}"));
                    let head = format!("{owner}.{name}");
                    self.code(call(&head, &arguments, &ty.unwrap_or_default()));
                    self.declared(path, field.description, field.deprecated.as_ref());
                }
            }
            Symbol::Argument { owner, name } => {
                let head = match owner {
                    ArgumentOwner::Field { owner, field } => {
                        format!("{}.{field}", owner.unwrap_or_default())
                    }
                    ArgumentOwner::Directive(directive) => format!("@{directive}"),
                };
                for (path, input) in shown(arguments(schema, owner, name), |(path, _)| path) {
                    let argument = self.describer.input(path, input);
                    self.code(format!("{head}({argument})"));
                    self.declared(path, input.description, input.deprecated.as_ref());
                }
            }
            Symbol::InputField { owner, name } => {
                let entry = owner.and_then(|owner| schema.ty(owner));
                let inputs = entry.into_iter().flat_map(TypeEntry::inputs);
                let inputs = inputs.filter(|(_, input)| *input.name == *name);
                for (path, input) in shown(inputs, |(path, _)| path) {
                    let field = self.describer.input(path, input);
                    self.code(format!("{}.{field}", owner.unwrap_or_default()));
                    self.declared(path, input.description, input.deprecated.as_ref());
                }
            }
            Symbol::EnumValue { owner, name } => {
                let entry = owner.and_then(|owner| schema.ty(owner));
                let values = entry.into_iter().flat_map(TypeEntry::values);
                let values = values.filter(|(_, value)| *value.name == *name);
                for (path, value) in shown(values, |(path, _)| path) {
                    self.code(format!("{}.{name}", owner.unwrap_or_default()));
                    self.declared(path, value.description, value.deprecated.as_ref());
                }
            }
            Symbol::Directive(name) => self.directive(schema, name),
            Symbol::Fragment(name) => {
                for declared in schema.fragment(name) {
                    let condition = declared.item.type_condition.as_ref();
                    let condition = condition.map(|ty| format!(" on {}", ty.name));
                    self.code(format!("fragment {name}{}", condition.unwrap_or_default()));
                    self.declared(&declared.path, declared.item.description, None);
                }
            }
            Symbol::Operation(_) => {
                for definition in &origin.tree.document.definitions {
                    if let Definition::Operation(node) = definition
                        && node.name.is_some_and(|name| name.range == occurrence.range)
                    {
                        self.operation(origin.tree, node);
                    }
                }
            }
            Symbol::Variable { definition, name } => {
                variables::declared(origin, definition, name, |path, tree, node| {
                    self.code(variable(tree, node));
                    self.written(tree, node.description);
                    self.files.push(path.clone());
                });
            }
            Symbol::Alias(_) => {
                if let Some(field) = aliased(occurrence, origin) {
                    self.occurrence(origin, field);
                }
            }
        }
    }

    fn operation(&mut self, tree: &Tree, node: &Operation) {
        let name = node.name.map(|name| tree.text(name)).unwrap_or_default();
        let head = format!("{} {name}", node.kind.keyword());
        let variables = node.variables.iter().map(|node| variable(tree, node));
        self.code(call(&head, &variables.collect::<Vec<_>>(), ""));
        self.written(tree, node.description);
    }

    fn directive(&mut self, schema: &Schema, name: &str) {
        for declared in shown(schema.directive(name).iter(), |declared| &declared.path) {
            let (path, item) = (&declared.path, &declared.item);
            let arguments = item.arguments.iter();
            let arguments = arguments.map(|input| self.describer.input(path, input));
            let locations = item.locations.iter().map(|location| location.name());
            let tail = format!(
                "{} on {}",
                if item.is_repeatable {
                    " repeatable"
                } else {
                    ""
                },
                locations.collect::<Vec<_>>().join(" | ")
            );
            let head = format!("directive @{name}");
            self.code(call(&head, &arguments.collect::<Vec<_>>(), &tail));
            self.declared(path, item.description, item.deprecated.as_ref());
        }
    }

    /// 型の宣言。定義と拡張を合わせて見せる。
    fn ty(&mut self, entry: &TypeEntry) {
        let extend = entry.definitions().next().is_none();
        let mut code = String::from(if extend { "extend " } else { "" });
        code += &format!("{} {}", entry.kind().keyword(), entry.name());
        let mut interfaces: Vec<&str> = Vec::new();
        for (_, interface) in entry.interfaces() {
            if !interfaces.contains(&&*interface.name) {
                interfaces.push(&interface.name);
            }
        }
        if !interfaces.is_empty() {
            code += &format!(" implements {}", interfaces.join(" & "));
        }
        if entry.has_directive("oneOf") {
            code += " @oneOf";
        }
        let mut names: Vec<&str> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        // 同じ名前のものは、初めの 1 つだけを見せる。
        let mut add = |name, deprecated: bool, line: &dyn Fn() -> String| {
            if names.contains(&name) {
                return;
            }
            names.push(name);
            if names.len() <= MEMBERS {
                let mark = if deprecated { " @deprecated" } else { "" };
                lines.push(line() + mark);
            }
        };
        let describer = &self.describer;
        match entry.kind() {
            TypeKind::Object | TypeKind::Interface => {
                for (path, field) in entry.fields() {
                    add(&field.name, field.deprecated.is_some(), &|| {
                        let whole = describer.field(path, field);
                        if whole.chars().count() <= WIDTH {
                            return whole;
                        }
                        let ty = field.ty.as_ref().map(|ty| format!(": {ty}"));
                        format!("{}(…){}", field.name, ty.unwrap_or_default())
                    });
                }
            }
            TypeKind::Input => {
                for (path, input) in entry.inputs() {
                    let line = |input: &InputSummary| describer.input(path, input);
                    add(&input.name, input.deprecated.is_some(), &|| line(input));
                }
            }
            TypeKind::Enum => {
                for (_, value) in entry.values() {
                    add(&value.name, value.deprecated.is_some(), &|| {
                        value.name.to_string()
                    });
                }
            }
            TypeKind::Union => {
                for (_, member) in entry.members() {
                    add(&member.name, false, &|| member.name.to_string());
                }
            }
            TypeKind::Scalar => {}
        }
        let rest = names.len() - lines.len();
        let more = localized!(self.locale, "# {rest} more", "# ほか {rest} 件");
        if entry.kind() == TypeKind::Union {
            let line = format!("{code} = {}", lines.join(" | "));
            if rest == 0 && line.chars().count() <= WIDTH {
                code = line;
            } else {
                code += &format!(" =\n  | {}", lines.join("\n  | "));
                if rest > 0 {
                    code += &format!("\n  {more}");
                }
            }
        } else if !lines.is_empty() {
            code += &format!(" {{\n  {}", lines.join("\n  "));
            if rest > 0 {
                code += &format!("\n  {more}");
            }
            code += "\n}";
        }
        self.code(code);
        // 拡張より、定義の説明を選ぶ。
        let definitions = shown(entry.definitions(), |part| &part.path);
        let parts = entry.parts().iter().filter(|part| part.item.is_extension);
        for part in definitions.into_iter().chain(parts) {
            self.declared(&part.path, part.item.description, None);
        }
    }
}
