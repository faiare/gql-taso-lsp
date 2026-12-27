//! どのファイルが、どのプロジェクトのものか。設定と作業フォルダーから決める。

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use foldhash::{HashMap, HashSet};

use super::is_introspection;
use super::matcher::{DOCUMENTS, EXCLUDE, Hit, INCLUDE, Matcher, SCHEMA};
use crate::config::glob::Pattern;
use crate::config::{Config, Content, Project};
use crate::folders::Folders;
use crate::syntax::Language;

/// プロジェクトの割り当て。
///
/// 番号は、設定の書かれた順のプロジェクト、作業フォルダーごとの設定のないもの、どのフォルダーにも属さない
/// ファイルのもの、の順に付ける。
#[derive(Clone, Debug, Default)]
pub struct Layout {
    folders: Folders,
    configs: Arc<[Config]>,
    /// 設定ファイルでなく、相手が渡したスキーマのファイル。順に並べ、重ならない。あるとは限らない。
    ///
    /// 設定のないプロジェクトのすべてに入れ、手元のスキーマを指していない設定のプロジェクトでも使う。
    given: Arc<[PathBuf]>,
    projects: Vec<Arc<Project>>,
    matcher: Matcher,
    /// 設定の指すファイルの一部を、上限を超えたために調べないプロジェクト。
    partial: HashSet<usize>,
    /// 設定のあるディレクトリ。設定が読めなければ `None`。
    directories: HashMap<PathBuf, Option<Configured>>,
    /// プロジェクトごとの、中心のディレクトリ。設定が指していないスキーマの近さを比べる。
    centers: Vec<PathBuf>,
    /// すべての中心と設定のディレクトリと、その外側のもの。値は、それぞれの番号。
    around: HashMap<PathBuf, usize>,
    /// [`Self::named_files`] と [`Self::outside`] なら真、その外側のディレクトリなら偽。
    pointed: HashMap<PathBuf, bool>,
}

/// 1 つのディレクトリの、使う設定。
#[derive(Clone, Debug)]
struct Configured {
    projects: Range<usize>,
    /// どのプロジェクトも指していないファイルのもの。公式の実装と同じく、範囲を決めていない初めのもの。
    open: usize,
}

/// 決まった名前の見張りでは変更の分からないファイルのある、ディレクトリ。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Watched {
    pub directory: PathBuf,
    /// 直下だけでなく、その下のすべてか。
    pub is_deep: bool,
}

/// ファイルの、プロジェクトの中の役目。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// 書かれた宣言は、[`super::Index::schema`] に入っている。設定のないプロジェクトのファイルは、どれもこれ。
    Schema,
    /// 設定の `documents` か `include` に当たる。書かれた型は、スキーマに入らない。
    Document,
    /// 設定のどれにも当たらず、近い設定のプロジェクトとみなした。書かれた型は、スキーマに入らない。
    /// 設定が手元のスキーマを指していないために使ったものは、[`Self::Schema`] になる。
    #[default]
    Nearby,
}

/// 1 つのファイルの割り当て。
#[derive(Clone, Debug, Default)]
pub(super) struct Membership {
    /// このファイルから見えるスキーマの、プロジェクトの番号。
    pub home: usize,
    /// このファイルをスキーマに含むプロジェクト。番号の順。
    pub schemas: Box<[usize]>,
    /// このファイルを `documents` で指すプロジェクト。フラグメントは、いくつかで共通に使うことがある。
    pub documents: Box<[usize]>,
    pub role: Role,
    /// このファイルを含む、いちばん深い [`Layout::around`] のディレクトリ。
    pub closest: Option<usize>,
}

impl Membership {
    /// 重なることがある。
    pub fn projects(&self) -> impl Iterator<Item = usize> {
        let others = self.schemas.iter().chain(&self.documents);
        others.copied().chain([self.home])
    }
}

