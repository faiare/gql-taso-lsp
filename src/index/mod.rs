//! 作業フォルダーのファイルの宣言。構文木も機能も知らない。
//!
//! プロジェクトは、同じスキーマを使うファイルの集まり。いまは作業フォルダーごとに 1 つ作る。

mod schema;
mod summary;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use schema::{
    BUILTIN_SOURCE, Declared, META_SOURCE, Part, Schema, TypeEntry, is_builtin_directive,
    is_builtin_type,
};
pub use summary::{
    DirectiveSummary, FieldSummary, FileSummary, FragmentSummary, InputSummary, Name,
    OperationSummary, Reference, SchemaSummary, TypeRef, TypeSummary, TypeView, ValueSummary,
    Wrapper, summarize, type_ref, unwrapped,
};

use crate::folders::Folders;

/// 初めからある宣言のファイルの名前。NUL はパスに書けないので、どのファイルとも重ならない。
pub const BUILTIN: &str = "\0builtin.graphql";

/// 索引。写しは安い。
#[derive(Clone, Debug)]
pub struct Index {
    folders: Folders,
    files: BTreeMap<Arc<Path>, Arc<FileSummary>>,
    /// 作業フォルダーごとと、最後に、どのフォルダーにも属さないファイル。
    projects: Vec<Arc<Schema>>,
}

impl Default for Index {
    fn default() -> Self {
        Self::new(Folders::default(), Vec::new())
    }
}

impl Index {
    #[must_use]
    pub fn new(folders: Folders, files: Vec<(PathBuf, FileSummary)>) -> Self {
        let files = files.into_iter();
        let mut index = Self {
            projects: vec![Arc::default(); folders.iter().count() + 1],
            folders,
            files: files
                .map(|(path, file)| (path.into(), Arc::new(file)))
                .collect(),
        };
        for project in 0..index.projects.len() {
            index.rebuild(project);
        }
        index
    }

    /// `path` の属するプロジェクトの番号。
    ///
    /// ディスクにない文書（絶対パスでないもの）は、初めの作業フォルダーのものとする。
    fn project_of(&self, path: &Path) -> usize {
        if path.is_relative() {
            return 0;
        }
        let folder = self.folders.split(path).map(|(folder, _)| folder);
        let mut folders = self.folders.iter();
        folder
            .and_then(|folder| folders.position(|known| known == folder))
            .unwrap_or(self.projects.len() - 1)
    }

    fn rebuild(&mut self, project: usize) {
        let files = self.files.iter();
        let files = files.filter(|(path, _)| self.project_of(path) == project);
        self.projects[project] = Arc::new(Schema::build(files));
    }

    /// `path` から見える宣言。
    #[must_use]
    pub fn schema(&self, path: &Path) -> &Arc<Schema> {
        &self.projects[self.project_of(path)]
    }

    /// `path` と同じプロジェクトのファイル。`path` の順。
    pub fn neighbors(&self, path: &Path) -> impl Iterator<Item = (&Arc<Path>, &Arc<FileSummary>)> {
        let project = self.project_of(path);
        let files = self.files.iter();
        files.filter(move |(path, _)| self.project_of(path) == project)
    }

    #[must_use]
    pub fn file(&self, path: &Path) -> Option<&Arc<FileSummary>> {
        self.files.get(path)
    }

    pub fn files(&self) -> impl Iterator<Item = (&Arc<Path>, &Arc<FileSummary>)> {
        self.files.iter()
    }

    /// ファイルを足すか、置き換える。
    pub fn set(&mut self, path: &Path, file: FileSummary) {
        self.apply([(path.to_owned(), Some(file))]);
    }

    /// ファイルをまとめて置き換える。`None` なら除く。プロジェクトは 1 度ずつだけ作り直す。
    ///
    /// 返すのは、変わったものがあったか。
    pub fn apply(
        &mut self,
        changes: impl IntoIterator<Item = (PathBuf, Option<FileSummary>)>,
    ) -> bool {
        let mut projects = Vec::new();
        for (path, file) in changes {
            if self.files.get(path.as_path()).map(|known| &**known) == file.as_ref() {
                continue;
            }
            projects.push(self.project_of(&path));
            match file {
                Some(file) => self.files.insert(path.into(), Arc::new(file)),
                None => self.files.remove(path.as_path()),
            };
        }
        projects.sort_unstable();
        projects.dedup();
        for project in &projects {
            self.rebuild(*project);
        }
        !projects.is_empty()
    }

    /// 作業フォルダーを変える。除いたフォルダーのファイルは、残したまま。
    pub fn set_folders(&mut self, folders: Folders) {
        if folders != self.folders {
            self.projects = vec![Arc::default(); folders.iter().count() + 1];
            self.folders = folders;
            for project in 0..self.projects.len() {
                self.rebuild(project);
            }
        }
    }
}
