//! 名前の変更。[`crate::references`] で見つけた、確かな所だけを変える。
//!
//! 変えると壊れるものは、理由を添えて断る。確かめられなかった所は、変えずに返し、利用者に知らせる。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use foldhash::{HashMap, HashSet};
use rayon::prelude::*;

use crate::declarations::{Origin, Place, declarations, declared, written};
use crate::diagnostics::{Renaming, Target, clash};
use crate::gate;
use crate::index::{
    BUILTIN, Index, Schema, is_builtin_directive, is_builtin_type, is_introspection,
};
use crate::locale::{Locale, localized};
use crate::references::{self, References, find, has_word, linked, with};
use crate::resolve::{ArgumentOwner, Occurrence, Symbol};
use crate::sources::Sources;
use crate::syntax::ast::{Definition, OperationKind};
use crate::text::TextRange;
use crate::variables::{self, Users};

/// 変えられない理由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// 取り消された。
    Cancelled,
    /// 初めからあるもの。
    Builtin(String),
    /// 指すものが分からない。
    Unclear(String),
    /// 宣言が見つからない。
    Undeclared(String),
    /// introspection の JSON にも宣言がある。書き出したものなので、変えられない。SDL だけを変えると食い違う。
    Exported(String, Place),
    /// 書き換えないファイル（[`Reach`]）に宣言がある。
    Outside(String, Place),
    /// `schema` の定義がなく、名前で操作のルートの型と決まる。
    DefaultRoot(String),
    /// 名前として正しくない。
    InvalidName(String),
    /// スキーマの名前は、`__` で始められない。
    ReservedName(String),
    /// enum の値にできない、`true`・`false`・`null`。
    ValueName(String),
    /// フラグメントの名前にできない `on`。
    FragmentName(String),
    /// もう使われている名前。分かれば、その場所。
    Taken(String, Option<Place>),
    /// 結果の中で、別のフィールドと同じ名前になる。
    Clash(String, Place),
}

impl Refusal {
    /// 利用者に見せる文。
    #[must_use]
    pub fn text(&self, locale: Locale) -> String {
        match self {
            Self::Cancelled => localized!(locale, "Cancelled", "取り消された"),
            Self::Builtin(name) => localized!(
                locale,
                "`{name}` is built into GraphQL and cannot be renamed",
                "`{name}` は GraphQL に初めからあるので変えられない"
            ),
            Self::Unclear(name) => localized!(
                locale,
                "`{name}` cannot be renamed because it is unclear what it refers to",
                "`{name}` の指すものが分からないので変えられない"
            ),
            Self::Undeclared(name) => localized!(
                locale,
                "`{name}` cannot be renamed because its declaration was not found",
                "`{name}` の宣言が見つからないので変えられない"
            ),
            Self::Exported(name, _) => localized!(
                locale,
                "`{name}` cannot be renamed because it is declared in an exported introspection result, which must be generated again",
                "`{name}` は書き出した introspection の JSON で宣言されているので変えられない。元のスキーマを変えて書き出し直す"
            ),
            Self::Outside(name, _) => localized!(
                locale,
                "`{name}` cannot be renamed because it is declared outside the workspace or in `node_modules`",
                "`{name}` は作業フォルダーの外か node_modules の中で宣言されているので変えられない"
            ),
            Self::DefaultRoot(name) => localized!(
                locale,
                "`{name}` is a root operation type by its name, because there is no `schema` definition",
                "`schema` の定義がないので、`{name}` は名前で操作のルートの型と決まる"
            ),
            Self::InvalidName(name) => localized!(
                locale,
                "`{name}` is not a valid GraphQL name",
                "`{name}` は GraphQL の名前として正しくない"
            ),
            Self::ReservedName(name) => localized!(
                locale,
                "`{name}` cannot be used because names starting with `__` are reserved",
                "`__` で始まる名前は予約されているので、`{name}` は使えない"
            ),
            Self::ValueName(name) => localized!(
                locale,
                "`{name}` cannot be the name of an enum value",
                "`{name}` は enum の値の名前にできない"
            ),
            Self::FragmentName(name) => localized!(
                locale,
                "`{name}` cannot be the name of a fragment",
                "`{name}` はフラグメントの名前にできない"
            ),
            Self::Taken(name, _) => {
                localized!(locale, "`{name}` already exists", "`{name}` はもうある")
            }
            Self::Clash(name, _) => localized!(
                locale,
                "The result already has another field named `{name}`",
                "結果の同じ所に、`{name}` という別のフィールドがある"
            ),
        }
    }

