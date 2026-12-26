//! 規則が共に使う、調べるファイルとその周り。

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use foldhash::{HashMap, HashSet};

use super::{Diagnostic, MAX_FOUND, Target};
use crate::declarations::Place;
use crate::embedded::Section;
use crate::index::{InputSummary, Schema, TypeEntry, TypeSummary, View};
use crate::locale::{Locale, localized};
use crate::resolve::possible_roots;
use crate::similar::Similar;
use crate::sources::Sources;
use crate::syntax::Tree;
use crate::syntax::ast::*;
use crate::text::TextRange;

/// 1 つの文書を調べる間に抱える、ほかのファイルの長さの合計が、これを超えたら、もう読まない。構文木は、
/// 詰めて書いたファイルの 70 倍ほどになる。
const MAX_HELD: usize = 8 * 1024 * 1024;

/// 調べ終えるまで抱えておく、ほかのファイルの構文木。
#[derive(Default)]
pub struct Trees {
    /// 読めなかったか、読むのをやめたものは `None`。
    files: HashMap<Arc<Path>, Option<Arc<Tree>>>,
    held: usize,
}

impl Trees {
    /// `None` なら、中身は分からない。
    pub fn get(&mut self, sources: &dyn Sources, path: &Arc<Path>) -> Option<&Tree> {
        if !self.files.contains_key(path) {
            let is_full = self.held > MAX_HELD;
            let tree = (!is_full).then(|| sources.tree(path)).flatten();
            self.held += tree.as_ref().map_or(0, |tree| tree.source.len());
            self.files.insert(path.clone(), tree);
        }
        self.files.get(path)?.as_deref()
    }
}

/// 調べるファイルから使うフラグメントの書かれた、ほかのファイル。
pub struct Library(Trees);

impl Library {
    /// 要るのに読まなかったファイル。中のフラグメントは分からない。
    pub fn unread(&self) -> impl Iterator<Item = &Arc<Path>> {
        let files = self.0.files.iter();
        files.filter_map(|(path, tree)| tree.is_none().then_some(path))
    }
}

impl Library {
    pub fn load(target: Target, schema: &Schema) -> Self {
        let mut files = Trees::default();
        let mut known: HashSet<(Arc<Path>, Arc<str>)> = HashSet::default();
        let own: Arc<Path> = target.path.into();
        let mut left: Vec<(Arc<Path>, Arc<str>)> = Vec::new();
        for definition in &target.tree.document.definitions {
            let set = match definition {
                Definition::Operation(node) => node.selection_set.as_ref(),
                Definition::Fragment(node) => node.selection_set.as_ref(),
                _ => None,
            };
            for name in spreads_of(set) {
                left.push((own.clone(), target.tree.text(name).into()));
            }
        }
        while let Some((from, name)) = left.pop() {
            if !known.insert((from.clone(), name.clone())) {
                continue;
            }
            let Some(declared) = only_fragment(schema, &from, &name) else {
                continue;
            };
            let path = &declared.path;
            if **path != *own && files.get(target.sources, path).is_none() {
                continue;
            }
            let inner = declared.item.spreads.iter();
            left.extend(inner.map(|name| (path.clone(), name.clone())));
        }
        Self(files)
    }
}

/// 選択の中で広げているフラグメントの名前。重なることもある。順は決まらない。
pub fn spreads_of(set: Option<&SelectionSet>) -> Vec<Name> {
    let mut found = Vec::new();
    let mut left: Vec<&SelectionSet> = set.into_iter().collect();
    while let Some(set) = left.pop() {
        for selection in &set.selections {
            match selection {
                Selection::Field(node) => left.extend(&node.selection_set),
                Selection::Inline(node) => left.extend(&node.selection_set),
                Selection::Spread(node) => found.extend(node.name),
            }
        }
    }
    found
}

/// ファイル `from` の `...name` が指すもの。同じファイルにあれば、それを選ぶ。1 つに決まらなければ `None`。
fn only_fragment<'a>(
    schema: &'a Schema,
    from: &Path,
    name: &str,
) -> Option<&'a crate::index::Declared<crate::index::FragmentSummary>> {
    let all = schema.fragment(name);
    let mut own = all.iter().filter(|declared| *declared.path == *from);
    match (own.next(), own.next(), all) {
        (Some(only), None, _) | (None, _, [only]) => Some(only),
        _ => None,
    }
}

