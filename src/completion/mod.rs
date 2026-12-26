//! 書きかけの位置の候補。
//!
//! カーソルに印を差し込んで読み直し（[`marked`]）、そこに書けるものを決めて（[`place`]）、索引から選ぶ。

pub(crate) mod marked;
mod place;
mod variables;

use std::path::Path;
use std::sync::Arc;

use foldhash::{HashSet, HashSetExt as _};

use crate::describe::Describer;
use crate::index::{DirectiveSummary, FieldSummary, InputSummary, Schema, TypeEntry};
use crate::resolve::{ArgumentOwner, Slot, Symbol};
use crate::sources::Sources;
use crate::syntax::Tree;
use crate::syntax::ast::*;
use crate::syntax::lexer::Kind;
use crate::text::TextRange;
use crate::variables::Users;
use marked::Marked;
use place::{Place, Wanted, place};
use variables::variables;

/// 一度に返す候補の数。これより多ければ、続きを打つたびに選び直す。
const LIMIT: usize = 300;

/// 補完か引数の案内を尋ねられた所。
#[derive(Clone, Copy)]
pub struct Request<'a> {
    /// `tree` の宣言も入っている索引。
    pub schema: &'a Schema,
    pub sources: &'a dyn Sources,
    pub path: &'a Path,
    pub tree: &'a Tree,
    pub offset: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    /// 決まった単語と、`true` などの値。
    Keyword,
    Field,
    /// 引数と input のフィールド。
    Argument,
    EnumValue,
    Variable,
    Directive,
    Fragment,
    Type(TypeKind),
}

/// 候補 1 つ。
#[derive(Clone, Debug, PartialEq)]
pub struct Item<'a> {
    pub label: String,
    pub kind: ItemKind,
    /// 横に添える、型など。
    pub detail: Option<String>,
    /// [`Completion::range`] に入れるもの。
    pub text: String,
    /// 必須の引数などを足した形。書く所は `$1` など。
    pub snippet: Option<String>,
    pub is_deprecated: bool,
    /// 説明のあるもの。
    pub symbol: Option<Symbol<'a>>,
}

impl Item<'_> {
    fn new(label: impl Into<String>, kind: ItemKind) -> Self {
        let label = label.into();
        Self {
            text: label.clone(),
            label,
            kind,
            detail: None,
            snippet: None,
            is_deprecated: false,
            symbol: None,
        }
    }
}

/// 候補の一覧。勧める順に並べてある。
#[derive(Debug, Default)]
pub struct Completion<'a> {
    /// 置き換える単語。`$` と `@` を含む。
    pub range: TextRange,
    pub items: Vec<Item<'a>>,
    /// 多すぎて切った。
    pub is_incomplete: bool,
}

/// カーソルに書けるもの。打ってある文字を、順に含むものだけ。
#[must_use]
pub fn complete<'a>(request: &Request<'a>) -> Completion<'a> {
    let marked = Marked::new(request.tree, request.offset);
    let definitions = &request.tree.document.definitions;
    let place = place(&marked, request.schema, definitions);
    let mut range = marked.word;
    if marked.follows(Kind::Dollar) || marked.follows(Kind::At) {
        range.start -= 1;
    }
    let source = &*request.tree.source;
    let typed = TextRange::new(range.start, request.offset.max(range.start)).of(source);
    let mut items = Candidates {
        request: *request,
        marked: &marked,
    }
    .at(&place);
    items.retain(|item| contains_in_order(&item.label, typed));
    // 途中の文字が合うだけのものは、後ろにする。
    items.sort_by_key(|item| !starts_with(&item.label, typed));
    let is_incomplete = items.len() > LIMIT;
    items.truncate(LIMIT);
    Completion {
        range,
        items,
        is_incomplete,
    }
}

/// 空白を打ったときに、候補を開くか。`before` は、その空白まで。
///
/// 名前の後の空白では、次に書くものがまだ決まらない。
#[must_use]
pub fn opens_after_space(before: &str) -> bool {
    let before = before.trim_end_matches([' ', '\t']);
    let is_name = |character: char| character.is_ascii_alphanumeric() || character == '_';
    let word = &before[before.trim_end_matches(is_name).len()..];
    before.ends_with([':', '=', '|', '&', '{', '(', '[', ','])
        || before.ends_with("...")
        || matches!(word, "on" | "implements" | "extend")
}

fn starts_with(name: &str, typed: &str) -> bool {
    let start = name.as_bytes().get(..typed.len());
    start.is_some_and(|start| start.eq_ignore_ascii_case(typed.as_bytes()))
}