impl Layout {
    /// `configs` は、作業フォルダーの中のもの。
    #[must_use]
    pub fn new(folders: Folders, mut configs: Vec<Config>) -> Self {
        configs.sort_by(|a, b| a.path.cmp(&b.path));
        // 読めるものがあれば、読めないものより先に使う。
        let mut chosen: HashMap<&Path, &Config> = HashMap::default();
        for config in &configs {
            let key = |config: &Config| (config.projects().is_empty(), config.rank());
            let directory = config.path.parent().unwrap_or(&config.path);
            let known = chosen.entry(directory).or_insert(config);
            if key(config) < key(known) {
                *known = config;
            }
        }
        let mut projects = Vec::new();
        let mut directories = HashMap::default();
        for config in &configs {
            let directory = config.path.parent().unwrap_or(&config.path);
            if chosen
                .get(directory)
                .is_some_and(|chosen| chosen.path == config.path)
            {
                let start = projects.len();
                projects.extend(config.projects().iter().cloned());
                let is_open = |project: &Arc<Project>| {
                    project.include.is_empty() && project.exclude.is_empty()
                };
                let open = projects[start..].iter().position(is_open).unwrap_or(0);
                let configured = Configured {
                    projects: start..projects.len(),
                    open: start + open,
                };
                let configured = (!configured.projects.is_empty()).then_some(configured);
                directories.insert(directory.to_owned(), configured);
            }
        }
        let centers = center_directories(&projects, &directories);
        let known = centers.iter().chain(directories.keys());
        let mut around = HashMap::default();
        for directory in known.flat_map(|directory| directory.ancestors()) {
            if !around.contains_key(directory) {
                around.insert(directory.to_owned(), around.len());
            }
        }
        let (matcher, partial) = Matcher::new(&projects);
        let mut layout = Self {
            folders,
            configs: configs.into(),
            given: Arc::default(),
            projects,
            matcher,
            partial,
            directories,
            centers,
            around,
            pointed: HashMap::default(),
        };
        layout.point();
        layout
    }

    /// 相手が渡したスキーマのファイルを、`given` に替えたもの。
    #[must_use]
    pub fn with_given(mut self, given: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut given: Vec<PathBuf> = given.into_iter().collect();
        given.sort_unstable();
        given.dedup();
        self.given = given.into();
        self.point();
        self
    }

    /// [`Self::pointed`] を作り直す。
    fn point(&mut self) {
        let mut pointed = HashMap::default();
        for path in self.named_files().chain(self.outside()) {
            pointed.insert(path.to_owned(), true);
            for above in path.ancestors().skip(1) {
                if pointed.contains_key(above) {
                    break;
                }
                pointed.insert(above.to_owned(), false);
            }
        }
        self.pointed = pointed;
    }

    /// 相手が渡したスキーマのファイル。パスの順。
    #[must_use]
    pub fn given(&self) -> &[PathBuf] {
        &self.given
    }

    pub(super) fn is_given(&self, path: &Path) -> bool {
        self.given
            .binary_search_by(|known| (**known).cmp(path))
            .is_ok()
    }

    #[must_use]
    pub fn folders(&self) -> &Folders {
        &self.folders
    }

    /// 読めないものも含む、すべての設定。パスの順。
    #[must_use]
    pub fn configs(&self) -> &[Config] {
        &self.configs
    }

    /// 設定が読めず、代わりのものもないディレクトリ。
    pub fn unreadable(&self) -> impl Iterator<Item = &Config> {
        self.configs.iter().filter(|config| {
            let directory = config.path.parent();
            let used = directory.and_then(|directory| self.directories.get(directory));
            config.projects().is_empty() && used.is_some_and(Option::is_none)
        })
    }

    /// 設定のプロジェクト。設定のないものなら `None`。
    pub(super) fn project(&self, number: usize) -> Option<&Project> {
        self.projects.get(number).map(|project| &**project)
    }

    pub(super) fn count(&self) -> usize {
        self.projects.len() + self.folders.iter().count() + 1
    }

    /// 設定のない所のファイルの、作業フォルダーごとのプロジェクト。
    fn unconfigured(&self, path: &Path) -> usize {
        let folder = self.folders.split(path).map(|(folder, _)| folder);
        let mut folders = self.folders.iter();
        let folder = folder.and_then(|folder| folders.position(|known| known == folder));
        folder.map_or(self.count() - 1, |folder| self.projects.len() + folder)
    }

    /// 宣言もクエリも、設定の指すものをすべて調べられるか。上限を超えたものは、調べない。
    pub(super) fn is_whole(&self, project: usize) -> bool {
        if project < self.projects.len() {
            return !self.partial.contains(&project);
        }
        // 使わない設定のプロジェクトのファイルも入る。
        !self
            .configs
            .iter()
            .any(|config| config.content == Content::Excess)
    }

    /// パターンが多すぎて、何も指していないとみなすプロジェクトの数。
    #[must_use]
    pub fn crowded(&self) -> usize {
        self.partial.len()
    }

    /// `bases` から始まるパターンに当たるファイルを、調べられなかったことにする。
    ///
    /// 新しくそうなったプロジェクトを返す。
    pub(super) fn skip(&mut self, bases: &[PathBuf]) -> Vec<usize> {
        let users = bases.iter();
        let users = users.flat_map(|base| self.matcher.users(base, SCHEMA | DOCUMENTS));
        users
            .filter(|project| self.partial.insert(*project))
            .collect()
    }

