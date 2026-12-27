//! 作業フォルダーのファイルの宣言。構文木も機能も知らない。
//!
//! プロジェクトは、同じスキーマを使うファイルの集まり。設定があれば設定ごとに、なければ作業フォルダーごとに
//! 1 つ作る（[`Layout`]）。

mod layout;
mod matcher;
mod schema;
mod summary;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use foldhash::{HashMap, HashSet};
use layout::Membership;
pub use layout::{Layout, Role, Watched};
use rayon::prelude::*;
use schema::Declarations;
pub use schema::{
    BUILTIN_SOURCE, Declared, META_SOURCE, Part, Schema, TypeEntry, is_builtin_directive,
    is_builtin_type,
};
pub use summary::{
    DirectiveSummary, FieldSummary, Fields, FileSummary, FragmentSummary, InputSummary, Name,
    OperationSummary, Reference, SchemaSummary, TypeRef, TypeSummary, TypeView, ValueSummary,
    Wrapper, summarize, type_ref, unwrapped,
};

use crate::config::Config;
use crate::config::glob::Pattern;
use crate::folders::Folders;

/// 初めからある宣言のファイルの名前。NUL はパスに書けないので、どのファイルとも重ならない。
pub const BUILTIN: &str = "\0builtin.graphql";

/// すべてのプロジェクトのスキーマに入れる、宣言とクエリの数の上限。共有するものは 1 度だけ数える。
///
/// 1 つで 100 バイトほど使う。5000 の型のあるスキーマを、500 のアプリが少しずつ変えて使っても、当たらない。
const MAX_ENTRIES: usize = 3_000_000;

/// プロジェクトと、そのファイルの組の数の上限。1 つで 8 バイト。
///
/// 3 万のファイルを、300 のプロジェクトがどれも使っても、当たらない。
const MAX_LINKS: usize = 10_000_000;

/// 設定の指すスキーマが揃っているかを確かめる、照合の手間（[`Pattern::weight`]）の上限。
const MAX_STEPS: usize = 10_000_000;

/// 近くのスキーマを探すときに見るファイルの数の、プロジェクトをまたいだ合計の上限。編集のたびに探すので、
/// 要求を待たせないように決めた。500 のプロジェクトが、宣言のあるファイルを 4000 ずつ見られる。
const MAX_NEARBY: usize = 2_000_000;

/// introspection の結果の JSON か。索引に入れる JSON は、ほかにない。
#[must_use]
pub fn is_introspection(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "json")
}

/// 1 つのファイルから見た、プロジェクトの 1 つ。
#[derive(Clone, Copy, Debug)]
pub struct View<'a> {
    pub schema: &'a Arc<Schema>,
    /// ファイルに書かれた型が、`schema` に入っているか。
    pub declares: bool,
}

/// 索引。写しは安い。
#[derive(Clone, Debug)]
pub struct Index {
    layout: Arc<Layout>,
    files: BTreeMap<Arc<Path>, File>,
    /// [`Layout`] の番号の順。
    projects: Vec<Known>,
    /// プロジェクトとファイルの組の数。[`MAX_LINKS`] を超えれば、どのプロジェクトも揃っていないものとする。
    links: usize,
    has_reported: bool,
}

#[derive(Clone, Debug)]
struct File {
    summary: Arc<FileSummary>,
    membership: Arc<Membership>,
    /// [`FileSummary::sizes`]。
    declared: u32,
    queries: u32,
}

impl File {
    /// 割り当ては、後で決める。
    fn new(summary: FileSummary) -> Self {
        let (declared, queries) = summary.sizes();
        let small = |size| u32::try_from(size).unwrap_or(u32::MAX);
        let (declared, queries) = (small(declared), small(queries));
        Self {
            summary: Arc::new(summary),
            membership: Arc::default(),
            declared,
            queries,
        }
    }
}