    /// 理由になった場所。
    #[must_use]
    pub fn place(&self) -> Option<&Place> {
        match self {
            Self::Taken(_, place) => place.as_ref(),
            Self::Clash(_, place) | Self::Exported(_, place) | Self::Outside(_, place) => {
                Some(place)
            }
            _ => None,
        }
    }
}

/// 変える所と、変えなかった所。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Rename {
    /// 新しい名前にする所。ファイルと位置の順。
    pub edits: Vec<Place>,
    /// `edits` のうち、別のプロジェクトのスキーマでは別のものも指していて、そちらと合わなくなるもの。
    pub shared: Vec<Place>,
    /// 同じ名前で、指すものの分からないもの。
    pub maybe: Vec<Place>,
    /// 書き換えないファイル（[`Reach`]）の中のもの。
    pub outside: Vec<Place>,
    /// 選択を書く文字列のうち、前の名前を含むもの。
    pub strings: Vec<Place>,
    /// 読めないか、大きすぎて、変える所か名前のぶつかりを確かめきれなかったファイル。
    pub unreadable: Vec<Arc<Path>>,
}

/// 書き換えてよいファイル。
///
/// 設定は、作業フォルダーの外や、依存パッケージの中のファイルも指せる。利用者の見ていない所なので、開いて
/// いなければ書き換えない。
struct Reach<'a> {
    sources: &'a dyn Sources,
    /// リンクをたどった、作業フォルダー。
    folders: Vec<PathBuf>,
}

impl<'a> Reach<'a> {
    fn new(origin: &Origin<'a>) -> Self {
        Self {
            sources: origin.sources,
            folders: origin.index.layout().folders().iter().map(real).collect(),
        }
    }

    fn has(&self, path: &Path) -> bool {
        // 作業フォルダーがなければ、1 つずつ開いたファイルしかない。
        if self.folders.is_empty() || self.sources.is_open(path) {
            return true;
        }
        let path = real(path);
        let mut inner = self.folders.iter().map(|folder| path.strip_prefix(folder));
        inner.any(|inner| inner.is_ok_and(|inner| !inner.iter().any(|name| name == "node_modules")))
    }

    /// 書き換えてよいファイルの中のものと、ほか。どちらも、ファイルと位置の順。
    fn split(&self, mut places: Vec<Place>) -> (Vec<Place>, Vec<Place>) {
        places.sort_unstable();
        let (mut inside, mut outside) = (Vec::new(), Vec::new());
        for file in places.chunk_by(|one, other| one.path == other.path) {
            let found = if self.has(&file[0].path) {
                &mut inside
            } else {
                &mut outside
            };
            found.extend_from_slice(file);
        }
        (inside, outside)
    }
}

/// リンクをたどった、実際の場所。ディスクになければ、そのまま。
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