fn contains_in_order(name: &str, typed: &str) -> bool {
    let mut name = name.bytes();
    let mut typed = typed.bytes();
    typed.all(|wanted| name.any(|byte| byte.eq_ignore_ascii_case(&wanted)))
}

/// 宣言の説明。重なった宣言では、説明のある初めの 1 つ。
#[must_use]
pub fn description(schema: &Schema, describer: &Describer, symbol: Symbol) -> Option<String> {
    let named = |inputs: &[InputSummary], name: &str| {
        let input = inputs.iter().find(|input| *input.name == *name)?;
        input.description
    };
    match symbol {
        Symbol::Type(name) => {
            let mut parts = schema.ty(name)?.parts().iter();
            parts.find_map(|part| describer.description(&part.path, part.item.description))
        }
        Symbol::Field { owner, name } => {
            let mut fields = schema.fields_named(owner?, name);
            fields.find_map(|(path, field)| describer.description(path, field.description))
        }
        Symbol::Argument {
            owner: ArgumentOwner::Field { owner, field },
            name,
        } => {
            let mut fields = schema.fields_named(owner?, field);
            fields.find_map(|(path, field)| {
                describer.description(path, named(&field.arguments, name))
            })
        }
        Symbol::Argument {
            owner: ArgumentOwner::Directive(directive),
            name,
        } => {
            let mut all = schema.directive(directive).iter();
            all.find_map(|known| {
                describer.description(&known.path, named(&known.item.arguments, name))
            })
        }
        Symbol::InputField { owner, name } => {
            let mut inputs = schema.ty(owner?)?.inputs();
            inputs.find_map(|(path, input)| {
                let is_named = *input.name == *name;
                describer.description(path, input.description.filter(|_| is_named))
            })
        }
        Symbol::EnumValue { owner, name } => {
            let mut values = schema.ty(owner?)?.values();
            values.find_map(|(path, value)| {
                let is_named = *value.name == *name;
                describer.description(path, value.description.filter(|_| is_named))
            })
        }
        Symbol::Directive(name) => {
            let mut all = schema.directive(name).iter();
            all.find_map(|known| describer.description(&known.path, known.item.description))
        }
        Symbol::Fragment(name) => {
            let mut all = schema.fragment(name).iter();
            all.find_map(|known| describer.description(&known.path, known.item.description))
        }
        Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => None,
    }
}

struct Candidates<'a, 'm> {
    request: Request<'a>,
    marked: &'m Marked,
}