/// プロジェクトのファイル。[`Index::files`] の中の番号の順。
#[derive(Clone, Default)]
struct Members {
    all: Rc<Vec<usize>>,
    /// スキーマに、宣言を入れるもの。
    declaring: Rc<Vec<usize>>,
}

/// [`Index::has_all`] で確かめたこと。
#[derive(Default)]
struct Checked<'a> {
    /// 宣言を入れるファイルの組の番号。
    groups: HashMap<&'a [usize], usize>,
    /// 組の番号とパターンごとの、当たるファイルがあるか。
    known: HashMap<(usize, &'a Pattern), bool>,
    steps: usize,
}

fn summaries<'a>(
    files: &'a [(&'a Arc<Path>, &'a File)],
    members: &'a [usize],
) -> impl Iterator<Item = (&'a Arc<Path>, &'a Arc<FileSummary>)> {
    let files = members.iter().map(|at| files[*at]);
    files.map(|(path, file)| (path, &file.summary))
}

/// `left` から `size` を引く。足りなければ、引かずに偽。
fn take(left: &mut usize, size: usize) -> bool {
    let rest = left.checked_sub(size);
    *left = rest.unwrap_or(*left);
    rest.is_some()
}

/// `links` に `membership` を加える。[`MAX_LINKS`] を超えるなら、読む側のプロジェクトだけを残す。
fn count_links(links: &mut usize, membership: &mut Arc<Membership>) {
    *links += membership.schemas.len() + membership.documents.len();
    if *links > MAX_LINKS {
        let kept = Arc::make_mut(membership);
        kept.schemas = kept
            .schemas
            .iter()
            .copied()
            .filter(|at| *at == kept.home)
            .collect();
        kept.documents = Box::default();
    }
}

#[derive(Clone, Debug, Default)]
struct Known {
    schema: Arc<Schema>,
    /// 設定の指すスキーマが、すべて読めているか。
    has_all: bool,
    /// 設定が手元のスキーマを指していないとき（URL だけなど）に、代わりに使う近くのファイル。
    /// 指していれば `None`。パスの順。
    substitutes: Option<Arc<[Arc<Path>]>>,
    /// 多すぎて、[`MAX_ENTRIES`] に入らなかったか。`schema` は空になる。
    is_cut: bool,
}

/// 作り直すもの。後のものは、前のものを含む。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stale {
    Nothing,
    /// フラグメントと操作だけ。
    Documents,
    Declarations,
    /// ファイルが増えたか減った。設定の指すスキーマが揃っているかも変わりうる。
    Files,
}

impl Default for Index {
    fn default() -> Self {
        Self::new(Folders::default(), Vec::new())
    }
}

impl Index {
    /// 設定のないプロジェクトの索引。
    #[must_use]
    pub fn new(folders: Folders, files: Vec<(PathBuf, FileSummary)>) -> Self {
        Self::arranged(Layout::new(folders, Vec::new()), files)
    }

    #[must_use]
    pub fn arranged(layout: Layout, files: Vec<(PathBuf, FileSummary)>) -> Self {
        let files = files.into_iter();
        let files = files.map(|(path, summary)| (path.into(), File::new(summary)));
        let mut index = Self {
            layout: Arc::default(),
            files: files.collect(),
            projects: Vec::new(),
            links: 0,
            has_reported: false,
        };
        index.arrange(layout);
        index
    }

    #[must_use]
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    fn membership(&self, path: &Path) -> Arc<Membership> {
        match self.files.get(path) {
            Some(file) => file.membership.clone(),
            None => Arc::new(self.layout.membership(path)),
        }
    }