/// `occurrence` の名前を変えられるか。新しい名前と、参照のある所は確かめない。
///
/// # Errors
///
/// 変えられないとき。
pub fn prepare(origin: &Origin, occurrence: Occurrence) -> Result<(), Refusal> {
    let symbol = occurrence.symbol;
    let schema = origin.schema();
    let name = symbol.name().to_owned();
    if is_builtin(symbol) {
        return Err(Refusal::Builtin(name));
    }
    let is_unclear = matches!(
        symbol,
        Symbol::Field { owner: None, .. }
            | Symbol::InputField { owner: None, .. }
            | Symbol::EnumValue { owner: None, .. }
            | Symbol::Argument {
                owner: ArgumentOwner::Field { owner: None, .. },
                ..
            }
    );
    if is_unclear || origin.is_apart(occurrence.range) {
        return Err(Refusal::Unclear(name));
    }
    let declared = declarations(occurrence, origin);
    // `extend` だけなら、定義はプロジェクトの外にある。
    let is_extended_only = matches!(symbol, Symbol::Type(name)
        if schema.ty(name).is_some_and(|entry| !entry.is_defined()));
    if declared.is_empty() || is_extended_only {
        return Err(Refusal::Undeclared(name));
    }
    if declared
        .iter()
        .any(|place| *place.path == *Path::new(BUILTIN))
    {
        return Err(Refusal::Builtin(name));
    }
    let targets = linked(origin, symbol).unwrap_or_default();
    let places = targets.iter().flat_map(|target| {
        let symbols = target.symbols().into_iter();
        symbols.flat_map(|symbol| written(symbol, target.schema))
    });
    let places: Vec<Place> = places.chain(declared).collect();
    let exported = places.iter().filter(|place| is_introspection(&place.path));
    if let Some(place) = exported.min() {
        return Err(Refusal::Exported(name, place.clone()));
    }
    let (_, outside) = Reach::new(origin).split(places);
    if let Some(place) = outside.into_iter().next() {
        return Err(Refusal::Outside(name, place));
    }
    let is_root = |schema: &Schema| {
        OperationKind::ALL.into_iter().any(|kind| {
            let root = schema.root(kind).is_some_and(|root| **root == *name);
            root && !has_root(schema, kind)
        })
    };
    if matches!(symbol, Symbol::Type(_)) && targets.iter().any(|target| is_root(target.schema)) {
        return Err(Refusal::DefaultRoot(name));
    }
    Ok(())
}

/// `schema` に、`kind` のルートの型が書かれているか。
fn has_root(schema: &Schema, kind: OperationKind) -> bool {
    let mut roots = schema.schemas().iter().flat_map(|(_, it)| &it.roots);
    roots.any(|(known, _)| *known == kind)
}

/// 初めからあるものか、`__` で始まる、書かれない名前か。
fn is_builtin(symbol: Symbol) -> bool {
    match symbol {
        Symbol::Type(name) => is_builtin_type(name) || name.starts_with("__"),
        Symbol::Directive(name) => is_builtin_directive(name) || name.starts_with("__"),
        Symbol::Field { owner, name }
        | Symbol::InputField { owner, name }
        | Symbol::EnumValue { owner, name } => {
            owner.is_some_and(is_builtin_type) || name.starts_with("__")
        }
        Symbol::Argument { owner, name } => {
            let owner = match owner {
                ArgumentOwner::Field { owner, field } => {
                    owner.is_some_and(is_builtin_type) || field.starts_with("__")
                }
                ArgumentOwner::Directive(directive) => is_builtin_directive(directive),
            };
            owner || name.starts_with("__")
        }
        // スキーマの名前ではないので、`__` で始めてもよい。
        Symbol::Fragment(_) | Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => {
            false
        }
    }
}

/// `new` が、`symbol` の名前として正しいか。
fn check_name(symbol: Symbol, new: &str) -> Result<(), Refusal> {
    let mut bytes = new.bytes();
    let is_start = |byte: u8| byte.is_ascii_alphabetic() || byte == b'_';
    let is_name = bytes.next().is_some_and(is_start)
        && bytes.all(|byte| is_start(byte) || byte.is_ascii_digit());
    if !is_name {
        return Err(Refusal::InvalidName(new.to_owned()));
    }
    match symbol {
        Symbol::Fragment(_) if new == "on" => Err(Refusal::FragmentName(new.to_owned())),
        Symbol::Fragment(_) | Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => {
            Ok(())
        }
        _ if new.starts_with("__") => Err(Refusal::ReservedName(new.to_owned())),
        Symbol::EnumValue { .. } if ["true", "false", "null"].contains(&new) => {
            Err(Refusal::ValueName(new.to_owned()))
        }
        _ => Ok(()),
    }
}

