// Prettier の src/language-graphql/printer-graphql.js（コミット 1e091656dc8fc802b8b555db8ce891fbdc130bca）から移した。著作権表示は THIRD_PARTY_LICENSES。

//! 構文木を、並べる前の文書（[`Doc`]）にする。
//!
//! 規則は Prettier と同じ。違うのは、文字列の値を変えないこと
//! （[`Printer::string`]）と、コメントどうしや、コメントと後ろのものを、同じ行につなげないこと。

use super::comments::{self, Comments};
use super::doc::{Doc, Line, Seq, Suffix};
use crate::syntax::ast::*;
use crate::syntax::{Tree, strings};
use crate::text::TextRange;

/// 節ではない並びの、区切り。
const COMMA: &str = ", ";

/// 誤りのない `tree` の全体。
pub fn document(tree: &Tree) -> Doc<'_> {
    let mut printer = Printer {
        source: &tree.source,
        comments: Comments::of(tree),
    };
    let definitions = tree.document.definitions.iter();
    let definitions = definitions.map(|node| (node.range(), printer.definition(node)));
    let definitions = definitions.collect();
    let mut seq = printer.lines(definitions);
    seq.line(Line::Hard);
    Doc::Seq(seq)
}

struct Printer<'a> {
    source: &'a str,
    comments: Comments,
}