/// フラグメントと、その書かれたファイル。
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub path: &'a Path,
    pub tree: &'a Tree,
    pub node: &'a Fragment,
    /// 構文の誤りがないか。
    pub is_sound: bool,
}

impl Source<'_> {
    /// `${…}` の所に、読めないものがあるか。
    pub fn has_holes(&self) -> bool {
        self.tree.has_holes(self.node.range)
    }
}

/// 足りないものか、全体を見て言う誤り。`${…}` のある定義では言えない。
const NEEDS_ALL: [&str; 10] = [
    "conflicting-fields",
    "lone-anonymous-operation",
    "mismatched-variable",
    "missing-argument",
    "missing-input-field",
    "missing-selection",
    "one-of",
    "subscription-root",
    "undefined-variable",
    "unused-variable",
];

pub struct Checker<'a> {
    pub path: &'a Path,
    pub tree: &'a Tree,
    pub schema: &'a Schema,
    pub sources: &'a dyn Sources,
    pub locale: Locale,
    library: &'a Library,
    similar: &'a Similar,
    cancelled: &'a AtomicBool,
    /// 調べる定義。構文の誤りのあるものと、スキーマに入っていない宣言を除く。
    sound: Vec<&'a Definition>,
    fragments: HashMap<(&'a Path, &'a str), Source<'a>>,
    /// スキーマの側で、知らない名前を誤りと言えるか。
    pub knows_types: bool,
    /// クエリの側で、知らない名前を誤りと言えるか。
    pub knows_queries: bool,
    found: RefCell<Vec<Diagnostic>>,
}

impl<'a> Checker<'a> {
    pub fn new(
        target: Target<'a>,
        view: View<'a>,
        library: &'a Library,
        similar: &'a Similar,
        locale: Locale,
        cancelled: &'a AtomicBool,
    ) -> Self {
        let schema: &Schema = view.schema;
        let mut fragments = HashMap::default();
        let others = library.0.files.iter();
        let others = others.filter_map(|(path, tree)| Some((&**path, tree.as_deref()?)));
        for (path, tree) in others.chain([(target.path, target.tree)]) {
            for (definition, is_sound) in judged(tree) {
                let Definition::Fragment(node) = definition else {
                    continue;
                };
                if let Some(name) = node.name {
                    let source = Source {
                        path,
                        tree,
                        node,
                        is_sound,
                    };
                    fragments.insert((path, tree.text(name)), source);
                }
            }
        }
        // 書かれた型が、手元のスキーマのすべてか。`extend` だけの型や、クエリの型がないときは、元のスキーマが
        // ほかの所（introspection の JSON や、サーバー）にあるかもしれない。
        let is_defined = |entry: &TypeEntry| entry.is_defined();
        let has_query = possible_roots(schema, OperationKind::Query)
            .iter()
            .any(|name| {
                let is_whole = |entry: &TypeEntry| is_defined(entry) || is_given_root(schema, name);
                schema.ty(name).is_some_and(is_whole)
            });
        Self {
            path: target.path,
            tree: target.tree,
            schema,
            sources: target.sources,
            locale,
            library,
            similar,
            cancelled,
            sound: judged(target.tree)
                .into_iter()
                .filter(|(definition, is_sound)| {
                    *is_sound && (view.declares || definition.is_query())
                })
                .map(|(definition, _)| definition)
                .collect(),
            fragments,
            knows_types: schema.is_closed()
                && !schema.is_empty()
                && (has_query || schema.types().all(is_defined)),
            knows_queries: schema.is_closed() && has_query,
            found: RefCell::default(),
        }
    }