/// `new` が、`symbol` と同じ所でもう使われていないか。変数と結果の中の名前は、ここでは確かめない。
fn check_free(origin: &Origin, symbol: Symbol, new: &str) -> Result<(), Refusal> {
    if matches!(symbol, Symbol::Operation(_)) {
        let mut definitions = origin.tree.document.definitions.iter();
        let known = definitions.find_map(|definition| match definition {
            Definition::Operation(node) => node.name.filter(|name| origin.tree.text(*name) == new),
            _ => None,
        });
        return known.map_or(Ok(()), |known| {
            let path = origin.path.into();
            let range = known.range;
            Err(Refusal::Taken(new.to_owned(), Some(Place { path, range })))
        });
    }
    let targets = linked(origin, symbol).unwrap_or_default();
    targets
        .iter()
        .try_for_each(|target| check_free_in(target, new))
}

/// [`check_free`] のうち、1 つのスキーマの中のもの。
fn check_free_in(target: &references::Target, new: &str) -> Result<(), Refusal> {
    let (schema, symbol) = (target.schema, target.symbol);
    let taken = |place| Err(Refusal::Taken(new.to_owned(), place));
    let same: Vec<Symbol> = match symbol {
        Symbol::Type(_) => {
            if schema.ty(new).is_some() {
                let mut places = declared(Symbol::Type(new), schema).into_iter();
                return taken(places.find(|place| *place.path != *Path::new(BUILTIN)));
            }
            // 宣言のないまま `schema` に書かれた、ルートの型になってしまう。
            for (path, written) in schema.schemas() {
                let mut roots = written.roots.iter();
                if let Some((_, root)) = roots.find(|(_, root)| *root.name == *new) {
                    let (path, range) = (path.clone(), root.range);
                    return taken(Some(Place { path, range }));
                }
            }
            // ルートの型でなかったものが、名前でルートの型になる。
            let is_defined = schema.schemas().iter().any(|(_, it)| !it.is_extension);
            let mut kinds = OperationKind::ALL.into_iter();
            let is_root =
                |kind: OperationKind| kind.default_type() == new && !has_root(schema, kind);
            if !is_defined && kinds.any(is_root) {
                return Err(Refusal::DefaultRoot(new.to_owned()));
            }
            Vec::new()
        }
        Symbol::Directive(_) => {
            if let Some(known) = schema.directive(new).first() {
                let range = known.item.name_range;
                let path = known.path.clone();
                let is_written = *path != *Path::new(BUILTIN);
                return taken(is_written.then_some(Place { path, range }));
            }
            Vec::new()
        }
        Symbol::Fragment(_) => vec![Symbol::Fragment(new)],
        Symbol::Argument {
            owner: ArgumentOwner::Directive(_),
            ..
        } => vec![with(symbol, None, new)],
        _ => {
            let owners = target.owners.iter();
            owners.map(|owner| with(symbol, Some(owner), new)).collect()
        }
    };
    match same
        .into_iter()
        .find_map(|it| declared(it, schema).into_iter().next())
    {
        Some(place) => taken(Some(place)),
        None => Ok(()),
    }
}

/// `occurrence` の名前を `new` に変える編集。
///
/// # Errors
///
/// 変えられないとき。
pub fn rename(
    origin: &Origin,
    occurrence: Occurrence,
    new: &str,
    cancelled: &AtomicBool,
) -> Result<Rename, Refusal> {
    let symbol = occurrence.symbol;
    prepare(origin, occurrence)?;
    check_name(symbol, new)?;
    if symbol.name() == new {
        return Ok(Rename::default());
    }
    check_free(origin, symbol, new)?;
    let found = if let Symbol::Variable { definition, name } = symbol {
        let connected = variables::connected(origin, definition, name, Some(new), cancelled);
        let connected = connected.ok_or(Refusal::Cancelled)?;
        if connected.taken.is_some() {
            return Err(Refusal::Taken(new.to_owned(), connected.taken));
        }
        let mut found = References {
            unreadable: connected.unreadable,
            ..References::default()
        };
        for (place, is_definition) in connected.places {
            found.add(place, is_definition);
        }
        found
    } else {
        find(origin, occurrence, cancelled).ok_or(Refusal::Cancelled)?
    };
    let References {
        declarations,
        references,
        shared,
        maybe,
        strings,
        mut unreadable,
    } = found;
    let reach = Reach::new(origin);
    let (mut edits, outside) = reach.split(declarations);
    if let Some(place) = outside.into_iter().next() {
        return Err(Refusal::Outside(symbol.name().to_owned(), place));
    }
    let (mut references, outside) = reach.split(references);
    edits.append(&mut references);
    edits.sort_unstable();
    if matches!(symbol, Symbol::Field { .. } | Symbol::Alias(_)) {
        unreadable.extend(check_responses(origin, &edits, new, cancelled)?);
        unreadable.sort_unstable();
        unreadable.dedup();
    }
    Ok(Rename {
        edits,
        shared: reach.split(shared).0,
        maybe,
        outside,
        strings,
        unreadable,
    })
}