impl<'a> Printer<'a> {
    fn text(&self, range: TextRange) -> &'a str {
        range.of(self.source)
    }

    // コメント。

    fn comment(&self, comment: TextRange) -> &'a str {
        self.text(comment).trim_end()
    }

    /// 範囲が `range` の節。`build` の作る中身の前後に、節のコメントを置く。
    fn node(&mut self, range: TextRange, build: impl FnOnce(&mut Self, &mut Seq<'a>)) -> Doc<'a> {
        let leading = self.comments.take_leading(range);
        let trailing = self.comments.take_trailing(range);
        let mut seq = Seq::default();
        self.leading(&leading, &mut seq);
        let mut own = leading.iter().chain(&trailing);
        if own.any(|comment| self.comment(*comment)[1..].trim() == "prettier-ignore") {
            seq.text(self.text(range).replace("\r\n", "\n"));
        } else {
            build(self, &mut seq);
        }
        for comment in trailing {
            let newlines = if !comments::starts_line(self.source, comment.start) {
                0
            } else if comments::follows_blank_line(self.source, comment.start) {
                2
            } else {
                1
            };
            seq.push(Doc::Suffix(Suffix {
                text: self.comment(comment),
                newlines,
            }));
        }
        seq.into_doc()
    }

    /// 節の前のコメント。
    fn leading(&self, comments: &[TextRange], seq: &mut Seq<'a>) {
        for comment in comments {
            // 前の節のコメントが行の終わりを待っていれば、先に置く。
            seq.push(Doc::Boundary);
            seq.text(self.comment(*comment)).line(Line::Hard);
            if comments::precedes_blank_line(self.source, comment.end, b"") {
                seq.line(Line::Hard);
            }
        }
    }

    /// 中に節のない `{ }` と `[ ]` の、中のコメント。
    fn dangling(&mut self, range: TextRange) -> Option<Doc<'a>> {
        let mut found = Seq::default();
        for comment in self.comments.take_dangling(range) {
            if !found.is_empty() && comments::follows_blank_line(self.source, comment.start) {
                found.line(Line::Hard);
            }
            found.line(Line::Hard).text(self.comment(comment));
        }
        (!found.is_empty()).then_some(Doc::Indent(found))
    }

    // 並び。

    /// 1 行に 1 つずつ。間の空の行は、1 つまで残す。
    fn lines(&self, items: Vec<(TextRange, Doc<'a>)>) -> Seq<'a> {
        let mut seq = Seq::default();
        let last = items.len().saturating_sub(1);
        for (at, (range, item)) in items.into_iter().enumerate() {
            seq.push(item);
            if at < last {
                seq.line(Line::Hard);
                self.blank_line(range, &mut seq);
            }
        }
        seq
    }

    /// `range` の後に空の行があれば、`seq` に加える。
    fn blank_line(&self, range: TextRange, seq: &mut Seq<'a>) {
        if comments::precedes_blank_line(self.source, range.end, b",") {
            seq.line(Line::Hard);
        }
    }

    /// `{ … }`。`items` が空なら、何も書かない。
    fn body(&self, items: Vec<(TextRange, Doc<'a>)>, seq: &mut Seq<'a>) {
        if items.is_empty() {
            return;
        }
        let mut inner = Seq::default();
        inner.line(Line::Hard).push(Doc::Seq(self.lines(items)));
        seq.text(" {").push(Doc::Indent(inner));
        seq.line(Line::Hard).text("}");
    }

    /// `open` と `close` で囲んだ、1 行に並べるか、1 つずつ改行するもの。
    fn group(open: Seq<'a>, items: Vec<Seq<'a>>, close: Seq<'a>) -> Doc<'a> {
        let mut seq = open;
        if !items.is_empty() {
            let mut inner = Seq::default();
            for (at, item) in items.into_iter().enumerate() {
                if at > 0 {
                    inner.push(Doc::IfBroken {
                        broken: Seq::default(),
                        flat: COMMA,
                    });
                }
                inner.line(Line::Soft).push(item.into_doc());
            }
            seq.push(Doc::Indent(inner));
        }
        seq.line(Line::Soft).push(close.into_doc());
        Doc::Group(seq)
    }

    /// `( … )`。`items` が空なら、何も書かない。`keeps_blank_lines` なら、間の空の行を残す。
    fn parentheses(
        &self,
        items: Vec<(TextRange, Doc<'a>)>,
        keeps_blank_lines: bool,
        seq: &mut Seq<'a>,
    ) {
        if items.is_empty() {
            return;
        }
        let last = items.len() - 1;
        let items = items.into_iter().enumerate().map(|(at, (range, item))| {
            let mut one = Seq::default();
            one.push(item);
            if keeps_blank_lines && at < last {
                self.blank_line(range, &mut one);
            }
            one
        });
        seq.push(Self::group(text("("), items.collect(), text(")")));
    }

    // 名前・型・値。

    fn name(&mut self, name: Name) -> Doc<'a> {
        let text = self.text(name.range);
        self.node(name.range, |_, seq| {
            seq.text(text);
        })
    }

    fn optional_name(&mut self, name: Option<Name>, seq: &mut Seq<'a>) {
        if let Some(name) = name {
            seq.push(self.name(name));
        }
    }

    fn ty(&mut self, ty: &'a Type) -> Doc<'a> {
        self.node(ty.range(), |printer, seq| match ty {
            Type::Named(name) => {
                seq.text(printer.text(name.range));
            }
            Type::List { item, .. } => {
                seq.text("[");
                if let Some(item) = item {
                    seq.push(printer.ty(item));
                }
                seq.text("]");
            }
            Type::NonNull { item, .. } => {
                seq.push(printer.ty(item)).text("!");
            }
        })
    }

    /// `"""` の中は、字下げだけを変える。Prettier は、行の終わりの空白と、1 行だけのときの前後の空白も除き、
    /// ほかの文字列のエスケープも書き直す。
    fn string(&self, string: StringValue, seq: &mut Seq<'a>) {
        if !string.is_block {
            seq.text(self.text(string.range));
            return;
        }
        let value = strings::value(self.source, string);
        let value = value.replace("\"\"\"", "\\\"\"\"");
        // 行末を待つコメントを、中に入れない。
        seq.push(Doc::Boundary);
        seq.text("\"\"\"");
        // 1 行だけなら、先頭の空白は字下げとみなされる。引用符のすぐ後ろに書けば、残る。
        let is_indented = !value.contains('\n') && value.starts_with([' ', '\t']);
        if is_indented {
            seq.text(value.clone());
            if !value.ends_with(['"', '\\']) {
                seq.text("\"\"\"");
                return;
            }
        } else if !value.is_empty() {
            for line in value.split('\n') {
                seq.line(Line::Kept).text(line.to_owned());
            }
        }
        seq.line(Line::Kept).text("\"\"\"");
    }

    fn value(&mut self, value: &'a Value) -> Doc<'a> {
        let range = value.range();
        self.node(range, |printer, seq| match value {
            Value::Variable(node) => printer.variable(*node, seq),
            Value::String(node) => printer.string(*node, seq),
            Value::Int(_)
            | Value::Float(_)
            | Value::Boolean(_)
            | Value::Null(_)
            | Value::Enum(_) => {
                seq.text(printer.text(range));
            }
            Value::List(node) => {
                let mut open = text("[");
                open.push(printer.dangling_seq(range).into_doc());
                let items = node.items.iter();
                let items = items.map(|item| one(printer.value(item)));
                let items = items.collect();
                seq.push(Self::group(open, items, text("]")));
            }
            Value::Object(node) => {
                let is_empty = node.fields.is_empty();
                let mut open = text(if is_empty { "{" } else { "{ " });
                open.push(printer.dangling_seq(range).into_doc());
                let mut close = Seq::default();
                if !is_empty {
                    close.push(Doc::IfBroken {
                        broken: Seq::default(),
                        flat: " ",
                    });
                }
                close.text("}");
                let fields = node.fields.iter();
                let fields = fields.map(|field| one(printer.argument(field)));
                let fields = fields.collect();
                seq.push(Self::group(open, fields, close));
            }
        })
    }

    fn dangling_seq(&mut self, range: TextRange) -> Seq<'a> {
        self.dangling(range).map(one).unwrap_or_default()
    }

    fn variable(&mut self, node: Variable, seq: &mut Seq<'a>) {
        seq.text("$");
        self.optional_name(node.name, seq);
    }

    fn argument(&mut self, node: &'a Argument) -> Doc<'a> {
        self.node(node.range, |printer, seq| {
            seq.push(printer.name(node.name)).text(": ");
            if let Some(value) = &node.value {
                seq.push(printer.value(value));
            }
        })
    }

    fn arguments(&mut self, node: &'a Arguments, seq: &mut Seq<'a>) {
        let items = node.items.iter();
        let items = items.map(|item| (item.range, self.argument(item)));
        let items = items.collect();
        self.parentheses(items, true, seq);
    }

    fn directive(&mut self, node: &'a Directive) -> Doc<'a> {
        self.node(node.range, |printer, seq| {
            seq.text("@");
            printer.optional_name(node.name, seq);
            printer.arguments(&node.arguments, seq);
        })
    }

    /// 間を [`Line::Space`] で区切ったもの。
    fn spaced(&mut self, nodes: &'a [Directive], seq: &mut Seq<'a>) {
        for (at, node) in nodes.iter().enumerate() {
            if at > 0 {
                seq.line(Line::Space);
            }
            seq.push(self.directive(node));
        }
    }

    fn directives(&mut self, nodes: &'a [Directive], seq: &mut Seq<'a>) {
        if nodes.is_empty() {
            return;
        }
        let mut inner = Seq::default();
        inner.line(Line::Soft);
        self.spaced(nodes, &mut inner);
        seq.text(" ").push(Doc::Group(one(Doc::Indent(inner))));
    }

    /// 操作とフラグメントの定義では、字下げしない。
    fn definition_directives(&mut self, nodes: &'a [Directive], seq: &mut Seq<'a>) {
        if nodes.is_empty() {
            return;
        }
        let mut inner = Seq::default();
        inner.line(Line::Space);
        self.spaced(nodes, &mut inner);
        seq.push(Doc::Group(inner));
    }

    fn default_value(&mut self, value: Option<&'a Value>, seq: &mut Seq<'a>) {
        if let Some(value) = value {
            seq.text(" = ").push(self.value(value));
        }
    }

    fn description(&mut self, description: Option<StringValue>, after: Line, seq: &mut Seq<'a>) {
        if let Some(string) = description {
            let string = self.node(string.range, |printer, seq| printer.string(string, seq));
            seq.push(string).line(after);
        }
    }

    // 実行するもの。

    fn selection_set(&mut self, node: &'a SelectionSet) -> Doc<'a> {
        self.node(node.range, |printer, seq| {
            seq.text("{");
            if node.selections.is_empty() {
                if let Some(comments) = printer.dangling(node.range) {
                    seq.push(comments).line(Line::Hard);
                }
            } else {
                let items = node.selections.iter();
                let items = items.map(|item| (item.range(), printer.selection(item)));
                let items = items.collect();
                let mut inner = Seq::default();
                inner.line(Line::Hard).push(Doc::Seq(printer.lines(items)));
                seq.push(Doc::Indent(inner)).line(Line::Hard);
            }
            seq.text("}");
        })
    }

    fn optional_selection_set(&mut self, node: Option<&'a SelectionSet>, seq: &mut Seq<'a>) {
        if let Some(node) = node {
            seq.text(" ").push(self.selection_set(node));
        }
    }

    fn selection(&mut self, node: &'a Selection) -> Doc<'a> {
        self.node(node.range(), |printer, seq| match node {
            Selection::Field(node) => {
                let mut field = Seq::default();
                if let Some(alias) = node.alias {
                    field.push(printer.name(alias)).text(": ");
                }
                printer.optional_name(node.name, &mut field);
                printer.arguments(&node.arguments, &mut field);
                printer.directives(&node.directives, &mut field);
                printer.optional_selection_set(node.selection_set.as_ref(), &mut field);
                seq.push(field.into_group());
            }
            Selection::Spread(node) => {
                seq.text("...");
                printer.optional_name(node.name, seq);
                printer.directives(&node.directives, seq);
            }
            Selection::Inline(node) => {
                seq.text("...");
                if let Some(name) = node.type_condition {
                    seq.text(" on ").push(printer.name(name));
                }
                printer.directives(&node.directives, seq);
                printer.optional_selection_set(node.selection_set.as_ref(), seq);
            }
        })
    }

    fn operation(&mut self, node: &'a Operation, seq: &mut Seq<'a>) {
        self.description(node.description, Line::Hard, seq);
        if node.keyword.is_some() {
            seq.text(node.kind.keyword());
            if let Some(name) = node.name {
                seq.text(" ").push(self.name(name));
            } else if !node.variables.is_empty() {
                seq.text(" ");
            }
            let variables = node.variables.iter();
            let variables = variables.map(|node| (node.range, self.variable_definition(node)));
            let variables = variables.collect();
            self.parentheses(variables, false, seq);
            self.definition_directives(&node.directives, seq);
            seq.text(" ");
        }
        if let Some(set) = &node.selection_set {
            seq.push(self.selection_set(set));
        }
    }

    fn variable_definition(&mut self, node: &'a VariableDefinition) -> Doc<'a> {
        self.node(node.range, |printer, seq| {
            printer.description(node.description, Line::Hard, seq);
            let variable = node.variable;
            let variable = printer.node(variable.range, |printer, seq| {
                printer.variable(variable, seq);
            });
            seq.push(variable).text(": ");
            if let Some(ty) = &node.ty {
                seq.push(printer.ty(ty));
            }
            printer.default_value(node.default.as_ref(), seq);
            printer.directives(&node.directives, seq);
        })
    }

    // 型システム。

    fn definition(&mut self, node: &'a Definition) -> Doc<'a> {
        self.node(node.range(), |printer, seq| match node {
            Definition::Operation(node) => printer.operation(node, seq),
            Definition::Fragment(node) => {
                printer.description(node.description, Line::Hard, seq);
                seq.text("fragment ");
                printer.optional_name(node.name, seq);
                seq.text(" on ");
                printer.optional_name(node.type_condition, seq);
                printer.definition_directives(&node.directives, seq);
                printer.optional_selection_set(node.selection_set.as_ref(), seq);
            }
            Definition::Schema(node) => {
                printer.description(node.description, Line::Hard, seq);
                if node.extend.is_some() {
                    seq.text("extend ");
                }
                seq.text("schema");
                printer.directives(&node.directives, seq);
                let roots = node.roots.iter();
                let roots = roots.map(|node| (node.range, printer.root(node)));
                let roots = roots.collect();
                printer.body(roots, seq);
            }
            Definition::Type(node) => {
                printer.description(node.description, Line::Hard, seq);
                printer.type_definition(node, seq);
            }
            Definition::Directive(node) => {
                printer.description(node.description, Line::Hard, seq);
                if node.extend.is_some() {
                    seq.text("extend ");
                }
                seq.text("directive @");
                printer.optional_name(node.name, seq);
                printer.argument_definitions(&node.arguments, seq);
                printer.directives(&node.directives, seq);
                if node.extend.is_some() {
                    return;
                }
                if node.repeatable.is_some() {
                    seq.text(" repeatable");
                }
                seq.text(" on ");
                for (at, name) in node.locations.iter().enumerate() {
                    if at > 0 {
                        seq.text(" | ");
                    }
                    seq.push(printer.name(*name));
                }
            }
        })
    }

    fn root(&mut self, node: &'a RootOperation) -> Doc<'a> {
        self.node(node.range, |printer, seq| {
            seq.push(printer.name(node.operation)).text(": ");
            printer.optional_name(node.ty, seq);
        })
    }

    /// 説明の後ろ。
    fn type_definition(&mut self, node: &'a TypeDefinition, seq: &mut Seq<'a>) {
        let mut head = Seq::default();
        if node.extend.is_some() {
            head.text("extend ");
        }
        head.text(node.kind.keyword()).text(" ");
        self.optional_name(node.name, &mut head);
        if !node.interfaces.is_empty() {
            let mut names = Seq::default();
            for (at, name) in node.interfaces.iter().enumerate() {
                if at > 0 {
                    names.text(" &").line(Line::Space);
                }
                names.push(self.name(*name));
            }
            head.text(" implements ");
            head.push(Doc::Indent(one(Doc::Group(names))));
        }
        self.directives(&node.directives, &mut head);
        if !node.members.is_empty() {
            let mut names = Seq::default();
            for (at, name) in node.members.iter().enumerate() {
                // 前のコメントは、`|` の前に置く。Prettier は後ろに置き、2 度目の整形で前の型に付けてしまう。
                let leading = self.comments.take_leading(name.range);
                let mut separator = Seq::default();
                separator.line(Line::Space);
                self.leading(&leading, &mut separator);
                separator.text("| ");
                names.push(if at == 0 && leading.is_empty() {
                    Doc::IfBroken {
                        broken: separator,
                        flat: "",
                    }
                } else {
                    Doc::Seq(separator)
                });
                names.push(self.name(*name));
            }
            head.text(" =").push(Doc::IfBroken {
                broken: Seq::default(),
                flat: " ",
            });
            head.push(Doc::Indent(names));
            seq.push(Doc::Group(head));
            return;
        }
        let fields = node.fields.iter();
        let fields = fields.map(|node| (node.range, self.field_definition(node)));
        let mut items: Vec<_> = fields.collect();
        let inputs = node.inputs.iter();
        items.extend(inputs.map(|node| (node.range, self.input_value(node))));
        let values = node.values.iter();
        items.extend(values.map(|node| (node.range, self.enum_value(node))));
        self.body(items, &mut head);
        // 折り返すかを、union だけは全体で決める。
        seq.push(if node.kind == TypeKind::Union {
            Doc::Group(head)
        } else {
            Doc::Seq(head)
        });
    }

    fn field_definition(&mut self, node: &'a FieldDefinition) -> Doc<'a> {
        self.node(node.range, |printer, seq| {
            printer.description(node.description, Line::Hard, seq);
            seq.push(printer.name(node.name));
            printer.argument_definitions(&node.arguments, seq);
            seq.text(": ");
            if let Some(ty) = &node.ty {
                seq.push(printer.ty(ty));
            }
            printer.directives(&node.directives, seq);
        })
    }

    fn argument_definitions(&mut self, nodes: &'a [InputValueDefinition], seq: &mut Seq<'a>) {
        let items = nodes
            .iter()
            .map(|node| (node.range, self.input_value(node)));
        let items = items.collect();
        self.parentheses(items, true, seq);
    }

    fn input_value(&mut self, node: &'a InputValueDefinition) -> Doc<'a> {
        self.node(node.range, |printer, seq| {
            let is_block = node.description.is_some_and(|string| string.is_block);
            let after = if is_block { Line::Hard } else { Line::Space };
            printer.description(node.description, after, seq);
            seq.push(printer.name(node.name)).text(": ");
            if let Some(ty) = &node.ty {
                seq.push(printer.ty(ty));
            }
            printer.default_value(node.default.as_ref(), seq);
            printer.directives(&node.directives, seq);
        })
    }

    fn enum_value(&mut self, node: &'a EnumValueDefinition) -> Doc<'a> {
        self.node(node.range, |printer, seq| {
            printer.description(node.description, Line::Hard, seq);
            seq.push(printer.name(node.name));
            printer.directives(&node.directives, seq);
        })
    }
}

fn text(text: &str) -> Seq<'_> {
    let mut seq = Seq::default();
    seq.text(text);
    seq
}

fn one(doc: Doc) -> Seq {
    let mut seq = Seq::default();
    seq.push(doc);
    seq
}