impl<'a> Candidates<'a, '_> {
    fn at(&self, place: &Place) -> Vec<Item<'a>> {
        let schema = self.request.schema;
        match place {
            Place::Nothing => Vec::new(),
            Place::Words(words) => {
                let words = words.iter();
                words
                    .map(|word| Item::new(*word, ItemKind::Keyword))
                    .collect()
            }
            Place::Selection { owner, is_aliased } => {
                let owner = owner.and_then(|owner| schema.ty(owner));
                let Some(owner) = owner.filter(|entry| entry.kind().is_composite()) else {
                    return Vec::new();
                };
                let mut items = self.fields(owner);
                if !is_aliased {
                    let spread = Item::new("...", ItemKind::Keyword);
                    let hidden = items.iter().position(|item| item.label.starts_with("__"));
                    items.insert(hidden.unwrap_or(items.len()), spread);
                }
                items
            }
            Place::Spread { owner } => self.spreads(*owner),
            Place::Condition { owner } => {
                let mut items = self.conditions(*owner);
                for item in &mut items {
                    item.snippet = self.with_braces(&item.text);
                }
                items
            }
            Place::Argument { owner, written } => match *owner {
                ArgumentOwner::Field { owner, field } => {
                    let entry = owner.and_then(|owner| schema.ty(owner));
                    let found = entry.zip(owner.and_then(|owner| schema.field(owner, field)));
                    let Some((entry, (_, field))) = found else {
                        return Vec::new();
                    };
                    let owner = ArgumentOwner::Field {
                        owner: Some(entry.name()),
                        field: &field.name,
                    };
                    let symbol = |name| Symbol::Argument { owner, name };
                    self.inputs(field.arguments.iter(), written, symbol)
                }
                ArgumentOwner::Directive(name) => {
                    let Some(known) = schema.directive(name).first() else {
                        return Vec::new();
                    };
                    let owner = ArgumentOwner::Directive(&known.item.name);
                    let symbol = |name| Symbol::Argument { owner, name };
                    self.inputs(known.item.arguments.iter(), written, symbol)
                }
            },
            Place::InputField { owner, written } => {
                let Some(entry) = schema.ty(owner) else {
                    return Vec::new();
                };
                // 書けるのは 1 つだけ。
                if entry.has_directive("oneOf") && !written.is_empty() {
                    return Vec::new();
                }
                let owner = Some(&**entry.name());
                let inputs = entry.inputs().map(|(_, input)| input);
                self.inputs(inputs, written, |name| Symbol::InputField { owner, name })
            }
            Place::Value {
                slot,
                is_variable,
                is_constant,
            } => {
                let mut items = Vec::new();
                if let Some(slot) = slot.as_ref().filter(|_| !is_variable) {
                    items.extend(self.known_values(slot));
                }
                if !is_constant {
                    let found = variables(&self.request, self.marked).into_iter();
                    let fits = found.filter(|variable| {
                        let slot = slot.as_ref();
                        slot.is_none_or(|slot| variable.is_allowed(slot))
                    });
                    items.extend(fits.map(|variable| Item {
                        detail: Some(variable.ty.clone()),
                        ..Item::new(format!("${}", variable.name), ItemKind::Variable)
                    }));
                }
                let is_nullable = |slot: &Slot| !slot.is_non_null();
                if !is_variable && slot.as_ref().is_some_and(is_nullable) {
                    items.push(Item::new("null", ItemKind::Keyword));
                }
                items
            }
            Place::Directive { location, written } => {
                let known = schema.directives().map(|known| &known.item);
                self.directives(known.filter(|item| {
                    let is_written = written.contains(&&*item.name);
                    item.locations.contains(location) && (item.is_repeatable || !is_written)
                }))
            }
            Place::KnownDirective => {
                let mut items = self.directives(schema.directives().map(|known| &known.item));
                items.iter_mut().for_each(|item| item.snippet = None);
                items
            }
            Place::Type { wanted, written } => {
                let types = schema.types().filter(|entry| {
                    let kind = entry.kind();
                    let is_wanted = match wanted {
                        Wanted::Input => kind.is_input(),
                        Wanted::Output => kind.is_output(),
                        Wanted::Kind(wanted) => kind == *wanted,
                    };
                    is_wanted && !written.contains(&&**entry.name())
                });
                self.types(types)
            }
            Place::Member(node) => self.missing_fields(node),
        }
    }

    /// 後ろに `open` があれば書き足さない、`text` と空の `{ }`。
    fn with_braces(&self, text: &str) -> Option<String> {
        (!matches!(self.marked.next, Some('{' | '@'))).then(|| format!("{text} {{ $0 }}"))
    }

    fn fields(&self, owner: &'a TypeEntry) -> Vec<Item<'a>> {
        let schema = self.request.schema;
        let mut seen = HashSet::new();
        let fields = schema.fields(owner.name());
        let fields = fields.filter(|(_, field)| seen.insert(&*field.name));
        let items = fields.map(|(_, field)| Item {
            detail: field.ty.as_ref().map(ToString::to_string),
            snippet: self.selected(field),
            is_deprecated: field.deprecated.is_some(),
            symbol: Some(Symbol::Field {
                owner: Some(owner.name()),
                name: &field.name,
            }),
            ..Item::new(&*field.name, ItemKind::Field)
        });
        items.collect()
    }

    /// 必須の引数と、選択の要る型の `{ }` を付けた `field`。要らないか、もう書いてあれば `None`。
    fn selected(&self, field: &FieldSummary) -> Option<String> {
        if self.marked.next == Some('(') {
            return None;
        }
        let ty = field.ty.as_ref();
        let ty = ty.and_then(|ty| self.request.schema.ty(&ty.name));
        let is_composite = ty.is_some_and(|entry| entry.kind().is_composite());
        let arguments = required(&field.arguments);
        let text = format!("{}{arguments}", field.name);
        let braces = is_composite.then(|| self.with_braces(&text)).flatten();
        braces.or_else(|| (!arguments.is_empty()).then_some(text))
    }

    /// `written` にない引数か、input のフィールド。必須のものを先にする。
    fn inputs(
        &self,
        declared: impl Iterator<Item = &'a InputSummary>,
        written: &[&str],
        symbol: impl Fn(&'a str) -> Symbol<'a>,
    ) -> Vec<Item<'a>> {
        let mut seen: HashSet<&str> = written.iter().copied().collect();
        let mut left: Vec<_> = declared.filter(|input| seen.insert(&input.name)).collect();
        left.sort_by_key(|input| !input.is_required());
        let is_new = self.marked.next != Some(':');
        let items = left.into_iter().map(|input| Item {
            detail: input.ty.as_ref().map(ToString::to_string),
            snippet: is_new.then(|| format!("{}: $0", input.name)),
            is_deprecated: input.deprecated.is_some(),
            symbol: Some(symbol(&input.name)),
            ..Item::new(&*input.name, ItemKind::Argument)
        });
        items.collect()
    }

    /// 型だけで決まる値。
    fn known_values(&self, slot: &Slot) -> Vec<Item<'a>> {
        let Some(entry) = self.request.schema.ty(slot.name) else {
            return Vec::new();
        };
        if &**entry.name() == "Boolean" {
            let words = ["true", "false"];
            return words
                .map(|word| Item::new(word, ItemKind::Keyword))
                .to_vec();
        }
        let owner = Some(&**entry.name());
        let mut seen = HashSet::new();
        let values = entry.values().map(|(_, value)| value);
        let values = values.filter(|value| seen.insert(&*value.name));
        let items = values.map(|value| Item {
            detail: owner.map(str::to_owned),
            is_deprecated: value.deprecated.is_some(),
            symbol: Some(Symbol::EnumValue {
                owner,
                name: &value.name,
            }),
            ..Item::new(&*value.name, ItemKind::EnumValue)
        });
        items.collect()
    }

    fn directives(&self, found: impl Iterator<Item = &'a Arc<DirectiveSummary>>) -> Vec<Item<'a>> {
        let mut found: Vec<_> = found.collect();
        found.sort_unstable_by_key(|item| &item.name);
        let items = found.into_iter().map(|item| {
            let label = format!("@{}", item.name);
            let arguments = required(&item.arguments);
            let is_needed = !arguments.is_empty() && self.marked.next != Some('(');
            Item {
                snippet: is_needed.then(|| format!("{label}{arguments}")),
                is_deprecated: item.deprecated.is_some(),
                symbol: Some(Symbol::Directive(&item.name)),
                ..Item::new(label, ItemKind::Directive)
            }
        });
        items.collect()
    }

    /// 名前の順。初めからある `__` の型は後ろ。
    fn types(&self, found: impl Iterator<Item = &'a TypeEntry>) -> Vec<Item<'a>> {
        let mut found: Vec<_> = found.collect();
        found.sort_unstable_by_key(|entry| (entry.name().starts_with("__"), entry.name()));
        let items = found.into_iter().map(|entry| Item {
            detail: Some(entry.kind().keyword().to_owned()),
            symbol: Some(Symbol::Type(entry.name())),
            ..Item::new(&**entry.name(), ItemKind::Type(entry.kind()))
        });
        items.collect()
    }

    /// `owner` に重なる、選択のできる型か。`owner` が分からなければ、どの型でもよい。
    fn overlaps(&self, owner: Option<&str>) -> impl Fn(&str) -> bool + use<'a> {
        let schema = self.request.schema;
        let owner = owner.and_then(|owner| schema.ty(owner));
        let owner = owner.filter(|entry| entry.kind().is_composite());
        let possible = owner.map(|entry| {
            let types = schema.possible_types(entry.name());
            (entry.name(), types.into_iter().collect::<HashSet<_>>())
        });
        move |name| match &possible {
            None => schema
                .ty(name)
                .is_some_and(|entry| entry.kind().is_composite()),
            Some((owner, possible)) => {
                let types = schema.possible_types(name);
                ***owner == *name || types.iter().any(|name| possible.contains(name))
            }
        }
    }

    fn conditions(&self, owner: Option<&str>) -> Vec<Item<'a>> {
        let overlaps = self.overlaps(owner);
        let types = self.request.schema.types();
        self.types(types.filter(|entry| overlaps(entry.name())))
    }

    /// `...` の後。
    fn spreads(&self, owner: Option<&str>) -> Vec<Item<'a>> {
        let schema = self.request.schema;
        let overlaps = self.overlaps(owner);
        // 自分に戻るフラグメントは使えない。
        let nodes = self.marked.tree.document.definitions.iter();
        let mut own = nodes.filter_map(|node| match node {
            Definition::Fragment(node) if node.range.contains_range(self.marked.marker) => {
                Some(self.marked.tree.text(node.name?))
            }
            _ => None,
        });
        let own = own.next().map(|name| Users::of(schema).reaching(name));
        let mut found: Vec<_> = schema
            .fragments()
            .filter_map(|all| {
                all.iter().map(|known| &known.item).find(|item| {
                    let condition = item.type_condition.as_ref();
                    condition.is_some_and(|condition| overlaps(&condition.name))
                })
            })
            .filter(|item| own.as_ref().is_none_or(|own| !own.contains(&*item.name)))
            .collect();
        found.sort_unstable_by_key(|item| &item.name);
        let fragments = found.into_iter().map(|item| Item {
            detail: item
                .type_condition
                .as_ref()
                .map(|condition| format!("on {}", condition.name)),
            symbol: Some(Symbol::Fragment(&item.name)),
            ..Item::new(&*item.name, ItemKind::Fragment)
        });
        // `...on` とつなげて書かない。
        let gap = if self.marked.follows(Kind::Spread) {
            " "
        } else {
            ""
        };
        let on = Item {
            text: format!("{gap}on"),
            ..Item::new("on", ItemKind::Keyword)
        };
        let conditions = self.conditions(owner).into_iter().map(|item| {
            let label = format!("on {}", item.label);
            let text = format!("{gap}{label}");
            Item {
                label,
                snippet: self.with_braces(&text),
                text,
                ..item
            }
        });
        fragments.chain([on]).chain(conditions).collect()
    }

    /// 実装する interface の、まだ書いていないフィールド。
    fn missing_fields(&self, node: &TypeDefinition) -> Vec<Item<'a>> {
        let request = &self.request;
        let schema = request.schema;
        let tree = &self.marked.tree;
        let owner = node.name.and_then(|name| schema.ty(tree.text(name)));
        // 直接に書いたものと、別の所の `extend` に書いたものと、それらの実装するもの。
        let mut interfaces: Vec<&TypeEntry> = Vec::new();
        let written = node.interfaces.iter().map(|name| tree.text(*name));
        let extended = owner.into_iter().flat_map(TypeEntry::interfaces);
        let mut waiting: Vec<_> = written
            .chain(extended.map(|(_, interface)| &*interface.name))
            .filter_map(|name| schema.ty(name))
            .collect();
        waiting.reverse();
        while let Some(entry) = waiting.pop() {
            let is_known = interfaces.iter().any(|known| known.name() == entry.name());
            if is_known || entry.kind() != TypeKind::Interface {
                continue;
            }
            interfaces.push(entry);
            let inherited = entry.interfaces();
            waiting.extend(inherited.filter_map(|(_, interface)| schema.ty(&interface.name)));
        }
        let own = node.fields.iter().map(|field| field.name);
        let own = own.filter(|name| name.range != self.marked.marker);
        let mut seen: HashSet<&str> = own.map(|name| tree.text(name)).collect();
        // 索引には、打ちかけの名前もある。
        let fields = owner.into_iter().flat_map(TypeEntry::fields);
        let fields = fields.filter(|(path, field)| {
            ***path != *request.path || field.name_range.start != self.marked.word.start
        });
        seen.extend(fields.map(|(_, field)| &*field.name));

        let describer = Describer::new(request.sources);
        let is_new = !matches!(self.marked.next, Some(':' | '('));
        let inherited = interfaces.into_iter();
        let inherited = inherited.flat_map(|entry| {
            let fields = entry.fields();
            fields.map(move |(path, field)| (entry, path, field))
        });
        let missing = inherited.filter(|(_, _, field)| seen.insert(&field.name));
        let items = missing.map(|(entry, path, field)| {
            let item = Item::new(&*field.name, ItemKind::Field);
            Item {
                detail: field.ty.as_ref().map(ToString::to_string),
                text: if is_new {
                    describer.field(path, field)
                } else {
                    item.text
                },
                is_deprecated: field.deprecated.is_some(),
                symbol: Some(Symbol::Field {
                    owner: Some(entry.name()),
                    name: &field.name,
                }),
                ..item
            }
        });
        items.collect()
    }
}

/// `(a: $1, b: $2)`。必須の引数がなければ空。
fn required(arguments: &[InputSummary]) -> String {
    let required = arguments.iter().filter(|input| input.is_required());
    let written: Vec<_> = required
        .zip(1..)
        .map(|(input, number)| format!("{}: ${number}", input.name))
        .collect();
    if written.is_empty() {
        String::new()
    } else {
        format!("({})", written.join(", "))
    }
}
