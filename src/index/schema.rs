//! 1 つのプロジェクトの、すべてのファイルの宣言を重ねたもの。
//!
//! 同じ名前の宣言がいくつあっても、すべて残す。設定のないプロジェクトには、別々のスキーマや、書き出した
//! 写しが混ざることがある。どれが正しいかを決めつけず、どの宣言とも合わないときだけ、誤りと言える。

use std::path::Path;
use std::sync::{Arc, LazyLock};

use foldhash::HashMap;

use super::BUILTIN;
use super::summary::{
    DirectiveSummary, FieldSummary, FileSummary, FragmentSummary, InputSummary, Name,
    OperationSummary, Reference, SchemaSummary, TypeSummary, ValueSummary, summarize,
};
use crate::syntax::ast::{OperationKind, TypeKind};
use crate::syntax::{Language, Tree};

/// GraphQL に初めからある型とディレクティブの宣言。[`BUILTIN`] の中身。
///
/// [`META_SOURCE`] を続けて置く。別の中身にすると、[`BUILTIN`] から説明を読むときに位置がずれる。
pub const BUILTIN_SOURCE: &str = concat!(
    include_str!("builtin.graphql"),
    include_str!("meta.graphql")
);

/// どの型にも書かれないフィールド。
pub const META_SOURCE: &str = include_str!("meta.graphql");

static BUILTINS: LazyLock<Builtins> = LazyLock::new(|| {
    let file = summarize(&Tree::parse(BUILTIN_SOURCE, Language::GraphQl));
    let meta = BUILTIN_SOURCE.len() - META_SOURCE.len();
    let (types, meta): (Vec<_>, Vec<_>) = file
        .types
        .iter()
        .partition(|item| (item.range.start as usize) < meta);
    let path: Arc<Path> = Path::new(BUILTIN).into();
    let declared = |item: &Arc<TypeSummary>| {
        let entry = TypeEntry(vec![Declared {
            path: path.clone(),
            item: item.clone(),
        }]);
        (item.name.clone(), entry)
    };
    Builtins {
        types: types.into_iter().map(declared).collect(),
        directives: file
            .directives
            .iter()
            .map(|item| {
                let declared = Declared {
                    path: path.clone(),
                    item: item.clone(),
                };
                (item.name.clone(), vec![declared])
            })
            .collect(),
        meta: meta.into_iter().map(declared).collect(),
    }
});

struct Builtins {
    types: HashMap<Name, TypeEntry>,
    directives: HashMap<Name, Vec<Declared<DirectiveSummary>>>,
    /// `Any` と `Query` の、書かれないフィールド。
    meta: HashMap<Name, TypeEntry>,
}

/// GraphQL に初めからある型の名前か。プロジェクトに同じ名前の宣言があっても変わらない。
#[must_use]
pub fn is_builtin_type(name: &str) -> bool {
    BUILTINS.types.contains_key(name)
}

/// GraphQL に初めからあるディレクティブの名前か。
#[must_use]
pub fn is_builtin_directive(name: &str) -> bool {
    BUILTINS.directives.contains_key(name)
}

/// 宣言と、その書かれたファイル。
#[derive(Debug, PartialEq)]
pub struct Declared<T> {
    pub path: Arc<Path>,
    pub item: Arc<T>,
}

impl<T> Clone for Declared<T> {
    fn clone(&self) -> Self {
        Self {
            path: self.path.clone(),
            item: self.item.clone(),
        }
    }
}

/// 同じ名前の型の、定義と拡張のすべて。ファイルの順。空にはならない。
#[derive(Clone, Debug, PartialEq)]
pub struct TypeEntry(Vec<Declared<TypeSummary>>);

/// 型の一部と、その書かれたファイル。
pub type Part<'a, T> = (&'a Arc<Path>, &'a T);

impl TypeEntry {
    /// 定義と拡張。
    #[must_use]
    pub fn parts(&self) -> &[Declared<TypeSummary>] {
        &self.0
    }

    /// 拡張を除いた定義。
    pub fn definitions(&self) -> impl Iterator<Item = &Declared<TypeSummary>> {
        self.0.iter().filter(|part| !part.item.is_extension)
    }

    /// 拡張だけでなく、定義もあるか。
    #[must_use]
    pub fn is_defined(&self) -> bool {
        self.definitions().next().is_some()
    }

    /// 代表の 1 つ。拡張より定義を選ぶ。
    #[must_use]
    pub fn main(&self) -> &Declared<TypeSummary> {
        self.definitions().next().unwrap_or(&self.0[0])
    }

    #[must_use]
    pub fn name(&self) -> &Name {
        &self.0[0].item.name
    }

    #[must_use]
    pub fn kind(&self) -> TypeKind {
        self.main().item.kind
    }

