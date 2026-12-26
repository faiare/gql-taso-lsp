//! 構文木の節を、種類によらずにたどる。整形のコメントの置き場所・折りたたみ・選択範囲が使う。

use super::ast::*;
use crate::text::TextRange;

#[derive(Clone, Copy, Debug)]
pub enum Node<'a> {
    Definition(&'a Definition),
    VariableDefinition(&'a VariableDefinition),
    Variable(&'a Variable),
    SelectionSet(&'a SelectionSet),
    Selection(&'a Selection),
    /// 引数か、オブジェクトのフィールド。
    Argument(&'a Argument),
    Directive(&'a Directive),
    Value(&'a Value),
    Type(&'a Type),
    Root(&'a RootOperation),
    Field(&'a FieldDefinition),
    Input(&'a InputValueDefinition),
    EnumValue(&'a EnumValueDefinition),
    Name(Name),
    Description(StringValue),
}

impl<'a> Node<'a> {
    #[must_use]
    pub fn range(self) -> TextRange {
        match self {
            Self::Definition(node) => node.range(),
            Self::VariableDefinition(node) => node.range,
            Self::Variable(node) => node.range,
            Self::SelectionSet(node) => node.range,
            Self::Selection(node) => node.range(),
            Self::Argument(node) => node.range,
            Self::Directive(node) => node.range,
            Self::Value(node) => node.range(),
            Self::Type(node) => node.range(),
            Self::Root(node) => node.range,
            Self::Field(node) => node.range,
            Self::Input(node) => node.range,
            Self::EnumValue(node) => node.range,
            Self::Name(node) => node.range,
            Self::Description(node) => node.range,
        }
    }

    /// 括弧で囲んだ並び（`( … )` か `{ … }` か `[ … ]`）。union では、`=` から最後の型まで。
    #[must_use]
    pub fn group(self) -> Option<TextRange> {
        match self {
            Self::Definition(node) => match node {
                Definition::Operation(node) => node.variables_range,
                Definition::Fragment(_) => None,
                Definition::Schema(node) => node.body,
                Definition::Type(node) => node.body,
                Definition::Directive(node) => node.arguments_range,
            },
            Self::SelectionSet(node) => Some(node.range),
            Self::Selection(Selection::Field(node)) => node.arguments.range,
            Self::Directive(node) => node.arguments.range,
            Self::Value(node @ (Value::List(_) | Value::Object(_))) => Some(node.range()),
            Self::Field(node) => node.arguments_range,
            _ => None,
        }
    }

    /// すぐ下の節。書かれた順。
    #[must_use]
    pub fn children(self) -> Vec<Self> {
        let mut found = Children(Vec::new());
        match self {
            Self::Definition(node) => found.definition(node),
            Self::Variable(node) => found.name(node.name),
            Self::VariableDefinition(node) => {
                found.description(node.description);
                found.0.push(Self::Variable(&node.variable));
                found.0.extend(node.ty.as_ref().map(Self::Type));
                found.0.extend(node.default.as_ref().map(Self::Value));
                found.directives(&node.directives);
            }
            Self::SelectionSet(node) => found.0.extend(node.selections.iter().map(Self::Selection)),
            Self::Selection(node) => match node {
                Selection::Field(node) => {
                    found.name(node.alias);
                    found.name(node.name);
                    let arguments = node.arguments.items.iter();
                    found.0.extend(arguments.map(Self::Argument));
                    found.directives(&node.directives);
                    found.selection_set(node.selection_set.as_ref());
                }
                Selection::Spread(node) => {
                    found.name(node.name);
                    found.directives(&node.directives);
                }
                Selection::Inline(node) => {
                    found.name(node.type_condition);
                    found.directives(&node.directives);
                    found.selection_set(node.selection_set.as_ref());
                }
            },
            Self::Argument(node) => {
                found.name(Some(node.name));
                found.0.extend(node.value.as_ref().map(Self::Value));
            }
            Self::Directive(node) => {
                found.name(node.name);
                let arguments = node.arguments.items.iter();
                found.0.extend(arguments.map(Self::Argument));
            }
            Self::Value(node) => match node {
                Value::Variable(node) => found.name(node.name),
                Value::List(node) => found.0.extend(node.items.iter().map(Self::Value)),
                Value::Object(node) => found.0.extend(node.fields.iter().map(Self::Argument)),
                _ => {}
            },
            Self::Type(node) => match node {
                Type::Named(_) => {}
                Type::List { item, .. } => found.0.extend(item.as_deref().map(Self::Type)),
                Type::NonNull { item, .. } => found.0.push(Self::Type(item)),
            },
            Self::Root(node) => {
                found.name(Some(node.operation));
                found.name(node.ty);
            }
            Self::Field(node) => {
                found.description(node.description);
                found.name(Some(node.name));
                found.0.extend(node.arguments.iter().map(Self::Input));
                found.0.extend(node.ty.as_ref().map(Self::Type));
                found.directives(&node.directives);
            }
            Self::Input(node) => {
                found.description(node.description);
                found.name(Some(node.name));
                found.0.extend(node.ty.as_ref().map(Self::Type));
                found.0.extend(node.default.as_ref().map(Self::Value));
                found.directives(&node.directives);
            }
            Self::EnumValue(node) => {
                found.description(node.description);
                found.name(Some(node.name));
                found.directives(&node.directives);
            }
            Self::Name(_) | Self::Description(_) => {}
        }
        found.0
    }
}

struct Children<'a>(Vec<Node<'a>>);

impl<'a> Children<'a> {
    fn name(&mut self, name: Option<Name>) {
        self.0.extend(name.map(Node::Name));
    }

    fn names(&mut self, names: &[Name]) {
        self.0.extend(names.iter().copied().map(Node::Name));
    }

    fn description(&mut self, description: Option<StringValue>) {
        self.0.extend(description.map(Node::Description));
    }

    fn directives(&mut self, directives: &'a [Directive]) {
        self.0.extend(directives.iter().map(Node::Directive));
    }

    fn selection_set(&mut self, set: Option<&'a SelectionSet>) {
        self.0.extend(set.map(Node::SelectionSet));
    }

    fn definition(&mut self, node: &'a Definition) {
        match node {
            Definition::Operation(node) => {
                self.description(node.description);
                self.name(node.name);
                self.0
                    .extend(node.variables.iter().map(Node::VariableDefinition));
                self.directives(&node.directives);
                self.selection_set(node.selection_set.as_ref());
            }
            Definition::Fragment(node) => {
                self.description(node.description);
                self.name(node.name);
                self.name(node.type_condition);
                self.directives(&node.directives);
                self.selection_set(node.selection_set.as_ref());
            }
            Definition::Schema(node) => {
                self.description(node.description);
                self.directives(&node.directives);
                self.0.extend(node.roots.iter().map(Node::Root));
            }
            Definition::Type(node) => {
                self.description(node.description);
                self.name(node.name);
                self.names(&node.interfaces);
                self.directives(&node.directives);
                self.0.extend(node.fields.iter().map(Node::Field));
                self.0.extend(node.inputs.iter().map(Node::Input));
                self.0.extend(node.values.iter().map(Node::EnumValue));
                self.names(&node.members);
            }
            Definition::Directive(node) => {
                self.description(node.description);
                self.name(node.name);
                self.0.extend(node.arguments.iter().map(Node::Input));
                self.directives(&node.directives);
                self.names(&node.locations);
            }
        }
    }
}