    /// 読んであるファイルの構文木。
    pub fn tree_of(&self, path: &Path) -> Option<&'a Tree> {
        if path == self.path {
            return Some(self.tree);
        }
        self.library.0.files.get(path)?.as_deref()
    }

    /// もう調べなくてよいか。取り消されたか、[`MAX_FOUND`] まで見つけた。
    pub fn is_done(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || self.found.borrow().len() >= MAX_FOUND
    }

    /// 調べる定義。
    pub fn sound(&self) -> impl Iterator<Item = &'a Definition> + use<'a, '_> {
        self.sound.iter().copied()
    }

    pub fn operations(&self) -> impl Iterator<Item = &'a Operation> + use<'a, '_> {
        self.sound().filter_map(|definition| match definition {
            Definition::Operation(node) => Some(node),
            _ => None,
        })
    }

    pub fn own_fragments(&self) -> impl Iterator<Item = &'a Fragment> + use<'a, '_> {
        self.sound().filter_map(|definition| match definition {
            Definition::Fragment(node) => Some(node),
            _ => None,
        })
    }

    pub fn types(&self) -> impl Iterator<Item = (&'a TypeDefinition, &'a str)> + use<'a, '_> {
        let tree = self.tree;
        self.sound().filter_map(move |definition| match definition {
            Definition::Type(node) => Some((node, tree.text(node.name?))),
            _ => None,
        })
    }

    /// ファイル `from` の `...name` が指すフラグメント。1 つに決まらないか、読めなければ `None`。
    pub fn fragment(&self, from: &Path, name: &str) -> Option<Source<'a>> {
        let declared = only_fragment(self.schema, from, name)?;
        let found = self.fragments.get(&(&*declared.path, name)).copied();
        found.filter(|source| source.is_sound)
    }

    /// 種類が 1 つに決まり、定義が手元にある型。
    pub fn whole(&self, name: &str) -> Option<&'a TypeEntry> {
        let entry = self.schema.ty(name)?;
        let is_defined = entry.is_defined() || is_given_root(self.schema, name);
        (entry.has_one_kind() && is_defined).then_some(entry)
    }

    pub fn kind(&self, name: &str) -> Option<TypeKind> {
        self.whole(name).map(TypeEntry::kind)
    }

    pub fn add(&self, diagnostic: Diagnostic) {
        let mut found = self.found.borrow_mut();
        if found.len() < MAX_FOUND {
            found.push(diagnostic);
        }
    }

    pub fn add_all(&self, diagnostics: impl IntoIterator<Item = Diagnostic>) {
        diagnostics.into_iter().for_each(|one| self.add(one));
    }

    pub fn error(&self, range: TextRange, code: &'static str, message: String) {
        self.add(Diagnostic::error(range, code, message));
    }

    /// 調べるファイルの中の場所。
    pub fn here(&self, range: TextRange) -> Place {
        Place {
            path: self.path.into(),
            range,
        }
    }

    /// `range` のある文書。`.graphql` では、全体が 1 つ。
    pub fn section(&self, range: TextRange) -> &'a Section {
        let found = self.tree.section_of(range);
        found.unwrap_or(&self.tree.sections[0])
    }

    /// 同じ文書の中で、前にも書いた名前。`message` は、2 つ目からの誤りの文。
    pub fn duplicates(
        &self,
        names: impl IntoIterator<Item = Name>,
        code: &'static str,
        message: impl Fn(&str) -> String,
    ) {
        let mut known: HashMap<(u32, &str), Name> = HashMap::default();
        for name in names {
            let text = self.tree.text(name);
            let key = (self.section(name.range).range.start, text);
            match known.get(&key) {
                Some(first) => self.add(
                    Diagnostic::error(name.range, code, message(text))
                        .related(self.here(first.range), self.first_text()),
                ),
                None => {
                    known.insert(key, name);
                }
            }
        }
    }

    /// 重複の、初めの場所に添える文。
    pub fn first_text(&self) -> String {
        localized!(self.locale, "First written here", "初めはここ")
    }

    /// 近い名前。文に添えるものと、置き換える候補。
    pub fn suggest<'n>(
        &self,
        name: &str,
        names: impl IntoIterator<Item = &'n str>,
    ) -> (String, Vec<String>) {
        let found = self.similar.find(name, names);
        if found.is_empty() {
            return (String::new(), found);
        }
        let shown: Vec<String> = found.iter().map(|name| format!("`{name}`")).collect();
        let shown = shown.join(&localized!(self.locale, " or ", "・"));
        let text = localized!(
            self.locale,
            ". Did you mean {shown}?",
            "。もしかして {shown}"
        );
        (text, found)
    }

    /// 見つけたままの誤り。
    pub fn take(&self) -> Vec<Diagnostic> {
        self.found.take()
    }

    /// 見つけた誤り。位置の順で、同じものは 1 つにする。
    pub fn finish(self) -> Vec<Diagnostic> {
        let mut found = self.take();
        let definitions = self.tree.document.definitions.iter();
        let holed = definitions.filter(|one| self.tree.has_holes(one.range()));
        let holed: Vec<TextRange> = holed.map(Definition::range).collect();
        if !holed.is_empty() {
            // `${…}` の中の文書は、別のもの。
            found.retain(|one| {
                let mut around = holed.iter();
                !NEEDS_ALL.contains(&one.code)
                    || !around.any(|definition| {
                        definition.contains_range(one.range)
                            && self.section(one.range).owns(*definition)
                    })
            });
        }
        fn key(found: &Diagnostic) -> (u32, u32, &str, &str) {
            (
                found.range.start,
                found.range.end,
                found.code,
                &found.message,
            )
        }
        found.sort_by(|a, b| key(a).cmp(&key(b)));
        found.dedup_by(|a, b| key(a) == key(b));
        found
    }
}

