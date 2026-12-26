//! 書きかけの引数の案内。

use std::ops::Range;

use crate::completion::marked::Marked;
use crate::completion::{Request, description};
use crate::describe::Describer;
use crate::index::InputSummary;
use crate::resolve::{ArgumentOwner, Occurrence, Symbol, Visitor, visit};
use crate::syntax::ast::Arguments;
use crate::text::TextRange;

/// フィールドかディレクティブの、引数の案内。
#[derive(Debug, PartialEq, Eq)]
pub struct Signature {
    /// `posts(first: Int = 10): [Post!]!`。
    pub label: String,
    pub description: Option<String>,
    pub parameters: Vec<Parameter>,
    /// カーソルにある引数の番号。名前が決まっていなければ `None`。
    pub active: Option<usize>,
    /// まだ書いていない、初めの引数の番号。
    pub next: Option<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Parameter {
    /// [`Signature::label`] の中の、バイトの範囲。
    pub range: Range<usize>,
    pub description: Option<String>,
}

/// カーソルを囲む `( … )` の案内。宣言が分からないか、引数がなければ `None`。
#[must_use]
pub fn signature(request: &Request) -> Option<Signature> {
    let schema = request.schema;
    let marked = Marked::new(request.tree, request.offset);
    let mut finder = Finder {
        marker: marked.marker,
        found: None,
    };
    visit(&marked.tree, schema, &mut finder);
    let (node, owner) = finder.found?;

    let describer = Describer::new(request.sources);
    let (path, declared, start, end, symbol): (_, &[InputSummary], _, _, _) = match owner {
        ArgumentOwner::Field { owner, field } => {
            let symbol = Symbol::Field { owner, name: field };
            let (path, field) = schema.field(owner?, field)?;
            let ty = field.ty.as_ref().map(|ty| format!(": {ty}"));
            let end = ty.unwrap_or_default();
            (path, &field.arguments, field.name.to_string(), end, symbol)
        }
        ArgumentOwner::Directive(name) => {
            let known = schema.directive(name).first()?;
            let start = format!("@{name}");
            let symbol = Symbol::Directive(name);
            let declared = &known.item.arguments;
            (&known.path, declared, start, String::new(), symbol)
        }
    };
    if declared.is_empty() {
        return None;
    }
    let mut label = start + "(";
    let mut parameters = Vec::new();
    for input in declared {
        if !parameters.is_empty() {
            label += ", ";
        }
        let start = label.len();
        label += &describer.input(path, input);
        parameters.push(Parameter {
            range: start..label.len(),
            description: describer.description(path, input.description),
        });
    }
    label += ")";
    label += &end;

    let word = marked.word.of(&request.tree.source);
    let written: Vec<_> = node
        .items
        .iter()
        .map(|item| {
            let is_marker = item.name.range == marked.marker;
            let name = if is_marker {
                word
            } else {
                marked.tree.text(item.name)
            };
            (item.range.start, name)
        })
        .collect();
    let mut before = written.iter().rev();
    let current = before.find(|(start, _)| *start <= marked.marker.start);
    let active = current.and_then(|(_, name)| {
        let mut declared = declared.iter();
        declared.position(|input| *input.name == **name)
    });
    let is_left = |input: &InputSummary| written.iter().all(|(_, name)| *input.name != **name);
    Some(Signature {
        label,
        description: description(schema, &describer, symbol),
        parameters,
        active,
        next: declared.iter().position(is_left),
    })
}

struct Finder<'a> {
    marker: TextRange,
    found: Option<(&'a Arguments, ArgumentOwner<'a>)>,
}

impl<'a> Visitor<'a> for Finder<'a> {
    fn name(&mut self, _occurrence: Occurrence<'a>) {}

    fn arguments(
        &mut self,
        node: &'a Arguments,
        owner: ArgumentOwner<'a>,
        _declared: Option<&'a [InputSummary]>,
    ) {
        let is_inside =
            |range: TextRange| range.start < self.marker.start && range.contains_range(self.marker);
        if node.range.is_some_and(is_inside) {
            self.found = Some((node, owner));
        }
    }
}