    /// 割り当てからやり直す。
    fn arrange(&mut self, layout: Layout) {
        self.projects = vec![Known::default(); layout.count()];
        self.links = 0;
        self.has_reported = false;
        let mut files: Vec<(&Arc<Path>, &mut File)> = self.files.iter_mut().collect();
        // すべてを一度に割り当てると、上限を確かめる前に、メモリを使い切ることがある。
        for files in files.chunks_mut(1024) {
            files.par_iter_mut().for_each(|(path, file)| {
                file.membership = Arc::new(layout.membership(path));
            });
            for (_, file) in files {
                count_links(&mut self.links, &mut file.membership);
            }
        }
        self.layout = Arc::new(layout);
        for (project, found) in self.substitutes().into_iter().enumerate() {
            self.projects[project].substitutes = found;
        }
        self.rebuild(&mut vec![Stale::Files; self.projects.len()]);
    }

    /// `stale` の示すプロジェクトを作り直す。番号の順。
    ///
    /// 同じファイルの組を使うプロジェクトは、宣言もスキーマも共有する。
    fn rebuild(&mut self, stale: &mut [Stale]) {
        for (known, stale) in self.projects.iter().zip(&mut *stale) {
            // 前に入らなかったものは、宣言も作っていない。
            if known.is_cut && *stale != Stale::Nothing {
                *stale = Stale::Files;
            }
        }
        let files: Vec<(&Arc<Path>, &File)> = self.files.iter().collect();
        let members = self.members(&files, stale);
        // 1 つだけなら、共有する相手を探さない。
        let is_alone = stale.iter().filter(|one| **one != Stale::Nothing).count() == 1;
        let mut left = MAX_ENTRIES.saturating_sub(self.kept(stale));
        let mut checked = Checked::default();
        let mut declared: HashMap<(&[usize], bool), Arc<Declarations>> = HashMap::default();
        let mut schemas: HashMap<(&[usize], *const Declarations, bool, bool), Arc<Schema>> =
            HashMap::default();
        let mut projects = self.projects.clone();
        for (project, stale) in stale.iter().enumerate() {
            if *stale == Stale::Nothing {
                continue;
            }
            let known = &mut projects[project];
            let Members { all, declaring } = &members[project];
            let is_whole = self.links <= MAX_LINKS && self.layout.is_whole(project);
            if *stale == Stale::Files {
                known.has_all = is_whole && self.has_all(project, declaring, &files, &mut checked);
            }
            let has_all = known.has_all && known.substitutes.is_none();
            let key = (&***declaring, has_all);
            let declarations = if *stale == Stale::Documents {
                Some(known.schema.declarations().clone())
            } else if !is_alone && let Some(shared) = declared.get(&key) {
                Some(shared.clone())
            } else {
                let sizes = declaring.iter().map(|at| files[*at].1.declared as usize);
                let size = sizes.sum();
                take(&mut left, size).then(|| {
                    // 書いた SDL を、書き出した JSON より先に見せる。
                    let files = summaries(&files, declaring);
                    let (json, written): (Vec<_>, Vec<_>) =
                        files.partition(|(path, _)| is_introspection(path));
                    let files = written.into_iter().chain(json);
                    let built = Arc::new(Declarations::build(files, has_all, size));
                    if !is_alone {
                        declared.insert(key, built.clone());
                    }
                    built
                })
            };
            let is_configured =
                self.layout.project(project).is_some() && known.substitutes.is_none();
            let schema = declarations.and_then(|declarations| {
                let key = (&***all, Arc::as_ptr(&declarations), is_configured, is_whole);
                if !is_alone && let Some(shared) = schemas.get(&key) {
                    return Some(shared.clone());
                }
                let sizes = all.iter().map(|at| files[*at].1.queries as usize);
                let size = sizes.sum();
                take(&mut left, size).then(|| {
                    let files = summaries(&files, all);
                    let built = Schema::build(declarations, files, is_configured, is_whole, size);
                    let built = Arc::new(built);
                    if !is_alone {
                        schemas.insert(key, built.clone());
                    }
                    built
                })
            });
            known.is_cut = schema.is_none();
            // 何も入っていないスキーマは、揃っていないものになる。
            known.schema = schema.unwrap_or_default();
        }
        let is_unchecked = checked.steps > MAX_STEPS;
        self.projects = projects;
        self.report(is_unchecked);
    }