    pub(super) fn membership(&self, path: &Path) -> Membership {
        // ディスクにない文書（絶対パスでないもの）は、初めの作業フォルダーの直下にあるものとする。
        if path.is_relative()
            && self.folders.split(path).is_none()
            && let Some(folder) = self.folders.iter().next()
        {
            // Windows の `/a` や `C:a` は、絶対パスではないが、つないでもフォルダーの中に入らない。
            let inner = folder.join(path);
            if self.folders.split(&inner).is_some() {
                return self.membership(&inner);
            }
        }
        let hits = self.matcher.find(path);
        // 外側の設定の `**/*.graphql` は、内側に別の設定のある所のファイルにも当たってしまう。
        let mut above = path.ancestors().skip(1);
        let nearest = above.find_map(|directory| {
            let known = self.directories.get(directory)?.as_ref()?;
            Some((directory, known))
        });
        let is_outer = |project: usize| {
            nearest.is_some_and(|(nearest, own)| {
                !own.projects.contains(&project)
                    && nearest.starts_with(&self.projects[project].directory)
            })
        };
        let schemas = hits.iter().filter(|hit| hit.is(SCHEMA));
        let documents = hits
            .iter()
            .filter(|hit| hit.is(DOCUMENTS) && !hit.is(EXCLUDE) && !is_outer(hit.project));
        let schemas: Box<[usize]> = schemas.map(|hit| hit.project).collect();
        let documents: Box<[usize]> = documents.map(|hit| hit.project).collect();
        let (home, role) = self.home(path, &hits, &schemas, &documents);
        let mut above = path.ancestors().skip(1);
        let unconfigured = self.projects.len()..self.count();
        Membership {
            home,
            schemas: if self.is_given(path) {
                schemas.into_iter().chain(unconfigured).collect()
            } else if unconfigured.contains(&home) {
                [home].into()
            } else {
                schemas
            },
            documents,
            role,
            closest: above.find_map(|directory| self.around.get(directory).copied()),
        }
    }

    /// `project` の中心と、その外側のディレクトリ。近い順の、[`Membership::closest`] の番号。
    pub(super) fn around(&self, project: usize) -> impl Iterator<Item = usize> {
        let directories = self.centers[project].ancestors();
        directories.filter_map(|directory| self.around.get(directory).copied())
    }

    /// `project` の設定のあるディレクトリと、中心。文書を名指ししないプロジェクトの [`Self::around`] と
    /// [`Self::free`] は、これだけで決まる。
    pub(super) fn place(&self, project: usize) -> (&Path, &Path) {
        (&self.projects[project].directory, &self.centers[project])
    }

    /// 手元のスキーマを指していない `project` が、設定のない所と同じように、スキーマを使ってよいファイルか。
    ///
    /// 別の設定のものは使わない。モノレポの別のアプリの、同じ名前の型が混ざる。
    pub(super) fn free(&self, project: usize) -> impl Fn(&Membership) -> bool {
        let directory = &self.projects[project].directory;
        let own = self.directories.get(directory).and_then(Option::as_ref);
        let own = own.map_or(0..0, |own| own.projects.clone());
        let unconfigured = self.unconfigured(directory);
        move |membership| {
            membership.home == unconfigured
                || own.contains(&membership.home)
                    && membership.schemas.is_empty()
                    && (membership.documents.is_empty()
                        || membership.documents.binary_search(&project).is_ok())
        }
    }

    /// いちばん近い設定のプロジェクト。
    ///
    /// その設定がこのファイルを指していなくても、ほかの設定が指していれば、そちらを選ぶ。
    fn home(
        &self,
        path: &Path,
        hits: &[Hit],
        schemas: &[usize],
        documents: &[usize],
    ) -> (usize, Role) {
        let mut nearest = None;
        let mut is_known = true;
        let directories = path.ancestors().skip(1);
        for own in directories.filter_map(|directory| self.directories.get(directory)) {
            let Some(own) = own else {
                // 読めない設定があれば、外側の設定がはっきり指しているときだけ、外側のものとする。
                is_known = false;
                continue;
            };
            for hit in hits
                .iter()
                .filter(|hit| own.projects.contains(&hit.project))
            {
                if hit.is(SCHEMA) {
                    return (hit.project, Role::Schema);
                }
                let is_included = hit.is(INCLUDE) && !hit.is(EXCLUDE);
                if is_included || documents.binary_search(&hit.project).is_ok() {
                    return (hit.project, Role::Document);
                }
            }
            if is_known {
                nearest = Some(own.open);
                break;
            }
        }
        if let Some(schema) = schemas.first() {
            return (*schema, Role::Schema);
        }
        if let Some(document) = documents.first() {
            return (*document, Role::Document);
        }
        match nearest {
            Some(nearest) => (nearest, Role::Nearby),
            None => (self.unconfigured(path), Role::Schema),
        }
    }

