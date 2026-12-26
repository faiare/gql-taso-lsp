//! 参照の検索。
//!
//! 名前の単語を含むファイルだけを解析して、確かめる。持ち主の型が分からない名前は、確かなものに混ぜず、
//! [`References::maybe`] で返す。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use foldhash::{HashMap, HashMapExt as _, HashSet};
use rayon::prelude::*;

use crate::declarations::{Origin, Place, declared, type_definitions, written};
use crate::gate;
use crate::index::{BUILTIN, Schema, TypeEntry, View, is_introspection};
use crate::resolve::{ArgumentOwner, Occurrence, Symbol, walk};
use crate::responses;
use crate::syntax::ast::{
    Definition, Directive, DirectiveLocation, OperationKind, StringValue, Type, TypeKind, Value,
};
use crate::syntax::lexer::{Kind, lex};
use crate::syntax::{Language, Tree};
use crate::text::TextRange;
use crate::variables;

/// 見つかった参照。どれも、ファイルと位置の順。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct References {
    pub declarations: Vec<Place>,
    /// 確かな参照。`extend` の後の名前も含む。
    pub references: Vec<Place>,
    /// 宣言と参照のうち、別のプロジェクトのスキーマでは、同じ名前の別のものも指すもの。
    pub shared: Vec<Place>,
    /// 同じ名前だが、指すものの分からないもの。別のプロジェクトのスキーマで読むファイルが、このスキーマでも
    /// 使われていて、別のものを指しているものも含む。
    pub maybe: Vec<Place>,
    /// 選択を書く文字列（`@key(fields: "id")` など）のうち、同じものを指しうる名前を含むもの。
    pub strings: Vec<Place>,
    /// 読めず、調べられなかったファイル。
    pub unreadable: Vec<Arc<Path>>,
}

impl References {
    fn sort(&mut self) {
        for places in [
            &mut self.declarations,
            &mut self.references,
            &mut self.shared,
            &mut self.maybe,
            &mut self.strings,
        ] {
            places.sort_unstable();
            places.dedup();
        }
    }

    fn append(&mut self, mut other: Self) {
        self.declarations.append(&mut other.declarations);
        self.references.append(&mut other.references);
        self.shared.append(&mut other.shared);
        self.maybe.append(&mut other.maybe);
        self.strings.append(&mut other.strings);
        self.unreadable.append(&mut other.unreadable);
    }

    pub(crate) fn add(&mut self, place: Place, is_definition: bool) {
        if is_definition {
            self.declarations.push(place);
        } else {
            self.references.push(place);
        }
    }
}

/// `text` に、単語 `name` があるか。
pub(crate) fn has_word(text: &str, name: &str) -> bool {
    let is_name = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    let bytes = text.as_bytes();
    text.match_indices(name).any(|(at, _)| {
        let before = at.checked_sub(1).and_then(|before| bytes.get(before));
        let after = bytes.get(at + name.len());
        !before.is_some_and(is_name) && !after.is_some_and(is_name)
    })
}

/// `owner` の宣言と 1 つのものとみなす、同じ名前の宣言を持つ型。
///
/// interface の宣言と、それを実装する型の宣言は、片方だけでは名前を変えられない。`has` は、その宣言を持つか。
pub(crate) fn family<'a>(
    schema: &'a Schema,
    owner: &'a str,
    has: impl Fn(&TypeEntry) -> bool,
) -> Vec<&'a str> {
    let mut found = vec![owner];
    let mut at = 0;
    while let Some(entry) = found.get(at).map(|name| schema.ty(name)) {
        let name = found[at];
        at += 1;
        let above = entry.into_iter().flat_map(TypeEntry::interfaces);
        let above = above.map(|(_, interface)| &*interface.name);
        let below = schema.implementers(name).iter().map(|name| &**name);
        for name in above.chain(below) {
            if !found.contains(&name) && schema.ty(name).is_some_and(&has) {
                found.push(name);
            }
        }
    }
    found
}

enum Match {
    Yes,
    Maybe,
    No,
}

/// 1 つのスキーマの中の、探すもの。
pub(crate) struct Target<'a> {
    pub schema: &'a Schema,
    pub symbol: Symbol<'a>,
    /// フィールド・引数・enum の値の、持ち主の型。
    pub owners: Vec<&'a str>,
}