    /// 上限に当たっていれば、1 度だけ記録に残す。
    fn report(&mut self, is_unchecked: bool) {
        let is_cut = is_unchecked
            || self.links > MAX_LINKS
            || self.projects.iter().any(|known| known.is_cut);
        if is_cut && !self.has_reported {
            self.has_reported = true;
            eprintln!("some schemas are incomplete: the projects share too many files or types");
        }
    }

    /// `stale` の示すプロジェクトのほかが使い続ける、宣言とクエリの数。
    fn kept(&self, stale: &[Stale]) -> usize {
        let (mut declared, mut schemas) = (HashSet::default(), HashSet::default());
        let mut count = 0;
        for (known, stale) in self.projects.iter().zip(stale) {
            let declarations = known.schema.declarations();
            if *stale < Stale::Declarations && declared.insert(Arc::as_ptr(declarations)) {
                count += declarations.count();
            }
            if *stale == Stale::Nothing && schemas.insert(Arc::as_ptr(&known.schema)) {
                count += known.schema.count();
            }
        }
        count
    }

    /// `stale` の示すプロジェクトごとの、`files` の中の番号。
    fn members(&self, files: &[(&Arc<Path>, &File)], stale: &[Stale]) -> Vec<Members> {
        let mut members = vec![Members::default(); stale.len()];
        for (at, (_, file)) in files.iter().enumerate() {
            for project in file.membership.projects() {
                let all = &mut members[project].all;
                if stale[project] != Stale::Nothing && all.last() != Some(&at) {
                    Rc::make_mut(all).push(at);
                }
            }
            for project in &file.membership.schemas {
                if stale[*project] > Stale::Documents {
                    Rc::make_mut(&mut members[*project].declaring).push(at);
                }
            }
        }
        // 多くのプロジェクトが、同じ代わりのスキーマを使う。
        let mut resolved: HashMap<*const [Arc<Path>], Rc<Vec<usize>>> = HashMap::default();
        for (project, members) in members.iter_mut().enumerate() {
            let Some(substitutes) = &self.projects[project].substitutes else {
                continue;
            };
            if stale[project] == Stale::Nothing || substitutes.is_empty() {
                continue;
            }
            let found = resolved.entry(Arc::as_ptr(substitutes)).or_insert_with(|| {
                let at = |path: &Arc<Path>| files.binary_search_by(|(known, _)| (*known).cmp(path));
                let found = substitutes.iter().filter_map(|path| at(path).ok());
                Rc::new(found.collect())
            });
            for known in [&mut members.all, &mut members.declaring] {
                if known.is_empty() {
                    *known = found.clone();
                } else {
                    let known = Rc::make_mut(known);
                    known.extend(&**found);
                    known.sort_unstable();
                    known.dedup();
                }
            }
        }
        members
    }

    fn is_substitute(&self, project: usize, path: &Path) -> bool {
        let substitutes = self.projects[project].substitutes.as_ref();
        substitutes.is_some_and(|files| files.binary_search_by(|known| (**known).cmp(path)).is_ok())
    }

