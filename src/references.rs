//! 参照の検索。
//!
//! 名前の単語を含むファイルだけを解析して、確かめる。持ち主の型が分からない名前は、確かなものに混ぜず、
//! [`References::maybe`] で返す。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use foldhash::{HashMap, HashMapExt as _, HashSet, HashSetExt as _};
use rayon::prelude::*;

use crate::declarations::{Origin, Place};
use crate::index::{Schema, TypeEntry};
use crate::resolve::{ArgumentOwner, Occurrence, Symbol, walk};
use crate::responses;
use crate::syntax::ast::{
    Definition, Directive, DirectiveLocation, OperationKind, StringValue, Type, TypeKind, Value,
};
use crate::syntax::lexer::{Kind, lex};
use crate::syntax::{Language, Tree, strings};
use crate::text::TextRange;
use crate::variables;

/// 見つかった参照。どれも、ファイルと位置の順。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct References {
    pub declarations: Vec<Place>,
    /// 確かな参照。`extend` の後の名前も含む。
    pub references: Vec<Place>,
    /// 同じ名前だが、指すものの分からないもの。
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
        self.maybe.append(&mut other.maybe);
        self.strings.append(&mut other.strings);
        self.unreadable.append(&mut other.unreadable);
    }

    fn add(&mut self, place: Place, is_definition: bool) {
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

/// 探すもの。
pub(crate) struct Target<'a> {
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
        Some(Self { symbol, owners })
    }

    fn matches(&self, other: Symbol, schema: &Schema) -> Match {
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
            Some(owner) if schema.ty(owner).is_none() => Match::Maybe,
            Some(_) => Match::No,
        }
    }

    /// ファイル 1 つの中のもの。
    fn scan(&self, path: &Arc<Path>, tree: &Tree, schema: &Schema) -> References {
        let mut found = References::default();
        let at = |range| Place {
            path: path.clone(),
            range,
        };
        let mut read = HashSet::new();
        walk(tree, schema, |occurrence| {
            if occurrence.symbol.name() == self.symbol.name() {
                read.insert(occurrence.range);
            }
            match self.matches(occurrence.symbol, schema) {
                Match::Yes => found.add(at(occurrence.range), occurrence.is_definition),
                Match::Maybe => found.maybe.push(at(occurrence.range)),
                Match::No => {}
            }
        });
        found.maybe.extend(self.unread(path, tree, &read).map(at));
        selections(tree, schema, |string, owner| {
            let value = strings::value(&tree.source, string);
            if has_word(&value, self.symbol.name()) && self.is_selected(&value, owner, schema) {
                found.strings.push(at(string.range));
            }
        });
        found
    }

    /// 構文の誤りで読み飛ばした所にある、同じ名前。`read` は、読めた所。
    fn unread(
        &self,
        path: &Path,
        tree: &Tree,
        read: &HashSet<TextRange>,
    ) -> impl Iterator<Item = TextRange> {
        let name = self.symbol.name();
        let is_broken = !tree.errors.is_empty() && Language::of(path) == Some(Language::GraphQl);
        // 文法の単語は、読めた所にあっても名前ではない。
        let is_searched = is_broken && !is_keyword(name);
        let whole = TextRange::at(0, if is_searched { tree.source.len() } else { 0 });
        let tokens = lex(&tree.source, whole).tokens.into_iter();
        tokens
            .filter(|token| token.kind == Kind::Name && token.range.of(&tree.source) == name)
            .map(|token| token.range)
            .filter(|range| !read.contains(range))
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// `owner` の選択を書いた文字列の値 `value` に、同じものを指しうる名前があるか。
    fn is_selected(&self, value: &str, owner: Option<&str>, schema: &Schema) -> bool {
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
        walk(&tree, schema, |occurrence| {
            is_found |= occurrence.range.start as usize > start
                && !matches!(self.matches(occurrence.symbol, schema), Match::No);
        });
        is_found
    }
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
            let schema = origin.schema();
            let Some(target) = Target::new(symbol, schema) else {
                return Some(find_in_file(origin, occurrence));
            };
            let files: Vec<_> = origin.index.neighbors(origin.path).collect();
            let files = files.par_iter().map(|(path, _)| {
                if cancelled.load(Ordering::Relaxed) {
                    return None;
                }
                let tree = match origin.sources.text(path) {
                    Some(source) if !has_word(&source, symbol.name()) => {
                        return Some(References::default());
                    }
                    Some(_) => origin.sources.tree(path),
                    None => None,
                };
                Some(match tree {
                    Some(tree) => target.scan(path, &tree, schema),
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
                found = target.scan(&path, origin.tree, schema);
            }
        }
    }
    found.sort();
    found
}
