//! 作業フォルダーのファイルを集めて、索引を作る。
//!
//! `.gitignore` には従わない。Lighthouse などの書き出すスキーマは、入れるよう勧められている。
//!
//! TypeScript などは、GraphQL を埋め込んだものだけを索引に入れる。

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use rayon::Scope;
use rayon::prelude::*;

use crate::folders::Folders;
use crate::index::{FileSummary, summarize};
use crate::syntax::{Language, Tree};

/// 索引に入れるファイルの大きさの上限。公開されている大きなスキーマは、数 MB ある。
const MAX_SIZE: u64 = 16 * 1024 * 1024;

/// 中を見ないディレクトリ。依存パッケージと、作り直せるもの。ほかに、`.` で始まるものも見ない。
const SKIPPED: [&str; 3] = ["node_modules", "vendor", "target"];

/// ビルドの結果を置くディレクトリ。中の `.js` は、束ねたものか、元のファイルの写し。
///
/// 元と同じ操作が重なるうえ、大きいので見ない。スキーマはここにだけ書き出すこともあるので、`.graphql` は見る。
const OUTPUTS: [&str; 4] = ["build", "coverage", "dist", "out"];

fn is_skipped(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with('.') || SKIPPED.contains(&&*name)
}

fn is_output(name: &OsStr) -> bool {
    OUTPUTS.iter().any(|output| name == *output)
}

/// [`is_source`] のうち、作業フォルダーから集めるもの。`is_in_output` は、[`OUTPUTS`] の中か。
fn is_collected(path: &Path, is_in_output: bool) -> bool {
    match Language::of(path) {
        Some(Language::GraphQl) => true,
        Some(Language::Embedded(_)) => {
            // `a.min.js` は、縮めた写し。
            let stem = path.file_stem().map(Path::new);
            let is_minified = stem.and_then(Path::extension) == Some(OsStr::new("min"));
            !is_in_output && !is_minified
        }
        None => false,
    }
}

/// `path` の変更が、索引に関わらないか。
///
/// ビルドや依存の更新は、一度に多くのファイルを変える。
#[must_use]
pub fn is_ignored(folders: &Folders, path: &Path) -> bool {
    let Some((_, inner)) = folders.split(path) else {
        return false;
    };
    let is_script = matches!(Language::of(path), Some(Language::Embedded(_)));
    let is_hidden = inner.iter().any(is_skipped) || is_script && !is_collected_at(path, inner);
    // 作業フォルダーそのものが、見ないディレクトリの中にあることもある。
    is_hidden && !folders.iter().any(|folder| folder.starts_with(path))
}

/// `inner` は、作業フォルダーからのパス。
fn is_collected_at(path: &Path, inner: &Path) -> bool {
    let mut above = inner.parent().into_iter().flatten();
    is_collected(path, above.any(is_output))
}

/// 扱うファイルか。開けば、どこにあっても答える。
#[must_use]
pub fn is_source(path: &Path) -> bool {
    Language::of(path).is_some()
}

/// `folders` の下の、索引に入れるファイルすべて。順に並べ、重なる所のものは 1 度だけ入れる。
#[must_use]
pub fn source_files_in(folders: &Folders) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = folders.iter().flat_map(files_below).collect();
    files.par_sort_unstable();
    files.dedup();
    files
}

/// `path` の指すファイルのうち、`folders` の下の、索引に入れるもの。ディレクトリなら、その下のすべて。
#[must_use]
pub fn source_files_under(folders: &Folders, path: &Path) -> Vec<PathBuf> {
    // 外側のフォルダーの中の、見ないディレクトリにあっても、作業フォルダーそのものは見る。
    let mut files: Vec<PathBuf> = folders
        .iter()
        .filter(|folder| folder.starts_with(path))
        .flat_map(files_below)
        .collect();
    if let Some((_, inner)) = folders.split(path)
        && !inner.as_os_str().is_empty()
    {
        let mut above = inner.parent().into_iter().flatten();
        let is_visible = !above.any(is_skipped);
        match fs::symlink_metadata(path) {
            _ if !is_visible => {}
            Ok(found) if found.is_dir() && !inner.file_name().is_some_and(is_skipped) => {
                files.extend(files_in(path, inner.iter().any(is_output)));
            }
            Ok(found) if found.is_file() && is_collected_at(path, inner) => {
                files.push(path.to_owned());
            }
            _ => {}
        }
    }
    files.sort_unstable();
    files.dedup();
    files
}