    /// すべての宣言が、同じ種類か。
    #[must_use]
    pub fn has_one_kind(&self) -> bool {
        let kind = self.kind();
        self.0.iter().all(|part| part.item.kind == kind)
    }

    #[must_use]
    pub fn is_builtin(&self) -> bool {
        &*self.0[0].path == Path::new(BUILTIN)
    }

    /// 書かれたフィールド。同じ名前のものが重なることもある。
    pub fn fields(&self) -> impl Iterator<Item = Part<'_, FieldSummary>> {
        let parts = self.0.iter();
        parts.flat_map(|part| part.item.fields.iter().map(|field| (&part.path, field)))
    }

    /// input のフィールド。
    pub fn inputs(&self) -> impl Iterator<Item = Part<'_, InputSummary>> {
        let parts = self.0.iter();
        parts.flat_map(|part| part.item.inputs.iter().map(|input| (&part.path, input)))
    }

    /// enum の値。
    pub fn values(&self) -> impl Iterator<Item = Part<'_, ValueSummary>> {
        let parts = self.0.iter();
        parts.flat_map(|part| part.item.values.iter().map(|value| (&part.path, value)))
    }

    /// union の型。
    pub fn members(&self) -> impl Iterator<Item = Part<'_, Reference>> {
        let parts = self.0.iter();
        parts.flat_map(|part| part.item.members.iter().map(|name| (&part.path, name)))
    }

    /// 直接に実装するインターフェース。
    pub fn interfaces(&self) -> impl Iterator<Item = Part<'_, Reference>> {
        let parts = self.0.iter();
        parts.flat_map(|part| part.item.interfaces.iter().map(|name| (&part.path, name)))
    }

    /// 型そのものに付いたディレクティブか。
    #[must_use]
    pub fn has_directive(&self, name: &str) -> bool {
        let mut names = self.0.iter().flat_map(|part| &part.item.directives);
        names.any(|directive| **directive == *name)
    }
}

/// 重ねた宣言。
#[derive(Debug, Default)]
pub struct Schema {
    declared: Arc<Declarations>,
    fragments: HashMap<Name, Vec<Declared<FragmentSummary>>>,
    operations: Vec<Declared<OperationSummary>>,
    is_configured: bool,
    has_all_fragments: bool,
    has_all_uses: bool,
    /// クエリの側の、[`FileSummary::sizes`] の合計。
    count: usize,
}

/// スキーマの側の宣言。クエリを編集する間は、作り直さずに使い続ける。
#[derive(Debug, Default)]
pub(super) struct Declarations {
    types: HashMap<Name, TypeEntry>,
    directives: HashMap<Name, Vec<Declared<DirectiveSummary>>>,
    schemas: Vec<(Arc<Path>, SchemaSummary)>,
    implementers: HashMap<Name, Vec<Name>>,
    is_closed: bool,
    /// [`FileSummary::hides_inputs`] のファイル。
    hiding_inputs: Vec<Arc<Path>>,
    /// [`FileSummary::sizes`] の合計。
    count: usize,
}

fn declared<T>(path: &Arc<Path>, item: &Arc<T>) -> Declared<T> {
    Declared {
        path: path.clone(),
        item: item.clone(),
    }
}

impl Declarations {
    /// `files` は、宣言を見せる順。`has_all` は、読めなかったファイルがないか。
    pub fn build<'a>(
        files: impl Iterator<Item = (&'a Arc<Path>, &'a Arc<FileSummary>)>,
        has_all: bool,
        count: usize,
    ) -> Self {
        let mut found = Self {
            is_closed: has_all,
            count,
            ..Self::default()
        };
        let mut applied: Vec<&Name> = Vec::new();
        for (path, file) in files {
            for item in &file.types {
                let entry = found.types.entry(item.name.clone());
                let entry = entry.or_insert_with(|| TypeEntry(Vec::with_capacity(1)));
                for interface in &item.interfaces {
                    let known = found.implementers.entry(interface.name.clone());
                    let known = known.or_default();
                    // 前に書いてあれば、この型の、ほかの所にもある。少ない方から探す。
                    let is_known = if known.len() <= entry.0.len() {
                        known.contains(&item.name)
                    } else {
                        let is_same = |one: &Reference| one.name == interface.name;
                        let mut parts = entry.0.iter();
                        known.last() == Some(&item.name)
                            || parts.any(|part| part.item.interfaces.iter().any(is_same))
                    };
                    if !is_known {
                        known.push(item.name.clone());
                    }
                }
                entry.0.push(declared(path, item));
            }
            for item in &file.directives {
                let known = found.directives.entry(item.name.clone()).or_default();
                known.push(declared(path, item));
            }
            let schemas = file.schemas.iter();
            found
                .schemas
                .extend(schemas.map(|item| (path.clone(), item.clone())));
            applied.extend(&file.applied);
            found.is_closed &= !file.hides_declarations;
            if file.hides_inputs {
                found.hiding_inputs.push(path.clone());
            }
        }
        found.is_closed &= applied
            .into_iter()
            .all(|name| found.directives.contains_key(name) || is_builtin_directive(name));
        found
    }

    pub fn count(&self) -> usize {
        self.count
    }
}