impl<'a> Target<'a> {
    /// 指すものが分からないか、1 つのファイルの中だけで決まるものなら `None`。
    pub fn new(symbol: Symbol<'a>, schema: &'a Schema) -> Option<Self> {
        let owners = match symbol {
            Symbol::Type(_) | Symbol::Directive(_) | Symbol::Fragment(_) => Vec::new(),
            Symbol::Field { owner, name } => family(schema, owner?, |entry| {
                entry.fields().any(|(_, field)| *field.name == *name)
            }),
            Symbol::Argument {
                owner: ArgumentOwner::Field { owner, field },
                name,
            } => family(schema, owner?, |entry| {
                let mut fields = entry.fields().filter(|(_, known)| *known.name == *field);
                fields.any(|(_, field)| field.arguments.iter().any(|known| *known.name == *name))
            }),
            Symbol::Argument { .. } => Vec::new(),
            Symbol::InputField { owner, .. } | Symbol::EnumValue { owner, .. } => vec![owner?],
            Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => return None,
        };
        Some(Self {
            schema,
            symbol,
            owners,
        })
    }

    /// 持ち主ごとの、探すもの。
    pub fn symbols(&self) -> Vec<Symbol<'a>> {
        if self.owners.is_empty() {
            return vec![self.symbol];
        }
        let owners = self.owners.iter();
        let name = self.symbol.name();
        owners
            .map(|owner| with(self.symbol, Some(owner), name))
            .collect()
    }

    fn matches(&self, other: Symbol) -> Match {
        if self.symbol.name() != other.name() {
            return Match::No;
        }
        let owner = match (self.symbol, other) {
            (Symbol::Field { .. }, Symbol::Field { owner, .. })
            | (Symbol::InputField { .. }, Symbol::InputField { owner, .. })
            | (Symbol::EnumValue { .. }, Symbol::EnumValue { owner, .. }) => owner,
            (
                Symbol::Argument {
                    owner: ArgumentOwner::Field { field, .. },
                    ..
                },
                Symbol::Argument {
                    owner:
                        ArgumentOwner::Field {
                            owner,
                            field: other,
                        },
                    ..
                },
            ) if field == other => owner,
            (one, other) if one == other => return Match::Yes,
            _ => return Match::No,
        };
        match owner {
            None => Match::Maybe,
            Some(owner) if self.owners.contains(&owner) => Match::Yes,
            Some(owner) if self.schema.ty(owner).is_none() => Match::Maybe,
            Some(_) => Match::No,
        }
    }

    /// 構文の誤りで読み飛ばした所にある、同じ名前。`read` は、読めた所。
    fn unread(&self, tree: &Tree, read: &HashSet<TextRange>) -> impl Iterator<Item = TextRange> {
        let name = self.symbol.name();
        let is_broken = !tree.errors.is_empty();
        // 文法の単語は、読めた所にあっても名前ではない。
        let is_searched = is_broken && !is_keyword(name);
        let sections = tree.sections.iter().filter(|_| is_searched);
        let tokens = sections.flat_map(|section| lex(&tree.source, section).tokens);
        tokens
            .filter(|token| token.kind == Kind::Name && token.range.of(&tree.source) == name)
            .map(|token| token.range)
            .filter(|range| !read.contains(range))
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// `owner` の選択を書いた文字列の値 `value` に、同じものを指しうる名前があるか。
    fn is_selected(&self, value: &str, owner: Option<&str>) -> bool {
        // `__` で始まる名前の型はないので、持ち主の分からない選択になる。
        let owner = owner.unwrap_or("__");
        let set = if value.trim_start().starts_with('{') {
            format!("fragment F on {owner} {value}")
        } else {
            format!("fragment F on {owner} {{ {value} }}")
        };
        let tree = Tree::parse(set, Language::GraphQl);
        let start = "fragment F on ".len() + owner.len();
        let mut is_found = false;
        walk(&tree, self.schema, |occurrence| {
            is_found |= occurrence.range.start as usize > start
                && !matches!(self.matches(occurrence.symbol), Match::No);
        });
        is_found
    }
}