/// 作業フォルダー `directory` の下のファイル。
fn files_below(directory: &Path) -> Vec<PathBuf> {
    files_in(directory, false)
}

/// `directory` の下のファイル。シンボリックリンクはたどらない。読めないディレクトリは飛ばす。
fn files_in(directory: &Path, is_in_output: bool) -> Vec<PathBuf> {
    let found = Mutex::new(Vec::new());
    rayon::scope(|scope| collect(directory, is_in_output, scope, &found));
    found.into_inner().unwrap_or_else(PoisonError::into_inner)
}

fn collect<'scope>(
    directory: &Path,
    is_in_output: bool,
    scope: &Scope<'scope>,
    found: &'scope Mutex<Vec<PathBuf>>,
) {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("cannot open the directory {}: {error}", directory.display());
            return;
        }
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            let name = entry.file_name();
            if !is_skipped(&name) {
                let is_in_output = is_in_output || is_output(&name);
                scope.spawn(move |scope| collect(&path, is_in_output, scope, found));
            }
        } else if kind.is_file() && is_collected(&path, is_in_output) {
            files.push(path);
        }
    }
    if !files.is_empty() {
        let mut found = found.lock().unwrap_or_else(PoisonError::into_inner);
        found.append(&mut files);
    }
}

/// ファイルの内容。読めないか、[`MAX_SIZE`] を超えるなら `None`。UTF-8 でない所は、置き換え文字にする。
#[must_use]
pub fn read(path: &Path) -> Option<String> {
    let mut source = Vec::new();
    // 読む間に増えても、上限までしか読まない。
    let file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if size > MAX_SIZE {
        return None;
    }
    source.reserve_exact(usize::try_from(size).ok()? + 1);
    file.take(MAX_SIZE + 1).read_to_end(&mut source).ok()?;
    if source.len() as u64 > MAX_SIZE {
        return None;
    }
    Some(match String::from_utf8(source) {
        Ok(source) => source,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    })
}

/// ファイル `path` の構文木。読めないか、扱わない種類なら `None`。
#[must_use]
pub fn read_tree(path: &Path) -> Option<Tree> {
    let language = Language::of(path)?;
    let source = read(path)?;
    // 1 つのファイルのために、ほかを巻き込まない。落ちた場所は標準エラーに出る。
    catch_unwind(AssertUnwindSafe(|| Tree::parse(source, language))).ok()
}

/// 索引に入れる要約。GraphQL のない TypeScript などなら `None`。
#[must_use]
pub fn indexed(tree: &Tree) -> Option<FileSummary> {
    tree.has_graphql().then(|| summarize(tree))
}

/// ファイルを並列に読んで、宣言を集める。読めないファイルと、大きすぎるファイルと、GraphQL のない
/// ファイルは飛ばす。
///
/// `done` は、1 つ終わるごとに呼ぶ。
pub fn summarize_files(files: Vec<PathBuf>, done: impl Fn() + Sync) -> Vec<(PathBuf, FileSummary)> {
    let read = files.into_par_iter().map(|path| {
        let summary = read_tree(&path).and_then(|tree| indexed(&tree));
        done();
        Some((path, summary?))
    });
    read.flatten().collect()
}

/// `paths` を読み直した結果。もうないものは `None`。
///
/// `known` は、いま索引にあるファイル。消えたディレクトリの下のものも、除くものに入れる。
#[must_use]
pub fn reload<'a>(
    folders: &Folders,
    paths: &HashSet<PathBuf>,
    known: impl Iterator<Item = &'a Path>,
) -> Vec<(PathBuf, Option<FileSummary>)> {
    let mut files: Vec<PathBuf> = paths
        .iter()
        .flat_map(|path| source_files_under(folders, path))
        .collect();
    files.sort_unstable();
    files.dedup();
    let mut changes: Vec<_> = summarize_files(files, || {})
        .into_iter()
        .map(|(path, file)| (path, Some(file)))
        .collect();
    let read: HashSet<&Path> = changes.iter().map(|(path, _)| path.as_path()).collect();
    let gone = known
        .filter(|file| !read.contains(file) && file.ancestors().any(|above| paths.contains(above)));
    let gone: Vec<_> = gone.map(|file| (file.to_owned(), None)).collect();
    changes.extend(gone);
    changes
}
