//! 作業フォルダーのファイルの宣言。構文木も機能も知らない。
//!
//! プロジェクトは、同じスキーマを使うファイルの集まり。設定があれば設定ごとに、なければ作業フォルダーごとに
//! 1 つ作る（[`Layout`]）。

mod layout;
mod schema;
mod summary;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use layout::Membership;
pub use layout::{Layout, Role, Watched};
use schema::Declarations;
pub use schema::{
    BUILTIN_SOURCE, Declared, META_SOURCE, Part, Schema, TypeEntry, is_builtin_directive,
    is_builtin_type,
};
pub use summary::{
    DirectiveSummary, FieldSummary, FileSummary, FragmentSummary, InputSummary, Name,
    OperationSummary, Reference, SchemaSummary, TypeRef, TypeSummary, ValueSummary, Wrapper,
    summarize,
};

use crate::config::Config;
use crate::folders::Folders;

/// 初めからある宣言のファイルの名前。NUL はパスに書けないので、どのファイルとも重ならない。
pub const BUILTIN: &str = "\0builtin.graphql";

/// introspection の結果の JSON か。索引に入れる JSON は、ほかにない。
#[must_use]
pub fn is_introspection(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "json")
}

/// 索引。写しは安い。
#[derive(Clone, Debug)]
pub struct Index {
    layout: Arc<Layout>,
    files: BTreeMap<Arc<Path>, File>,
    /// [`Layout`] の番号の順。
    projects: Vec<Known>,
}

#[derive(Clone, Debug)]
struct File {
    summary: Arc<FileSummary>,
    membership: Arc<Membership>,
}

#[derive(Clone, Debug, Default)]
struct Known {
    schema: Arc<Schema>,
    /// 設定の指すスキーマが、すべて読めているか。
    has_all: bool,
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
        let files = files.into_iter().map(|(path, summary)| {
            let file = File {
                membership: Arc::new(layout.membership(&path)),
                summary: Arc::new(summary),
            };
            (path.into(), file)
        });
        let mut index = Self {
            files: files.collect(),
            projects: vec![Known::default(); layout.count()],
            layout: Arc::new(layout),
        };
        index.rebuild_all();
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

    fn rebuild_all(&mut self) {
        for project in 0..self.projects.len() {
            self.rebuild(project, Stale::Files);
        }
    }

    fn rebuild(&mut self, project: usize, stale: Stale) {
        if stale == Stale::Files {
            self.projects[project].has_all = self.has_all(project);
        }
        let known = &self.projects[project];
        let declarations = if stale == Stale::Documents {
            known.schema.declarations().clone()
        } else {
            // 書いた SDL を、書き出した JSON より先に見せる。
            let files = self.declaring(project);
            let (json, written): (Vec<_>, Vec<_>) =
                files.partition(|(path, _)| is_introspection(path));
            let files = written.into_iter().chain(json);
            Arc::new(Declarations::build(files, known.has_all))
        };
        let files = self.files.iter();
        let files = files.filter(|(_, file)| file.membership.is_in(project));
        let files = files.map(|(path, file)| (path, &file.summary));
        let is_configured = self.layout.project(project).is_some();
        let schema = Schema::build(declarations, files, is_configured);
        self.projects[project].schema = Arc::new(schema);
    }

    /// `project` のスキーマに、宣言を入れるファイル。
    fn declaring(
        &self,
        project: usize,
    ) -> impl Iterator<Item = (&Arc<Path>, &Arc<FileSummary>)> + Clone {
        let files = self.files.iter();
        let files = files.filter(move |(_, file)| file.membership.schemas.contains(&project));
        files.map(|(path, file)| (path, &file.summary))
    }

    /// 設定の指すスキーマが、すべて読めているか。
    ///
    /// パターンのどれかに当たるファイルが 1 つもなければ、書き誤りか、ここでは分からない在りか。
    fn has_all(&self, project: usize) -> bool {
        let Some(config) = self.layout.project(project) else {
            return true;
        };
        let schema = &config.schema;
        schema.is_certain()
            && schema.literals().all(|path| self.files.contains_key(path))
            && schema.globs().iter().all(|glob| {
                let mut files = self.declaring(project);
                files.any(|(path, _)| glob.names(path))
            })
    }

    /// `path` から見える宣言。
    #[must_use]
    pub fn schema(&self, path: &Path) -> &Arc<Schema> {
        &self.projects[self.membership(path).home].schema
    }

    /// `path` の、プロジェクトの中の役目。[`Role::Schema`] でなければ、`path` に書かれた型は
    /// [`Self::schema`] にない。
    #[must_use]
    pub fn role(&self, path: &Path) -> Role {
        self.membership(path).role
    }

    /// `path` と同じスキーマを使うファイル。`path` の順。
    ///
    /// `path` がいくつかのプロジェクトに共通のものなら、そのすべてのファイル。それぞれのファイルの名前は、
    /// そのファイルの [`Self::schema`] で読む。
    pub fn neighbors<'s>(
        &'s self,
        path: &Path,
    ) -> impl Iterator<Item = (&'s Arc<Path>, &'s Arc<FileSummary>)> + use<'s> {
        let own = self.membership(path);
        let files = self.files.iter().filter(move |(_, file)| {
            let mut projects = own.projects();
            projects.any(|project| file.membership.is_in(project))
        });
        files.map(|(path, file)| (path, &file.summary))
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
            for project in &membership.schemas {
                stale[*project] = stale[*project].max(declarations);
            }
            for project in membership.projects() {
                stale[project] = stale[project].max(Stale::Documents);
            }
            match after {
                Some(summary) => {
                    let summary = Arc::new(summary);
                    let file = File {
                        summary,
                        membership,
                    };
                    self.files.insert(path.into(), file);
                }
                None => {
                    self.files.remove(path.as_path());
                }
            }
        }
        for (project, stale) in stale.iter().enumerate() {
            if *stale != Stale::Nothing {
                self.rebuild(project, *stale);
            }
        }
        stale.iter().any(|stale| *stale != Stale::Nothing)
    }

    /// 作業フォルダーを変える。除いたフォルダーのファイルと設定は、残したまま。
    pub fn set_folders(&mut self, folders: Folders) {
        if folders != *self.layout.folders() {
            let configs = self.layout.configs().to_vec();
            self.arrange(Layout::new(folders, configs));
        }
    }

    /// 設定を変え、ファイルをまとめて置き換える。`None` なら除く。
    pub fn set_configs(
        &mut self,
        configs: Vec<Config>,
        files: impl IntoIterator<Item = (PathBuf, Option<FileSummary>)>,
    ) {
        let folders = self.layout.folders().clone();
        let layout = Layout::new(folders, configs);
        for (path, summary) in files {
            match summary {
                Some(summary) => {
                    let file = File {
                        membership: Arc::new(layout.membership(&path)),
                        summary: Arc::new(summary),
                    };
                    self.files.insert(path.into(), file);
                }
                None => {
                    self.files.remove(path.as_path());
                }
            }
        }
        self.arrange(layout);
    }

    fn arrange(&mut self, layout: Layout) {
        for (path, file) in &mut self.files {
            file.membership = Arc::new(layout.membership(path));
        }
        self.projects = vec![Known::default(); layout.count()];
        self.layout = Arc::new(layout);
        self.rebuild_all();
    }
}