/// `symbol` と同じ種類の、型 `owner` の `name`。
pub(crate) fn with<'a>(symbol: Symbol<'a>, owner: Option<&'a str>, name: &'a str) -> Symbol<'a> {
    match symbol {
        Symbol::Field { .. } => Symbol::Field { owner, name },
        Symbol::InputField { .. } => Symbol::InputField { owner, name },
        Symbol::EnumValue { .. } => Symbol::EnumValue { owner, name },
        Symbol::Argument {
            owner: ArgumentOwner::Field { field, .. },
            ..
        } => Symbol::Argument {
            owner: ArgumentOwner::Field { owner, field },
            name,
        },
        Symbol::Argument { owner, .. } => Symbol::Argument { owner, name },
        other => other,
    }
}

fn is_same(one: &Schema, other: &Schema) -> bool {
    std::ptr::eq(one, other)
}

/// `symbol` と 1 つのものとみなす、プロジェクトごとの探すもの。初めは、尋ねられたファイルのスキーマのもの。
///
/// 同じ所に書かれた宣言を使うプロジェクトを、つながる限りたどる。同じ名前でも、別の所に宣言のあるものは含まない。
/// 指すものが分からないか、1 つのファイルの中だけで決まるものなら `None`。
pub(crate) fn linked<'a>(origin: &Origin<'a>, symbol: Symbol<'a>) -> Option<Vec<Target<'a>>> {
    let first = Target::new(symbol, origin.schema())?;
    let with_schema = |target: &Target<'a>| {
        let schema = target.schema;
        let symbols = target.symbols().into_iter();
        symbols
            .map(move |symbol| (schema, symbol))
            .collect::<Vec<_>>()
    };
    let mut left = with_schema(&first);
    let mut found = vec![first];
    while let Some((schema, symbol)) = left.pop() {
        for place in written(symbol, schema) {
            // 初めからあるものは、どのプロジェクトにもある。
            if *place.path == *Path::new(BUILTIN) {
                continue;
            }
            for view in origin.index.schemas(&place.path) {
                let other: &'a Schema = view.schema;
                let known = found
                    .iter()
                    .position(|target| is_same(target.schema, other));
                let is_known = known.is_some_and(|at| found[at].symbols().contains(&symbol));
                if is_known || !written(symbol, other).contains(&place) {
                    continue;
                }
                let Some(new) = Target::new(symbol, other) else {
                    continue;
                };
                let new_symbols = with_schema(&new);
                let Some(known) = known.map(|at| &mut found[at]) else {
                    left.extend(new_symbols);
                    found.push(new);
                    continue;
                };
                for (owner, symbol) in new.owners.into_iter().zip(new_symbols) {
                    if !known.owners.contains(&owner) {
                        known.owners.push(owner);
                        left.push(symbol);
                    }
                }
            }
        }
    }
    Some(found)
}

/// 1 つの所に書かれた名前の、プロジェクトごとの読み方を合わせたもの。
#[derive(Default)]
struct Reading {
    is_definition: bool,
    /// 探すものを指すスキーマがある。
    is_found: bool,
    /// そのうち、ファイルを読む側のスキーマもそう。
    is_found_first: bool,
    /// 同じ名前の、別のものを指すスキーマがある。
    is_other: bool,
    is_unclear: bool,
}

/// `symbol` が、`schema` にあるか。`extend` だけの型は、ないものとする。
fn is_declared(symbol: Symbol, schema: &Schema) -> bool {
    match symbol {
        Symbol::Type(name) => schema.ty(name).is_some_and(|entry| entry.is_defined()),
        symbol => !written(symbol, schema).is_empty(),
    }
}