    /// `membership` のファイル `path` を使うプロジェクト。番号の順。
    fn projects_of(&self, path: &Path, membership: &Membership) -> Vec<usize> {
        let substituting = (0..self.projects.len()).filter(|at| self.is_substitute(*at, path));
        let mut found: Vec<usize> = membership.projects().chain(substituting).collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// プロジェクトごとの、[`Known::substitutes`]。
    ///
    /// 型の定義のある、いちばん近い所までのファイル。遠くのスキーマは、近くにないときだけ使う。
    fn substitutes(&self) -> Vec<Option<Arc<[Arc<Path>]>>> {
        let mut has_own = vec![false; self.projects.len()];
        for file in self.files.values() {
            // 中身の分からないものだけなら、ないのと同じ。
            if !file.summary.is_broken || file.summary.declares() {
                let schemas = file.membership.schemas.iter();
                schemas.for_each(|project| has_own[*project] = true);
            }
        }
        let is_missing =
            |project: usize| self.layout.project(project).is_some() && !has_own[project];
        if !(0..self.projects.len()).any(is_missing) {
            return vec![None; self.projects.len()];
        }
        // 近さの同じファイルごとの、宣言のあるもの。
        let files: Vec<(&Arc<Path>, &File)> = self.files.iter().collect();
        let mut near: HashMap<usize, Vec<usize>> = HashMap::default();
        // 文書を名指ししていれば、その中の宣言も使うので、同じ所のプロジェクトとも答えが違う。
        let mut has_documents = vec![false; self.projects.len()];
        for (at, (_, file)) in files.iter().enumerate() {
            if let Some(closest) = file.membership.closest.filter(|_| file.summary.declares()) {
                near.entry(closest).or_default().push(at);
                let documents = file.membership.documents.iter();
                documents.for_each(|project| has_documents[*project] = true);
            }
        }
        let mut unseen = MAX_NEARBY;
        // 相手が渡したものは、近さによらず使う。
        let at = |path: &PathBuf| files.binary_search_by(|(known, _)| (***known).cmp(path));
        let given = self.layout.given().iter();
        let given: Vec<usize> = given.filter_map(|path| at(path).ok()).collect();
        let mut find = |project: usize| {
            let mut found = given.clone();
            let is_free = self.layout.free(project);
            for directory in self.layout.around(project) {
                let near = near.get(&directory).map_or(&[][..], Vec::as_slice);
                if !take(&mut unseen, near.len()) {
                    return None;
                }
                let near = near
                    .iter()
                    .copied()
                    .filter(|at| is_free(&files[*at].1.membership));
                let before = found.len();
                found.extend(near);
                // 手元で足しただけの `extend` があっても、元のスキーマを探す。
                let is_defining = |at: &usize| {
                    let mut types = files[*at].1.summary.types.iter();
                    types.any(|ty| !ty.is_extension)
                };
                if found[before..].iter().any(is_defining) {
                    break;
                }
            }
            found.sort_unstable();
            found.dedup();
            Some(found)
        };
        // 同じ設定のプロジェクトは、同じものを使うことが多い。
        let mut shared: HashMap<Vec<usize>, Arc<[Arc<Path>]>> = HashMap::default();
        let mut left = MAX_LINKS;
        // 多すぎれば、使わない。設定の指すスキーマがないので、もともと揃っていないものとする。
        let mut choose = |project: usize| {
            let Some(found) = find(project) else {
                return Arc::default();
            };
            if let Some(known) = shared.get(&found) {
                return known.clone();
            }
            if !take(&mut left, found.len()) {
                return Arc::default();
            }
            let paths = found.iter().map(|at| files[*at].0.clone()).collect();
            shared.entry(found).or_insert(paths).clone()
        };
        let mut chosen: HashMap<(&Path, &Path), Arc<[Arc<Path>]>> = HashMap::default();
        let projects = 0..self.projects.len();
        projects
            .map(|project| {
                if !is_missing(project) {
                    return None;
                }
                if has_documents[project] {
                    return Some(choose(project));
                }
                let known = chosen.entry(self.layout.place(project));
                Some(known.or_insert_with(|| choose(project)).clone())
            })
            .collect()
    }

    /// 設定の指すスキーマが、すべて読めているか。`declaring` は、宣言を入れるファイルの、`files` の中の番号。
    ///
    /// パターンのどれかに当たるファイルが 1 つもなければ、書き誤りか、ここでは分からない在りか。設定のない
    /// プロジェクトでは、相手が渡したスキーマがあるかを確かめる。
    fn has_all<'a>(
        &'a self,
        project: usize,
        declaring: &'a [usize],
        files: &[(&Arc<Path>, &File)],
        checked: &mut Checked<'a>,
    ) -> bool {
        let Some(config) = self.layout.project(project) else {
            let mut given = self.layout.given().iter();
            return given.all(|path| self.files.contains_key(path.as_path()));
        };
        let next = checked.groups.len();
        let group = *checked.groups.entry(declaring).or_insert(next);
        let schema = &config.schema;
        schema.is_certain()
            && schema.literals().all(|path| self.files.contains_key(path))
            && schema.globs().iter().all(|glob| {
                let is_named = checked.known.entry((group, glob));
                *is_named.or_insert_with(|| {
                    // パスの順なので、始まりのディレクトリの中のものは続いている。
                    let base = glob.base();
                    let start = declaring.partition_point(|at| **files[*at].0 < *base);
                    let paths = declaring[start..].iter().map(|at| files[*at].0);
                    let mut paths = paths.take_while(|path| path.starts_with(base));
                    paths.any(|path| {
                        checked.steps += glob.weight();
                        checked.steps <= MAX_STEPS && glob.names(path)
                    })
                })
            })
    }