/// 設定で揃えたスキーマの、ルートの型か。
///
/// ルートの型は、`extend` だけで分けて書く流儀がある。設定があって宣言が揃っていれば、それで全部と言える。
fn is_given_root(schema: &Schema, name: &str) -> bool {
    schema.is_configured()
        && schema.is_closed()
        && OperationKind::ALL
            .into_iter()
            .any(|kind| possible_roots(schema, kind).contains(&name))
}

/// 定義と、書かれたとおりに読めているか。
///
/// 閉じ忘れの誤りは、次の定義の始まりまでに出る。
pub fn judged(tree: &Tree) -> Vec<(&Definition, bool)> {
    let definitions = &tree.document.definitions;
    let mut errors = tree.errors.iter().map(|error| error.range.start).peekable();
    let mut found = Vec::with_capacity(definitions.len());
    for (at, definition) in definitions.iter().enumerate() {
        let start = definition.range().start;
        let next = definitions.get(at + 1);
        let end = next.map_or(u32::MAX, |next| next.range().start);
        while errors.next_if(|error| *error < start).is_some() {}
        let mut is_sound = errors.next_if(|error| *error < end).is_none();
        // `${…}` の中の文書は、外側の途中に入る。
        if tree.sections.len() > 1 {
            let range = definition.range();
            let from = tree
                .errors
                .partition_point(|error| error.range.start < range.start);
            let mut errors = tree.errors[from..]
                .iter()
                .take_while(|error| error.range.start <= range.end);
            is_sound &= !errors.any(|error| range.contains_range(error.range));
        }
        // 宣言は、`${…}` で書かれたものを知らずに調べられない。
        is_sound &= definition.is_query() || !tree.has_holes(definition.range());
        found.push((definition, is_sound));
    }
    found
}

/// input か引数の一覧のうち、どの定義でも省けないもの。
///
/// 定義が 1 つなら、拡張で足したものも含める。重なっていれば、拡張がどの定義のものか分からない。
pub fn required_inputs<'a>(entry: &'a TypeEntry) -> Vec<&'a InputSummary> {
    let parts: Vec<&TypeSummary> = entry.parts().iter().map(|part| &*part.item).collect();
    let definitions: Vec<&TypeSummary> = entry.definitions().map(|part| &*part.item).collect();
    let everywhere = |name: &str| {
        definitions.iter().all(|part| {
            let mut inputs = part.inputs.iter();
            inputs.any(|input| *input.name == *name && input.is_required())
        })
    };
    let is_single = definitions.len() == 1;
    let from: &[&'a TypeSummary] = if is_single {
        &parts
    } else {
        &definitions[..definitions.len().min(1)]
    };
    let inputs = from.iter().flat_map(|part| part.inputs.iter());
    inputs
        .filter(|input| input.is_required() && (is_single || everywhere(&input.name)))
        .collect()
}