/// ファイル 1 つの中の、`targets` を指すもの。`views` は、ファイルを使うプロジェクト。初めのものが、読む側。
fn scan(path: &Arc<Path>, tree: &Tree, views: &[View], targets: &[Target]) -> References {
    let mut found = References::default();
    let at = |range| Place {
        path: path.clone(),
        range,
    };
    let of = |view: &View| {
        let mut targets = targets.iter();
        targets.find(|target| is_same(target.schema, view.schema))
    };
    let Some(first) = views.iter().find_map(of) else {
        return found;
    };
    let name = first.symbol.name();
    let types: Vec<TextRange> = type_definitions(tree).collect();
    let mut readings: HashMap<TextRange, Reading> = HashMap::new();
    for (order, view) in views.iter().enumerate() {
        let target = of(view);
        walk(tree, view.schema, |occurrence| {
            if occurrence.symbol.name() != name {
                return;
            }
            let reading = readings.entry(occurrence.range).or_default();
            reading.is_definition |= occurrence.is_definition;
            // スキーマに入っていない型は、同じ名前でも、同じものとは限らない。
            let is_apart = !view.declares
                && types
                    .iter()
                    .any(|definition| definition.contains_range(occurrence.range));
            match target.map_or(Match::No, |target| target.matches(occurrence.symbol)) {
                Match::Yes if !is_apart => {
                    reading.is_found = true;
                    reading.is_found_first |= order == 0;
                }
                Match::Yes | Match::Maybe => reading.is_unclear = true,
                Match::No => {
                    // 宣言を数えるのは重い。1 つのスキーマでは、別の読み方がない。
                    reading.is_other |=
                        views.len() > 1 && !is_apart && is_declared(occurrence.symbol, view.schema);
                }
            }
        });
    }
    let read: HashSet<TextRange> = readings.keys().copied().collect();
    for (range, reading) in readings {
        if reading.is_found && (reading.is_found_first || !reading.is_other) {
            found.add(at(range), reading.is_definition);
            if reading.is_other {
                found.shared.push(at(range));
            }
        } else if reading.is_found || reading.is_unclear {
            found.maybe.push(at(range));
        }
    }
    found.maybe.extend(first.unread(tree, &read).map(at));
    selections(tree, first.schema, |string, owner| {
        let value = tree.string(string);
        if has_word(&value, name) && first.is_selected(&value, owner) {
            found.strings.push(at(string.range));
        }
    });
    found
}

/// 文法の単語か。
fn is_keyword(name: &str) -> bool {
    const OTHERS: [&str; 10] = [
        "fragment",
        "on",
        "schema",
        "directive",
        "extend",
        "implements",
        "repeatable",
        "true",
        "false",
        "null",
    ];
    OTHERS.contains(&name)
        || OperationKind::of(name).is_some()
        || TypeKind::of(name).is_some()
        || DirectiveLocation::of(name).is_some()
}