/// `edits` の名前を変えても、結果の中の名前がぶつからないか。確かめきれなかったファイルを返す。
fn check_responses(
    origin: &Origin,
    edits: &[Place],
    new: &str,
    cancelled: &AtomicBool,
) -> Result<BTreeSet<Arc<Path>>, Refusal> {
    let mut places: HashMap<&Path, HashSet<TextRange>> = HashMap::default();
    for edit in edits {
        places.entry(&edit.path).or_default().insert(edit.range);
    }
    let files = merged_files(origin.index, &places);
    // 新しい名前がどこにもなければ、ぶつからない。フラグメントは、これらのほかのファイルにもある。
    let mut queries = origin.index.files().filter(|(_, file)| file.queries());
    let is_known = |path: &Path| {
        let source = origin.sources.text(path);
        source.is_some_and(|source| has_word(&source, new))
    };
    if files.is_empty() || !queries.any(|(path, _)| is_known(path)) {
        return Ok(BTreeSet::new());
    }
    let unread: Mutex<BTreeSet<Arc<Path>>> = Mutex::default();
    let renaming = Renaming {
        places: &places,
        new,
    };
    let clash = files.par_iter().find_map_first(|path| {
        if cancelled.load(Ordering::Relaxed) {
            return Some(Refusal::Cancelled);
        }
        let size = origin.sources.text(path).map(|text| text.len() as u64);
        let _pass = size.map(gate::reserve);
        let Some(tree) = size.and_then(|_| origin.sources.tree(path)) else {
            let unread = unread.lock();
            let mut unread = unread.unwrap_or_else(PoisonError::into_inner);
            unread.insert((*path).into());
            return None;
        };
        let target = Target {
            path,
            tree: &tree,
            index: origin.index,
            sources: origin.sources,
        };
        let place = clash(target, renaming, &unread, cancelled)?;
        Some(Refusal::Clash(new.to_owned(), place))
    });
    let unread = unread.into_inner().unwrap_or_else(PoisonError::into_inner);
    clash.map_or(Ok(unread), Err)
}

/// `places` の選択と合わさりうる選択の書かれたファイル。そのフラグメントを、間接に使うものも含む。
fn merged_files<'a>(
    index: &'a Index,
    places: &HashMap<&'a Path, HashSet<TextRange>>,
) -> Vec<&'a Path> {
    let has_queries = |path: &Path| index.file(path).is_some_and(|file| file.queries());
    let edited = places.keys().copied().filter(|path| has_queries(path));
    let mut files: BTreeSet<&Path> = edited.clone().collect();
    let mut schemas: Vec<&Schema> = Vec::new();
    for view in edited.flat_map(|path| index.schemas(path)) {
        if !schemas
            .iter()
            .any(|known| std::ptr::eq(*known, &**view.schema))
        {
            schemas.push(view.schema);
        }
    }
    for schema in schemas {
        let fragments = schema.fragments().flatten();
        let edited = fragments.filter(|one| places.contains_key(&*one.path));
        let users = Users::of(schema);
        let reaching = users.reaching(edited.map(|one| &*one.item.name));
        let fragments = schema.fragments().flatten();
        let fragments = fragments.filter(|one| reaching.contains(&*one.item.name));
        files.extend(fragments.map(|one| &*one.path));
        let operations = schema.operations().iter().filter(|one| {
            let mut spreads = one.item.spreads.iter();
            spreads.any(|name| reaching.contains(&**name))
        });
        files.extend(operations.map(|one| &*one.path));
    }
    files.into_iter().collect()
}
