//! 操作とフラグメントの間でつながる変数。
//!
//! フラグメントの中の変数は、そのフラグメントを（ほかのフラグメントを通しても）使う、すべての操作のもの。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use foldhash::{HashMap, HashSet};
use rayon::prelude::*;

use crate::declarations::{Origin, Place};
use crate::index::{Name, Schema, TypeView, Wrapper};
use crate::references::has_word;
use crate::resolve::{Slot, Symbol, walk};
use crate::syntax::Tree;
use crate::syntax::ast::{Definition, VariableDefinition};

/// 型 `ty` の変数を `slot` に書けるか。仕様の「IsVariableUsageAllowed」。
///
/// `has_default` は、`null` でない既定の値が変数にあるか。
#[must_use]
pub fn is_usage_allowed(ty: TypeView, has_default: bool, slot: &Slot) -> bool {
    let mut wanted = TypeView {
        name: slot.name,
        wrappers: &slot.wrappers,
    };
    if slot.is_non_null() && !ty.is_non_null() {
        if !has_default && !slot.has_default {
            return false;
        }
        wanted = wanted.nullable();
    }
    ty.name == wanted.name && are_compatible(ty.wrappers, wanted.wrappers)
}

/// 仕様の「AreTypesCompatible」。内側の名前は比べない。
fn are_compatible(variable: &[Wrapper], location: &[Wrapper]) -> bool {
    match (variable, location) {
        ([Wrapper::NonNull, variable @ ..], [Wrapper::NonNull, location @ ..])
        | ([Wrapper::List, variable @ ..], [Wrapper::List, location @ ..]) => {
            are_compatible(variable, location)
        }
        (_, [Wrapper::NonNull, ..]) => false,
        ([Wrapper::NonNull, variable @ ..], location) => are_compatible(variable, location),
        (variable, location) => variable.is_empty() && location.is_empty(),
    }
}

/// フラグメントごとの、それを直接に使うフラグメント。
pub struct Users<'a>(HashMap<&'a str, Vec<&'a str>>);

impl<'a> Users<'a> {
    #[must_use]
    pub fn of(schema: &'a Schema) -> Self {
        let mut users: HashMap<&str, Vec<&str>> = HashMap::default();
        for one in schema.fragments().flatten() {
            for spread in &one.item.spreads {
                users.entry(spread).or_default().push(&one.item.name);
            }
        }
        Self(users)
    }

    /// フラグメント `name` と、それを直接か間接に使うフラグメントの名前。
    #[must_use]
    pub fn reaching<'n>(&self, name: &'n str) -> HashSet<&'n str>
    where
        'a: 'n,
    {
        let mut found: HashSet<&str> = HashSet::from_iter([name]);
        let mut left = vec![name];
        while let Some(name) = left.pop() {
            for user in self.0.get(name).into_iter().flatten() {
                if found.insert(user) {
                    left.push(user);
                }
            }
        }
        found
    }
}

/// `spreads` から、ほかのフラグメントを通しても使われるフラグメントの名前。
fn reached<'a>(schema: &'a Schema, spreads: &'a [Name]) -> HashSet<&'a str> {
    let mut found = HashSet::default();
    let mut left: Vec<&Name> = spreads.iter().collect();
    while let Some(name) = left.pop() {
        if found.insert(&**name) {
            let declared = schema.fragment(name).iter();
            left.extend(declared.flat_map(|declared| &declared.item.spreads));
        }
    }
    found
}

/// `definition` から始まる操作かフラグメントの中の、変数 `name` の宣言のそれぞれを `found` に渡す。
pub fn declared(
    origin: &Origin,
    definition: u32,
    name: &str,
    mut found: impl FnMut(&Arc<Path>, &Tree, &VariableDefinition),
) {
    let mut read = |path: &Arc<Path>, tree: &Tree, start: u32| {
        for definition in &tree.document.definitions {
            let Definition::Operation(node) = definition else {
                continue;
            };
            if node.range.start != start {
                continue;
            }
            for variable in &node.variables {
                let written = variable.variable.name.map(|name| tree.text(name));
                if written == Some(name) {
                    found(path, tree, variable);
                }
            }
        }
    };
    let mut definitions = origin.tree.document.definitions.iter();
    match definitions.find(|known| known.range().start == definition) {
        Some(Definition::Operation(_)) => read(&origin.path.into(), origin.tree, definition),
        Some(Definition::Fragment(node)) => {
            let Some(fragment) = node.name.map(|name| origin.tree.text(name)) else {
                return;
            };
            let schema = origin.schema();
            // 操作はファイルの順なので、同じファイルは続けて並ぶ。
            let mut last: Option<(&Arc<Path>, Option<Arc<Tree>>)> = None;
            for operation in schema.operations() {
                if !reached(schema, &operation.item.spreads).contains(fragment) {
                    continue;
                }
                let (path, start) = (&operation.path, operation.item.range.start);
                if **path == *origin.path {
                    read(path, origin.tree, start);
                    continue;
                }
                if last.as_ref().is_none_or(|(known, _)| *known != path) {
                    last = Some((path, origin.sources.tree(path)));
                }
                if let Some((_, Some(tree))) = &last {
                    read(path, tree, start);
                }
            }
        }
        _ => {}
    }
}

/// 操作かフラグメント。ファイルと始まり。
type Scope<'a> = (&'a Path, u32);