    /// `path` から見える宣言。
    #[must_use]
    pub fn schema(&self, path: &Path) -> &Arc<Schema> {
        &self.projects[self.membership(path).home].schema
    }

    /// `path` を使うすべてのプロジェクトのスキーマ。初めのものは [`Self::schema`]。
    #[must_use]
    pub fn schemas(&self, path: &Path) -> Vec<View<'_>> {
        let own = self.membership(path);
        let others = self.projects_of(path, &own).into_iter();
        let projects = [own.home].into_iter().chain(others);
        let views = projects.map(|project| View {
            schema: &self.projects[project].schema,
            declares: !self.projects[project].is_cut
                && (own.schemas.binary_search(&project).is_ok()
                    || self.is_substitute(project, path)),
        });
        // 共有しているものは、1 度だけ見ればよい。
        let mut known = HashSet::default();
        let views = views.filter(|view| known.insert((Arc::as_ptr(view.schema), view.declares)));
        views.collect()
    }

    /// `path` を使うプロジェクトのどれかが、上限を超えたために、一部しか読めていないか。
    #[must_use]
    pub fn is_partial(&self, path: &Path) -> bool {
        let is_cut = |project: &usize| self.projects[*project].is_cut;
        self.links > MAX_LINKS || self.membership(path).projects().any(|at| is_cut(&at))
    }

    /// `path` の、プロジェクトの中の役目。[`Role::Schema`] でなければ、`path` に書かれた型は
    /// [`Self::schema`] にない。
    #[must_use]
    pub fn role(&self, path: &Path) -> Role {
        let membership = self.membership(path);
        if self.projects[membership.home].is_cut {
            return Role::Nearby;
        }
        if self.is_substitute(membership.home, path) {
            return Role::Schema;
        }
        membership.role
    }

    #[must_use]
    pub fn file(&self, path: &Path) -> Option<&Arc<FileSummary>> {
        self.files.get(path).map(|file| &file.summary)
    }

    pub fn files(&self) -> impl Iterator<Item = (&Arc<Path>, &Arc<FileSummary>)> {
        self.files.iter().map(|(path, file)| (path, &file.summary))
    }

    /// ファイルを足すか、置き換える。
    pub fn set(&mut self, path: &Path, file: FileSummary) {
        self.apply([(path.to_owned(), Some(file))]);
    }

    /// ファイルをまとめて置き換える。`None` なら除く。プロジェクトは 1 度ずつだけ、変わった所を作り直す。
    ///
    /// 返すのは、変わったものがあったか。
    pub fn apply(
        &mut self,
        changes: impl IntoIterator<Item = (PathBuf, Option<FileSummary>)>,
    ) -> bool {
        let mut stale = vec![Stale::Nothing; self.projects.len()];
        let (mut is_schema_changed, mut is_full) = (false, false);
        for (path, after) in changes {
            let before = self.files.get(path.as_path());
            let membership = match (before, &after) {
                (Some(before), Some(after)) if *before.summary == *after => continue,
                (None, None) => continue,
                (Some(before), _) => before.membership.clone(),
                (None, _) => self.membership(&path),
            };
            let declarations = match (before, &after) {
                (Some(before), Some(after)) if before.summary.declares_same(after) => {
                    Stale::Documents
                }
                (Some(_), Some(_)) => Stale::Declarations,
                _ => Stale::Files,
            };
            is_schema_changed |= declarations > Stale::Documents;
            for project in &membership.schemas {
                stale[*project] = stale[*project].max(declarations);
            }
            for (project, stale) in stale.iter_mut().enumerate() {
                if self.is_substitute(project, &path) {
                    *stale = (*stale).max(declarations);
                }
            }
            for project in membership.projects() {
                stale[project] = stale[project].max(Stale::Documents);
            }
            match after {
                Some(summary) => {
                    let mut membership = membership;
                    if !self.files.contains_key(path.as_path()) {
                        let before = self.links;
                        count_links(&mut self.links, &mut membership);
                        is_full |= before <= MAX_LINKS && self.links > MAX_LINKS;
                    }
                    let file = File {
                        membership,
                        ..File::new(summary)
                    };
                    self.files.insert(path.into(), file);
                }
                None => {
                    self.files.remove(path.as_path());
                }
            }
        }
        if is_full {
            stale.fill(Stale::Files);
        }
        if is_schema_changed {
            for (project, found) in self.substitutes().into_iter().enumerate() {
                if self.projects[project].substitutes != found {
                    self.projects[project].substitutes = found;
                    stale[project] = stale[project].max(Stale::Declarations);
                }
            }
        }
        let is_changed = stale.iter().any(|stale| *stale != Stale::Nothing);
        if is_changed {
            self.rebuild(&mut stale);
        }
        is_changed
    }

    /// `bases` から始まる設定のパターンに当たるファイルは、多すぎて調べられなかったものとする。
    pub fn skip(&mut self, bases: &[PathBuf]) {
        if bases.is_empty() {
            return;
        }
        let mut stale = vec![Stale::Nothing; self.projects.len()];
        for project in Arc::make_mut(&mut self.layout).skip(bases) {
            stale[project] = Stale::Files;
        }
        self.rebuild(&mut stale);
    }

    /// 作業フォルダーを変える。除いたフォルダーのファイルと設定は、残したまま。
    pub fn set_folders(&mut self, folders: Folders) {
        if folders != *self.layout.folders() {
            let configs = self.layout.configs().to_vec();
            let given = self.layout.given().to_vec();
            self.arrange(Layout::new(folders, configs).with_given(given));
        }
    }

    /// 相手が渡したスキーマのファイルを、`given` に変える。
    ///
    /// 返すのは、足したものと除いたもの。中身は、この後で読み直す。
    pub fn set_given(&mut self, given: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
        let layout = Layout::clone(&self.layout).with_given(given);
        let (before, after) = (self.layout.given(), layout.given());
        let removed = before.iter().filter(|path| !layout.is_given(path));
        let added = after.iter().filter(|path| !self.layout.is_given(path));
        let changed: Vec<PathBuf> = removed.chain(added).cloned().collect();
        if !changed.is_empty() {
            self.arrange(layout);
        }
        changed
    }

    /// 設定を変え、ファイルをまとめて置き換える。`None` なら除く。
    pub fn set_configs(
        &mut self,
        configs: Vec<Config>,
        files: impl IntoIterator<Item = (PathBuf, Option<FileSummary>)>,
    ) {
        let folders = self.layout.folders().clone();
        let given = self.layout.given().to_vec();
        let layout = Layout::new(folders, configs).with_given(given);
        for (path, summary) in files {
            match summary {
                Some(summary) => {
                    self.files.insert(path.into(), File::new(summary));
                }
                None => {
                    self.files.remove(path.as_path());
                }
            }
        }
        self.arrange(layout);
    }
}
