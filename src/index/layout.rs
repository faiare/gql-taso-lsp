//! どのファイルが、どのプロジェクトのものか。設定と作業フォルダーから決める。

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use foldhash::{HashMap, HashSet};

use super::is_introspection;
use crate::config::glob::Pattern;
use crate::config::{Config, Project};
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
    projects: Vec<Arc<Project>>,
    /// 設定のあるディレクトリの、使う設定のプロジェクト。設定が読めなければ `None`。
    directories: HashMap<PathBuf, Option<Range<usize>>>,
    /// プロジェクトごとの、中心のディレクトリ。設定が指していないスキーマの近さを比べる。
    centers: Vec<PathBuf>,
    /// すべての中心と設定のディレクトリと、その外側のもの。
    around: HashSet<PathBuf>,
}

/// 決まった名前の見張りでは変更の分からないファイルのある、ディレクトリ。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Watched {
    pub directory: PathBuf,
    /// 直下だけでなく、その下のすべてか。
    pub is_deep: bool,
}

/// ファイルの、プロジェクトの中の役目。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// 書かれた宣言は、[`super::Index::schema`] に入っている。設定のないプロジェクトのファイルは、どれもこれ。
    Schema,
    /// 設定の `documents` か `include` に当たる。書かれた型は、スキーマに入らない。
    Document,
    /// 設定のどれにも当たらず、近い設定のプロジェクトとみなした。書かれた型は、スキーマに入らない。
    /// 設定が手元のスキーマを指していないために使ったものは、[`Self::Schema`] になる。
    Nearby,
}

/// 1 つのファイルの割り当て。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Membership {
    /// このファイルから見えるスキーマの、プロジェクトの番号。
    pub home: usize,
    /// このファイルをスキーマに含むプロジェクト。番号の順。
    pub schemas: Box<[usize]>,
    /// このファイルを `documents` で指すプロジェクト。フラグメントは、いくつかで共通に使うことがある。
    pub documents: Box<[usize]>,
    pub role: Role,
    /// いちばん近い設定のプロジェクトと、共通のディレクトリの深さ。
    pub closeness: usize,
}

impl Membership {
    /// 重なることがある。
    pub fn projects(&self) -> impl Iterator<Item = usize> {
        let others = self.schemas.iter().chain(&self.documents);
        others.copied().chain([self.home])
    }