/// スキーマの側のディレクティブに書かれた、選択を書く文字列。分かれば、その持ち主の型と一緒に `found` に渡す。
///
/// Apollo Federation の決まりに従う。`@key` と `@requires` は書かれた型の、`@provides` はフィールドの結果の型の
/// 選択を、引数 `fields` に書く。ほかのディレクティブは、引数の名前か型（`FieldSet`）で見分ける。
fn selections(tree: &Tree, schema: &Schema, mut found: impl FnMut(StringValue, Option<&str>)) {
    let mut directives = |nodes: &[Directive], owner: Option<&str>, result: Option<&str>| {
        for node in nodes {
            let Some(name) = node.name.map(|name| tree.text(name)) else {
                continue;
            };
            // `@federation__key` のように、名前空間が付くことがある。
            let owner = match name.rsplit("__").next() {
                Some("key" | "requires") => owner,
                Some("provides") => result,
                _ => None,
            };
            for argument in &node.arguments.items {
                let written = tree.text(argument.name);
                let mut inputs = schema.directive(name).iter();
                let is_set = inputs.any(|declared| {
                    let mut inputs = declared.item.arguments.iter();
                    let input = inputs.find(|input| *input.name == *written);
                    let ty = input.and_then(|input| input.ty.as_ref());
                    ty.is_some_and(|ty| ty.name.ends_with("FieldSet"))
                });
                if !is_set && written != "fields" {
                    continue;
                }
                match &argument.value {
                    Some(Value::String(string)) => found(*string, owner),
                    Some(Value::List(list)) => {
                        for item in &list.items {
                            if let Value::String(string) = item {
                                found(*string, owner);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    };
    for definition in &tree.document.definitions {
        let Definition::Type(node) = definition else {
            continue;
        };
        let owner = node.name.map(|name| tree.text(name));
        directives(&node.directives, owner, None);
        for field in &node.fields {
            let result = field.ty.as_ref().and_then(Type::name);
            directives(&field.directives, owner, result.map(|name| tree.text(name)));
        }
    }
}

/// `occurrence` の指すものの参照。取り消されたら `None`。
///
/// 指すものが分からなければ空。
#[must_use]
pub fn find(origin: &Origin, occurrence: Occurrence, cancelled: &AtomicBool) -> Option<References> {
    let mut found = References::default();
    match occurrence.symbol {
        Symbol::Variable { definition, name } => {
            let connected = variables::connected(origin, definition, name, None, cancelled)?;
            for (place, is_definition) in connected.places {
                found.add(place, is_definition);
            }
            found.unreadable = connected.unreadable;
        }
        symbol => {
            let is_apart = origin.is_apart(occurrence.range);
            let Some(targets) = linked(origin, symbol).filter(|_| !is_apart) else {
                return Some(find_in_file(origin, occurrence));
            };
            // JSON には構文木がない。書かれた宣言は、索引から分かる。
            let files = origin.index.files().map(|(path, _)| path);
            let files = files.filter(|path| !is_introspection(path));
            let files = files.filter_map(|path| {
                let views = origin.index.schemas(path);
                let mut used = views.iter();
                let is_used = used.any(|view| {
                    let mut targets = targets.iter();
                    targets.any(|target| is_same(target.schema, view.schema))
                });
                let is_partial = !is_used && origin.index.is_partial(path);
                (is_used || is_partial).then_some((path, views, is_partial))
            });
            let files: Vec<_> = files.collect();
            for target in &targets {
                let places = target.symbols().into_iter();
                let places = places.flat_map(|symbol| declared(symbol, target.schema));
                let places = places.filter(|place| is_introspection(&place.path));
                found.declarations.extend(places);
            }
            let files = files.par_iter().map(|(path, views, is_partial)| {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                let size = match origin.sources.text(path) {
                    Some(source) if !has_word(&source, symbol.name()) => {
                        return Some(References::default());
                    }
                    // 同じものを使っていても、スキーマが揃っていないので分からない。
                    Some(_) if *is_partial => None,
                    source => source.map(|source| source.len() as u64),
                };
                let _pass = size.map(gate::reserve);
                let tree = size.and_then(|_| origin.sources.tree(path));
                Some(match tree {
                    Some(tree) => scan(path, &tree, views, &targets),
                    None => References {
                        unreadable: vec![(*path).clone()],
                        ..References::default()
                    },
                })
            });
            let files: Option<Vec<References>> = files.collect();
            files?.into_iter().for_each(|file| found.append(file));
        }
    }
    found.sort();
    Some(found)
}

/// [`find`] のうち、尋ねられたファイルの中のもの。ほかのファイルは読まない。
#[must_use]
pub fn find_in_file(origin: &Origin, occurrence: Occurrence) -> References {
    let path: Arc<Path> = origin.path.into();
    let at = |range| Place {
        path: path.clone(),
        range,
    };
    let schema = origin.schema();
    let mut found = References::default();
    match occurrence.symbol {
        Symbol::Operation(_) => found.declarations.push(at(occurrence.range)),
        Symbol::Alias(_) => {
            let same = responses::same_aliases(origin.tree, occurrence.range);
            found.declarations.extend(same.into_iter().map(at));
        }
        Symbol::Variable { definition, name } => {
            let mut scopes: HashMap<u32, Vec<Occurrence>> = HashMap::new();
            walk(origin.tree, schema, |occurrence| {
                if let Symbol::Variable {
                    definition,
                    name: known,
                } = occurrence.symbol
                    && known == name
                {
                    scopes.entry(definition).or_default().push(occurrence);
                }
            });
            let near = variables::near(origin, definition, |scope| scopes.contains_key(&scope));
            for occurrence in near.iter().filter_map(|scope| scopes.get(scope)).flatten() {
                found.add(at(occurrence.range), occurrence.is_definition);
            }
        }
        symbol => {
            if let Some(target) = Target::new(symbol, schema) {
                // このファイルの中では、同じ名前のものは 1 つのもの。
                let view = View {
                    schema: origin.index.schema(origin.path),
                    declares: true,
                };
                found = scan(&path, origin.tree, &[view], &[target]);
            }
        }
    }
    found.sort();
    found
}
