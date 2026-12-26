//! 1 つのファイルを指すプロジェクトを、すべてのプロジェクトからまとめて探す。
//!
//! モノレポでは、プロジェクトもファイルも多い。パターンの始まりのディレクトリから引いて、同じパターンは 1 度だけ
//! 調べる。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use foldhash::{HashMap, HashSet};

use crate::config::Project;
use crate::config::glob::{Pattern, is_hidden, names};

/// 1 つのファイルと照合するパターンの、[`Pattern::weight`] と使うプロジェクトの数を合わせたものの上限。
///
/// 1000 のプロジェクトが、同じディレクトリから始まる違うパターンを 5 つずつ書いても、当たらない。
const MAX_WEIGHT: usize = 200_000;

/// 設定の項目。1 つのビットで表す。
pub type Part = u8;
pub const SCHEMA: Part = 1;
pub const DOCUMENTS: Part = 1 << 1;
pub const INCLUDE: Part = 1 << 2;
pub const EXCLUDE: Part = 1 << 3;
/// `!` で除くものは、同じ項目のビットをこれだけずらす。
const EXCLUDED: u8 = 4;

/// プロジェクトと、その項目。
type Use = (usize, Part);

/// ファイルを指すプロジェクト。
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub project: usize,
    parts: Part,
}

impl Hit {
    /// 項目 `part` が、ファイルを指しているか。
    pub fn is(self, part: Part) -> bool {
        self.parts & (part | part << EXCLUDED) == part
    }
}

#[derive(Clone, Debug, Default)]
pub struct Matcher {
    /// 1 つのファイルを指すもの。
    files: HashMap<PathBuf, Vec<Use>>,
    /// 始まりのディレクトリごとの、ほかのパターン。
    globs: HashMap<PathBuf, Vec<(Pattern, Vec<Use>)>>,
}

impl Matcher {
    /// パターンが多すぎて使えないプロジェクトの番号も返す。
    pub fn new(projects: &[Arc<Project>]) -> (Self, HashSet<usize>) {
        let mut files: HashMap<&Path, Vec<Use>> = HashMap::default();
        let mut globs: HashMap<&Pattern, Vec<Use>> = HashMap::default();
        for (number, project) in projects.iter().enumerate() {
            for (part, patterns) in [
                (SCHEMA, &project.schema),
                (DOCUMENTS, &project.documents),
                (INCLUDE, &project.include),
                (EXCLUDE, &project.exclude),
            ] {
                let literals = patterns.literals();
                literals.for_each(|path| files.entry(path).or_default().push((number, part)));
                let excluded = patterns.excluded().iter();
                let excluded = excluded.map(|glob| (glob, part << EXCLUDED));
                let written = patterns.globs().iter().map(|glob| (glob, part));
                for (glob, part) in written.chain(excluded) {
                    globs.entry(glob).or_default().push((number, part));
                }
            }
        }
        let mut weights: HashMap<&Path, usize> = HashMap::default();
        for (glob, uses) in &mut globs {
            uses.dedup();
            *weights.entry(glob.base()).or_default() += glob.weight() + uses.len();
        }
        let is_crowded = |base: &Path| {
            let above = base.ancestors().filter_map(|above| weights.get(above));
            above.sum::<usize>() > MAX_WEIGHT
        };
        let crowded: HashSet<&Path> = weights
            .keys()
            .copied()
            .filter(|at| is_crowded(at))
            .collect();
        let unusable = globs
            .iter()
            .filter(|(glob, _)| crowded.contains(glob.base()));
        let unusable = unusable.flat_map(|(_, uses)| uses.iter().map(|(project, _)| *project));
        let unusable: HashSet<usize> = unusable.collect();

        let usable = |mut uses: Vec<Use>| {
            uses.retain(|(project, _)| !unusable.contains(project));
            (!uses.is_empty()).then_some(uses)
        };
        let mut matcher = Self::default();
        for (path, uses) in files {
            if let Some(uses) = usable(uses) {
                matcher.files.insert(path.to_owned(), uses);
            }
        }
        for (glob, uses) in globs {
            if let Some(uses) = usable(uses) {
                let known = matcher.globs.entry(glob.base().to_owned()).or_default();
                known.push((glob.clone(), uses));
            }
        }
        (matcher, unusable)
    }

    /// `path` を指すプロジェクト。番号の順。
    pub fn find(&self, path: &Path) -> Vec<Hit> {
        let mut uses: Vec<Use> = self.files.get(path).cloned().unwrap_or_default();
        for base in path.ancestors() {
            let Some(globs) = self.globs.get(base) else {
                continue;
            };
            let inner = path.strip_prefix(base).unwrap_or(path);
            let (names, is_hidden) = (names(inner), is_hidden(inner));
            for (glob, used) in globs {
                if !glob.fits(&names) {
                    continue;
                }
                // 除くものは、`node_modules` などの中にも当たる。
                let is_seen = |part: Part| !is_hidden || part >= EXCLUDE;
                uses.extend(used.iter().filter(|(_, part)| is_seen(*part)));
            }
        }
        uses.sort_unstable();
        let mut found: Vec<Hit> = Vec::new();
        for (project, part) in uses {
            match found.last_mut() {
                Some(last) if last.project == project => last.parts |= part,
                _ => found.push(Hit {
                    project,
                    parts: part,
                }),
            }
        }
        found
    }

    /// 項目 `parts` のどれかが名前で指しているファイル。
    pub fn files(&self, parts: Part) -> impl Iterator<Item = &Path> {
        let files = self.files.iter();
        let files = files.filter(move |(_, uses)| uses.iter().any(|(_, part)| part & parts != 0));
        files.map(|(path, _)| path.as_path())
    }

    /// 項目 `parts` のどれかに書かれた、ファイルの名前でないパターン。
    pub fn globs(&self, parts: Part) -> impl Iterator<Item = &Pattern> {
        let globs = self.globs.values().flatten();
        let globs = globs.filter(move |(_, uses)| uses.iter().any(|(_, part)| part & parts != 0));
        globs.map(|(glob, _)| glob)
    }

    /// `base` から始まるパターンを、項目 `parts` のどれかに書いたプロジェクト。
    pub fn users(&self, base: &Path, parts: Part) -> impl Iterator<Item = usize> {
        let globs = self.globs.get(base).into_iter().flatten();
        let uses = globs.flat_map(|(_, uses)| uses);
        let uses = uses.filter(move |(_, part)| part & parts != 0);
        uses.map(|(project, _)| *project)
    }
}