impl Schema {
    /// `files` は、プロジェクトのすべてのファイル。ファイルの順。`is_whole` は、調べなかったファイルがないか。
    pub(super) fn build<'a>(
        declared_types: Arc<Declarations>,
        files: impl Iterator<Item = (&'a Arc<Path>, &'a Arc<FileSummary>)>,
        is_configured: bool,
        is_whole: bool,
        count: usize,
    ) -> Self {
        let mut schema = Self {
            declared: declared_types,
            is_configured,
            has_all_fragments: is_whole,
            has_all_uses: is_whole,
            count,
            ..Self::default()
        };
        for (path, file) in files {
            for item in &file.fragments {
                let known = schema.fragments.entry(item.name.clone()).or_default();
                known.push(declared(path, item));
            }
            let operations = file.operations.iter();
            schema
                .operations
                .extend(operations.map(|item| declared(path, item)));
            schema.has_all_fragments &= !file.is_broken;
            schema.has_all_uses &= !file.is_broken && !file.hides_uses;
        }
        schema
    }

    pub(super) fn count(&self) -> usize {
        self.count
    }

    pub(super) fn declarations(&self) -> &Arc<Declarations> {
        &self.declared
    }

    /// 知らない型やディレクティブを誤りと言えるほど、宣言が揃っているか。
    ///
    /// 宣言のないディレクティブがあれば、フレームワークがプログラムで足す型もあるかもしれない。読めなかった
    /// ファイルや、設定に書かれた URL などがあれば、そこに宣言があるかもしれない。
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.declared.is_closed
    }

    /// 知らないフラグメントを誤りと言えるほど、クエリの側のファイルが読めているか。
    #[must_use]
    pub fn has_all_fragments(&self) -> bool {
        self.has_all_fragments
    }

    /// ファイル `path` に、書かれていない引数と input のフィールドがあるかもしれないか。
    #[must_use]
    pub fn hides_inputs(&self, path: &Path) -> bool {
        self.declared.hiding_inputs.iter().any(|one| **one == *path)
    }

    /// 使われないフラグメントを言えるほど、クエリの側のファイルが読めているか。`${…}` の中でも、使うことがある。
    #[must_use]
    pub fn has_all_uses(&self) -> bool {
        self.has_all_uses
    }

    /// スキーマのファイルが、設定で決められているか。
    ///
    /// 設定のないプロジェクトには、関わりのないスキーマが混ざっていることがある。設定があっても、手元のスキーマを
    /// 指していなければ（URL だけなど）、近くのものを代わりに使うので偽。
    #[must_use]
    pub fn is_configured(&self) -> bool {
        self.is_configured
    }

    /// 型の宣言が 1 つもないか。スキーマのないプロジェクトでは、クエリを照合できない。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.declared.types.is_empty()
    }

    // 型。

    #[must_use]
    pub fn ty(&self, name: &str) -> Option<&TypeEntry> {
        self.declared
            .types
            .get(name)
            .or_else(|| BUILTINS.types.get(name))
    }

    /// 書かれた型と、初めからある型。順は決まらない。
    pub fn types(&self) -> impl Iterator<Item = &TypeEntry> {
        let builtins = BUILTINS.types.iter();
        let builtins = builtins.filter(|(name, _)| !self.declared.types.contains_key(*name));
        self.declared
            .types
            .values()
            .chain(builtins.map(|(_, entry)| entry))
    }

    /// 型 `owner` で選べる、名前が `name` のフィールド。書かれない `__typename` なども含む。
    #[must_use]
    pub fn field(&self, owner: &str, name: &str) -> Option<Part<'_, FieldSummary>> {
        self.fields_named(owner, name).next()
    }

    /// [`Self::field`] の、重なった宣言のすべて。
    pub fn fields_named<'s, 'n>(
        &'s self,
        owner: &str,
        name: &'n str,
    ) -> impl Iterator<Item = Part<'s, FieldSummary>> + use<'s, 'n> {
        let parts = self.selected(owner).flat_map(TypeEntry::parts);
        parts.flat_map(move |part| {
            let found = part.item.fields.named(name);
            found.map(|field| (&part.path, field))
        })
    }

    /// 型 `owner` で選べるフィールド。書かれない `__typename` なども含む。
    pub fn fields<'s>(
        &'s self,
        owner: &str,
    ) -> impl Iterator<Item = Part<'s, FieldSummary>> + use<'s> {
        self.selected(owner).flat_map(TypeEntry::fields)
    }

    /// 型 `owner` で選べるフィールドの書かれた型。
    fn selected<'s>(&'s self, owner: &str) -> impl Iterator<Item = &'s TypeEntry> + use<'s> {
        let entry = self.ty(owner).filter(|entry| entry.kind().is_composite());
        let meta = entry.and_then(|_| BUILTINS.meta.get("Any"));
        let is_query = self
            .root(OperationKind::Query)
            .is_some_and(|root| **root == *owner);
        let root = BUILTINS.meta.get("Query").filter(|_| is_query);
        entry.into_iter().chain(meta).chain(root)
    }

    /// input `owner` の、名前が `name` のフィールド。
    #[must_use]
    pub fn input(&self, owner: &str, name: &str) -> Option<Part<'_, InputSummary>> {
        let mut inputs = self.ty(owner)?.inputs();
        inputs.find(|(_, input)| *input.name == *name)
    }

    /// enum `owner` の、名前が `name` の値。
    #[must_use]
    pub fn value(&self, owner: &str, name: &str) -> Option<Part<'_, ValueSummary>> {
        let mut values = self.ty(owner)?.values();
        values.find(|(_, value)| *value.name == *name)
    }

    /// 操作のルートの型の名前。その操作ができなければ `None`。
    #[must_use]
    pub fn root(&self, kind: OperationKind) -> Option<&Name> {
        let mut roots = self
            .declared
            .schemas
            .iter()
            .flat_map(|(_, schema)| &schema.roots);
        if let Some((_, root)) = roots.find(|(known, _)| *known == kind) {
            return Some(&root.name);
        }
        // `schema` を書いたら、書いていない操作はできない。
        if self
            .declared
            .schemas
            .iter()
            .any(|(_, schema)| !schema.is_extension)
        {
            return None;
        }
        let entry = self.declared.types.get(kind.default_type())?;
        (entry.kind() == TypeKind::Object).then(|| entry.name())
    }

    /// `schema` の定義と拡張。
    #[must_use]
    pub fn schemas(&self) -> &[(Arc<Path>, SchemaSummary)] {
        &self.declared.schemas
    }

    /// インターフェース `name` を直接に実装する型の名前。
    #[must_use]
    pub fn implementers(&self, name: &str) -> &[Name] {
        self.declared
            .implementers
            .get(name)
            .map_or(&[], Vec::as_slice)
    }

    /// 型 `name` の値になりうる、type の名前。重ならない。
    #[must_use]
    pub fn possible_types(&self, name: &str) -> Vec<&Name> {
        let Some(entry) = self.ty(name) else {
            return Vec::new();
        };
        let mut found: Vec<&Name> = match entry.kind() {
            TypeKind::Object => vec![entry.name()],
            TypeKind::Union => entry.members().map(|(_, member)| &member.name).collect(),
            TypeKind::Interface => {
                let implementers = self.implementers(name).iter();
                implementers
                    .filter(|name| {
                        self.ty(name)
                            .is_some_and(|entry| entry.kind() == TypeKind::Object)
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        found.sort_unstable();
        found.dedup();
        found
    }

    // ディレクティブ。

    /// 名前が `name` のディレクティブの宣言。なければ空。
    #[must_use]
    pub fn directive(&self, name: &str) -> &[Declared<DirectiveSummary>] {
        let found = self.declared.directives.get(name);
        let found = found.or_else(|| BUILTINS.directives.get(name));
        found.map_or(&[], Vec::as_slice)
    }

    /// 書かれたものと、初めからあるもの。同じ名前のものは、初めの 1 つ。順は決まらない。
    pub fn directives(&self) -> impl Iterator<Item = &Declared<DirectiveSummary>> {
        let builtins = BUILTINS.directives.iter();
        let builtins = builtins.filter(|(name, _)| !self.declared.directives.contains_key(*name));
        let all = self
            .declared
            .directives
            .values()
            .chain(builtins.map(|(_, all)| all));
        all.filter_map(|all| all.first())
    }

    // クエリの側。

    /// 名前が `name` のフラグメント。なければ空。
    #[must_use]
    pub fn fragment(&self, name: &str) -> &[Declared<FragmentSummary>] {
        self.fragments.get(name).map_or(&[], Vec::as_slice)
    }

    /// 名前ごとのフラグメント。順は決まらない。
    pub fn fragments(&self) -> impl Iterator<Item = &[Declared<FragmentSummary>]> {
        self.fragments.values().map(Vec::as_slice)
    }

    /// 名前のないものも含む操作。ファイルの順。
    #[must_use]
    pub fn operations(&self) -> &[Declared<OperationSummary>] {
        &self.operations
    }
}