    pub fn is_in(&self, project: usize) -> bool {
        self.projects().any(|known| known == project)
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
                let range = (projects.len() > start).then_some(start..projects.len());
                directories.insert(directory.to_owned(), range);
            }
        }
        let centers = center_directories(&projects, &directories);
        let known = centers.iter().chain(directories.keys());
        let around = known.flat_map(|directory| directory.ancestors());
        let around = around.map(Path::to_owned).collect();
        Self {
            folders,
            configs: configs.into(),
            projects,
            directories,
            centers,
            around,
        }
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

    pub(super) fn membership(&self, path: &Path) -> Membership {
        // ディスクにない文書（絶対パスでないもの）は、初めの作業フォルダーの直下にあるものとする。
        if path.is_relative()
            && self.folders.split(path).is_none()
            && let Some(folder) = self.folders.iter().next()
        {
            return self.membership(&folder.join(path));
        }
        let named = |is_named: &dyn Fn(&Project) -> bool| -> Box<[usize]> {
            let projects = self.projects.iter().enumerate();
            let named = projects.filter(|(_, project)| is_named(project));
            named.map(|(number, _)| number).collect()
        };
        let schemas = named(&|project| project.schema.names(path));
        // 外側の設定の `**/*.graphql` は、内側に別の設定のある所のファイルにも当たってしまう。
        let nearest = path.ancestors().skip(1).find(|directory| {
            let known = self.directories.get(*directory);
            known.is_some_and(Option::is_some)
        });
        let is_outer = |project: &Project| {
            nearest.is_some_and(|nearest| {
                *nearest != *project.directory && nearest.starts_with(&project.directory)
            })
        };
        let documents = named(&|project| {
            project.documents.names(path) && !project.exclude.matches(path) && !is_outer(project)
        });
        let (home, role) = self.home(path, &schemas, &documents);
        let mut above = path.ancestors().skip(1);
        let closest = above.find(|directory| self.around.contains(*directory));
        let closeness = closest.map_or(0, |directory| directory.components().count());
        if home >= self.projects.len() {
            return Membership {
                home,
                schemas: [home].into(),
                documents,
                role: Role::Schema,
                closeness,
            };
        }
        Membership {
            home,
            schemas,
            documents,
            role,
            closeness,
        }
    }

    /// 手元のスキーマを指していない `project` が、設定のない所と同じように、`path` のスキーマを使ってよいなら、
    /// その近さ。
    ///
    /// 別の設定のものと、別の設定の方に近いものは使わない。モノレポの別のアプリの、同じ名前の型が混ざる。
    pub(super) fn closeness(
        &self,
        project: usize,
        path: &Path,
        membership: &Membership,
    ) -> Option<usize> {
        let directory = &self.projects[project].directory;
        let is_free = match self.projects.get(membership.home) {
            Some(home) => {
                home.directory == *directory
                    && membership.schemas.is_empty()
                    && (membership.documents.is_empty() || membership.documents.contains(&project))
            }
            None => membership.home == self.unconfigured(directory),
        };
        if !is_free {
            return None;
        }
        let center = self.centers[project].components();
        let shared = center.zip(path.parent()?.components());
        let own = shared.take_while(|(a, b)| a == b).count();
        (own == membership.closeness).then_some(own)
    }

    /// いちばん近い設定のプロジェクト。
    ///
    /// その設定がこのファイルを指していなくても、ほかの設定が指していれば、そちらを選ぶ。
    fn home(&self, path: &Path, schemas: &[usize], documents: &[usize]) -> (usize, Role) {
        let mut nearest = None;
        let mut is_known = true;
        let directories = path.ancestors().skip(1);
        for range in directories.filter_map(|directory| self.directories.get(directory)) {
            let Some(range) = range else {
                // 読めない設定があれば、外側の設定がはっきり指しているときだけ、外側のものとする。
                is_known = false;
                continue;
            };
            for number in range.clone() {
                let project = &self.projects[number];
                if schemas.contains(&number) {
                    return (number, Role::Schema);
                }
                let is_included = project.include.names(path) && !project.exclude.matches(path);
                if is_included || documents.contains(&number) {
                    return (number, Role::Document);
                }
            }
            if is_known {
                // 公式の実装と同じく、範囲を決めていない初めのもの。
                let is_open =
                    |project: &Project| project.include.is_empty() && project.exclude.is_empty();
                let open = range.clone().find(|at| is_open(&self.projects[*at]));
                nearest = Some(open.unwrap_or(range.start));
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

    /// 設定が名前で指しているファイル。あるとは限らない。
    pub fn named_files(&self) -> impl Iterator<Item = &Path> {
        let projects = self.projects.iter();
        projects.flat_map(|project| {
            project
                .schema
                .literals()
                .chain(project.documents.literals())
        })
    }

    /// 作業フォルダーを順に見ても届かない所から始まるパターン。
    pub fn outside(&self) -> impl Iterator<Item = &Pattern> {
        let projects = self.projects.iter();
        let globs = projects.flat_map(|project| {
            project
                .schema
                .globs()
                .iter()
                .chain(project.documents.globs())
        });
        // 始まりの直下のファイルが見えるか。
        globs.filter(|glob| !self.folders.shows(&glob.base().join("a")))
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
        let schemas = self
            .projects
            .iter()
            .flat_map(|project| project.schema.globs());
        let json = schemas.filter(|glob| is_json(glob));
        let globs = self.outside().chain(json).map(|glob| (glob.base(), true));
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
        let is_document = |project: &Arc<Project>| project.documents.names(path);
        Language::of(path).is_some()
            && (self.folders.collects(path)
                || self.is_schema(path)
                || self.projects.iter().any(is_document))
    }

    /// 設定がスキーマとして指しているか。
    #[must_use]
    pub fn is_schema(&self, path: &Path) -> bool {
        self.projects
            .iter()
            .any(|project| project.schema.names(path))
    }
}

/// プロジェクトごとの、中心のディレクトリ。
///
/// 1 つの設定にいくつもあれば、それぞれのファイルのある所。分からなければ、設定のある所。
fn center_directories(
    projects: &[Arc<Project>],
    directories: &HashMap<PathBuf, Option<Range<usize>>>,
) -> Vec<PathBuf> {
    let center = |project: &Arc<Project>| {
        let range = directories.get(&project.directory).cloned().flatten();
        let is_alone = range.is_none_or(|range| range.len() == 1);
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