    // ファイルの集め方。

    /// 設定か相手が、名前で指しているファイル。重なることがある。あるとは限らない。
    pub fn named_files(&self) -> impl Iterator<Item = &Path> {
        let given = self.given.iter().map(PathBuf::as_path);
        self.matcher.files(SCHEMA | DOCUMENTS).chain(given)
    }

    /// 作業フォルダーを順に見ても届かない所から始まる、パターンの始まり。重なることがある。
    pub fn outside(&self) -> impl Iterator<Item = &Path> {
        let bases = self.matcher.globs(SCHEMA | DOCUMENTS).map(Pattern::base);
        // 始まりの直下のファイルが見えるか。
        bases.filter(|base| !self.folders.shows(&base.join("a")))
    }

    /// 設定が、`path` かその中か、`path` を含むディレクトリを指しているか。作業フォルダーを順に見て届く所の
    /// パターンは除く。
    #[must_use]
    pub fn points_to(&self, path: &Path) -> bool {
        self.pointed.contains_key(path)
            || path
                .ancestors()
                .any(|above| self.pointed.get(above) == Some(&true))
    }

    /// 名前だけでは索引に入れるか分からないので、別に見張る所。順に並べ、重ならない。
    #[must_use]
    pub fn watched(&self) -> Vec<Watched> {
        let is_plain = |path: &Path| {
            self.folders.shows(path) && (Language::of(path).is_some() || has_usual_name(path))
        };
        let files = self.named_files().filter(|path| !is_plain(path));
        let files = files.filter_map(|path| Some((path.parent()?, false)));
        let is_json = |glob: &Pattern| glob.extension().is_some_and(|name| name == "json");
        let json = self.matcher.globs(SCHEMA).filter(|glob| is_json(glob));
        let globs = self.outside().chain(json.map(Pattern::base));
        let globs = globs.map(|base| (base, true));
        let watched = files.chain(globs).map(|(directory, is_deep)| Watched {
            directory: directory.to_owned(),
            is_deep,
        });
        let mut watched: Vec<Watched> = watched.collect();
        watched.sort_unstable();
        watched.dedup();
        watched
    }

    /// 索引に入れるファイルか。TypeScript などは、GraphQL があるときだけ入れるが、それは読むまで分からない。
    ///
    /// 設定が指していれば、ビルドの結果を置くディレクトリなどの中のものも入れる。
    ///
    /// introspection の JSON は、設定がスキーマとして指すか、決まった名前のものだけ。後のものは、中を見るまで
    /// 分からない。設定の近くにあっても、設定が手元のスキーマを指していなければ使う。
    #[must_use]
    pub fn wants(&self, path: &Path) -> bool {
        if is_introspection(path) {
            return self.is_schema(path) || has_usual_name(path) && self.folders.shows(path);
        }
        let language = Language::of(path);
        language.is_some()
            && (self.folders.collects(path)
                || language == Some(Language::GraphQl) && self.is_given(path)
                || {
                    let mut hits = self.matcher.find(path).into_iter();
                    hits.any(|hit| hit.is(SCHEMA) || hit.is(DOCUMENTS))
                })
    }

    /// 設定か相手が、スキーマとして指しているか。
    #[must_use]
    pub fn is_schema(&self, path: &Path) -> bool {
        let mut hits = self.matcher.find(path).into_iter();
        self.is_given(path) || hits.any(|hit| hit.is(SCHEMA))
    }
}

/// プロジェクトごとの、中心のディレクトリ。
///
/// 1 つの設定にいくつもあれば、それぞれのファイルのある所。分からなければ、設定のある所。
fn center_directories(
    projects: &[Arc<Project>],
    directories: &HashMap<PathBuf, Option<Configured>>,
) -> Vec<PathBuf> {
    let center = |project: &Arc<Project>| {
        let own = directories.get(&project.directory).and_then(Option::as_ref);
        let is_alone = own.is_none_or(|own| own.projects.len() == 1);
        let common = project.documents.directory().filter(|_| !is_alone);
        let common = common.filter(|common| common.starts_with(&project.directory));
        common.unwrap_or_else(|| project.directory.clone())
    };
    projects.iter().map(center).collect()
}

/// introspection の結果によく使われる名前か。
fn has_usual_name(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    let stem = name.and_then(|name| name.strip_suffix(".json"));
    let last = stem.and_then(|stem| stem.rsplit('.').next());
    last.is_some_and(|last| last == "schema" || last == "introspection")
}