/// 同じ名前の変数の書かれた所。
struct Uses<'a> {
    scopes: HashMap<Scope<'a>, Vec<(Place, bool)>>,
    unreadable: Vec<Arc<Path>>,
}

/// プロジェクトの、すべての変数 `name`。取り消されたら `None`。
fn uses<'a>(origin: &Origin<'a>, name: &str, cancelled: &AtomicBool) -> Option<Uses<'a>> {
    let schema = origin.schema();
    let files = origin.index.neighbors(origin.path);
    let files = files.filter(|(_, file)| !file.operations.is_empty() || !file.fragments.is_empty());
    let files: Vec<&'a Arc<Path>> = files.map(|(path, _)| path).collect();
    let read = files.par_iter().map(|path| {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let Some(source) = origin.sources.text(path) else {
            return Some((*path, None));
        };
        let mut found = Vec::new();
        if has_word(&source, name) {
            let Some(tree) = origin.sources.tree(path) else {
                return Some((*path, None));
            };
            walk(&tree, schema, |occurrence| {
                if let Symbol::Variable {
                    definition,
                    name: known,
                } = occurrence.symbol
                    && known == name
                {
                    found.push((definition, occurrence.range, occurrence.is_definition));
                }
            });
        }
        Some((*path, Some(found)))
    });
    let read: Option<Vec<_>> = read.collect();
    let mut uses = Uses {
        scopes: HashMap::default(),
        unreadable: Vec::new(),
    };
    for (path, found) in read? {
        let Some(found) = found else {
            uses.unreadable.push(path.clone());
            continue;
        };
        for (definition, range, is_definition) in found {
            let scope = uses.scopes.entry((&**path, definition)).or_default();
            let path = path.clone();
            scope.push((Place { path, range }, is_definition));
        }
    }
    Some(uses)
}

/// つながった操作とフラグメントの全体で、1 つのものとみなす変数。
pub struct Connected {
    /// 書かれた所と、宣言か。
    pub places: Vec<(Place, bool)>,
    pub unreadable: Vec<Arc<Path>>,
    /// 新しい名前の変数が、もう書かれている所。
    pub taken: Option<Place>,
}

/// `definition` の中の変数 `name` とつながるもの。取り消されたら `None`。
///
/// 同じフラグメントを使う操作でも、そのフラグメントがこの変数を使わなければ、つながらない。
///
/// `new` は、これから付ける名前。
pub fn connected(
    origin: &Origin,
    definition: u32,
    name: &str,
    new: Option<&str>,
    cancelled: &AtomicBool,
) -> Option<Connected> {
    let uses = uses(origin, name, cancelled)?;
    let (scopes, around) = spread(origin, definition, |scope| uses.scopes.contains_key(scope));
    let taken = match new {
        Some(new) => {
            let others = self::uses(origin, new, cancelled)?.scopes.into_iter();
            let others = others.filter(|(scope, _)| around.contains(scope));
            others.flat_map(|(_, places)| places).map(|it| it.0).min()
        }
        None => None,
    };
    let places = uses.scopes.into_iter();
    let places = places.filter(|(scope, _)| scopes.contains(scope));
    Some(Connected {
        places: places.flat_map(|(_, places)| places).collect(),
        unreadable: uses.unreadable,
        taken,
    })
}

/// 尋ねられたファイルの中で、`definition` の変数とつながる操作とフラグメントの始まり。`uses` は、同じ名前の
/// 変数を使うか。
pub(crate) fn near(origin: &Origin, definition: u32, uses: impl Fn(u32) -> bool) -> Vec<u32> {
    let is_here = |scope: &Scope| scope.0 == origin.path;
    let (scopes, _) = spread(origin, definition, |scope| is_here(scope) && uses(scope.1));
    let here = scopes.into_iter().filter(|scope| is_here(scope));
    here.map(|(_, start)| start).collect()
}

/// `definition` とつながる操作とフラグメントと、それに、つながった操作の使うすべてのフラグメントを加えたもの。
///
/// 新しい名前の変数は、いまの名前の変数を使わないフラグメントの中のものとも、ぶつかりうる。
fn spread<'a>(
    origin: &Origin<'a>,
    definition: u32,
    uses: impl Fn(&Scope<'a>) -> bool,
) -> (HashSet<Scope<'a>>, HashSet<Scope<'a>>) {
    let schema = origin.schema();
    let operations = schema.operations().iter().map(|operation| {
        let scope: Scope = (&operation.path, operation.item.range.start);
        let fragments = reached(schema, &operation.item.spreads).into_iter();
        let fragments = fragments.flat_map(|name| schema.fragment(name));
        let fragments = fragments.map(|declared| (&*declared.path, declared.item.range.start));
        (scope, fragments.collect::<Vec<Scope>>())
    });
    let mut operations: Vec<(Scope, Vec<Scope>)> = operations.collect();
    let mut scopes: HashSet<Scope> = HashSet::default();
    scopes.insert((origin.path, definition));
    let mut around = scopes.clone();
    loop {
        let before = operations.len();
        operations.retain(|(operation, fragments)| {
            let is_connected = |scope: &Scope| scopes.contains(scope);
            if !is_connected(operation) && !fragments.iter().any(is_connected) {
                return true;
            }
            scopes.insert(*operation);
            scopes.extend(fragments.iter().filter(|scope| uses(scope)));
            around.insert(*operation);
            around.extend(fragments);
            false
        });
        if operations.len() == before {
            return (scopes, around);
        }
    }
}
