//! 作業フォルダーのファイルと設定を集めて、索引を作る。
//!
//! `.gitignore` には従わない。Lighthouse などの書き出すスキーマは、入れるよう勧められている。
//!
//! TypeScript などは、GraphQL を埋め込んだものだけを索引に入れる。

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read as _;
use std::mem::take;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use rayon::Scope;
use rayon::prelude::*;

use crate::config::{self, Config, Content};
use crate::folders::{Folders, is_skipped};
use crate::index::{FileSummary, Index, Layout, is_introspection, summarize};
use crate::introspection;
use crate::syntax::{Language, Tree};

/// 索引に入れるファイルの大きさの上限。公開されている大きなスキーマは、数 MB ある。
const MAX_SIZE: u64 = 16 * 1024 * 1024;

/// 設定のパターンのために、作業フォルダーの外で見るディレクトリの数の上限。
///
/// `../**/*.graphql` が、ホームディレクトリなどを指すこともある。
const MAX_OUTSIDE: usize = 20_000;

/// `path` の変更が、索引に関わらないか。
///
/// ビルドや依存の更新は、一度に多くのファイルを変える。設定が指すものは、どこにあっても関わる。
#[must_use]
pub fn is_ignored(layout: &Layout, path: &Path) -> bool {
    let folders = layout.folders();
    let Some((_, inner)) = folders.split(path) else {
        return false;
    };
    // 設定の名前は、`.` で始まることがある。
    let is_skipped = !folders.shows(path)
        || inner.file_name().is_some_and(is_skipped) && !config::is_config(path);
    let is_code = matches!(Language::of(path), Some(Language::Embedded(_)));
    if !is_skipped && !(is_code && !folders.collects(path)) {
        return false;
    }
    let bases = layout.outside().map(|pattern| pattern.base());
    let mut named = layout.named_files().chain(bases);
    // 作業フォルダーそのものが、見ないディレクトリの中にあることもある。
    !folders.iter().any(|folder| folder.starts_with(path))
        && !named.any(|named| named.starts_with(path) || path.starts_with(named))
        && !layout.wants(path)
}

/// 扱うファイルか。開けば、どこにあっても答える。
#[must_use]
pub fn is_source(path: &Path) -> bool {
    Language::of(path).is_some()
}

/// `folders` の下の、索引に入れるファイルすべて。設定は見ない。順に並べ、重なる所のものは 1 度だけ入れる。
#[must_use]
pub fn source_files_in(folders: &Folders) -> Vec<PathBuf> {
    let files = find_in(folders).sources.into_iter();
    files.filter(|path| folders.collects(path)).collect()
}

/// `path` の指すファイルのうち、`folders` の下の、索引に入れるもの。ディレクトリなら、その下のすべて。
#[must_use]
pub fn source_files_under(folders: &Folders, path: &Path) -> Vec<PathBuf> {
    let files = find_under(folders, path).sources.into_iter();
    files.filter(|path| folders.collects(path)).collect()
}

/// 見つけたファイル。それぞれ、パスの順。
#[derive(Default)]
struct Found {
    /// GraphQL を書けるもの。ビルドの結果も含む。
    sources: Vec<PathBuf>,
    /// 設定のほかの JSON。introspection かどうかは、まだ分からない。
    json: Vec<PathBuf>,
    /// 設定のありうるもの。
    configs: Vec<PathBuf>,
}

impl Found {
    fn add(&mut self, path: PathBuf) {
        // `codegen.ts` は、GraphQL を埋め込めるファイルでもある。
        if config::is_config(&path) {
            self.configs.push(path.clone());
        }
        if is_source(&path) {
            self.sources.push(path);
        } else if config::is_config(&path) {
        } else if is_introspection(&path) {
            self.json.push(path);
        }
    }

    fn append(&mut self, mut other: Self) {
        self.sources.append(&mut other.sources);
        self.json.append(&mut other.json);
        self.configs.append(&mut other.configs);
    }

    fn sort(&mut self) {
        for files in [&mut self.sources, &mut self.json, &mut self.configs] {
            files.par_sort_unstable();
            files.dedup();
        }
    }
}

fn find_in(folders: &Folders) -> Found {
    let mut found = Found::default();
    for folder in folders.iter() {
        found.append(find_below(folder, usize::MAX).unwrap_or_default());
    }
    found.sort();
    found
}

fn find_under(folders: &Folders, path: &Path) -> Found {
    let mut found = Found::default();
    let mut add_below = |path| found.append(find_below(path, usize::MAX).unwrap_or_default());
    // 外側のフォルダーの中の、見ないディレクトリにあっても、作業フォルダーそのものは見る。
    let inner = folders.iter().filter(|folder| folder.starts_with(path));
    inner.for_each(&mut add_below);
    if folders.shows(path) && !folders.iter().any(|folder| folder == path) {
        match fs::symlink_metadata(path) {
            Ok(file) if file.is_dir() && !path.file_name().is_some_and(is_skipped) => {
                add_below(path);
            }
            Ok(file) if file.is_file() => found.add(path.to_owned()),
            _ => {}
        }
    }
    found.sort();
    found
}

/// `directory` の下のファイル。シンボリックリンクはたどらない。読めないディレクトリは飛ばす。
///
/// ディレクトリが `limit` より多ければ `None`。
fn find_below(directory: &Path, limit: usize) -> Option<Found> {
    let found = Mutex::new(Found::default());
    let count = AtomicUsize::new(0);
    let walk = Walk {
        found: &found,
        count: &count,
        limit,
    };
    rayon::scope(|scope| walk.collect(directory, scope));
    let found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
    (count.into_inner() <= limit).then_some(found)
}

#[derive(Clone, Copy)]
struct Walk<'a> {
    found: &'a Mutex<Found>,
    /// 見たディレクトリの数。
    count: &'a AtomicUsize,
    limit: usize,
}

impl<'scope> Walk<'scope> {
    fn collect(self, directory: &Path, scope: &Scope<'scope>) {
        if self.count.fetch_add(1, Ordering::Relaxed) >= self.limit {
            return;
        }
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) => {
                eprintln!("cannot open the directory {}: {error}", directory.display());
                return;
            }
        };
        let mut files = Found::default();
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if !is_skipped(&entry.file_name()) {
                    scope.spawn(move |scope| self.collect(&path, scope));
                }
            } else if kind.is_file() {
                files.add(path);
            }
        }
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        found.append(files);
    }
}

/// ファイルの内容。読めないか、[`MAX_SIZE`] を超えるなら `None`。UTF-8 でない所は、置き換え文字にする。
#[must_use]
pub fn read(path: &Path) -> Option<String> {
    // 名前付きパイプは、開くだけで、書く相手が現れるまで返らない。
    if !path.is_file() {
        return None;
    }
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
///
/// 開いている文書も、ディスクのファイルも、これで決める。
#[must_use]
pub fn indexed(tree: &Tree) -> Option<FileSummary> {
    tree.has_graphql().then(|| summarize(tree))
}

/// ファイルを並列に読んで、宣言を集める。
///
/// 読めないファイルと、大きすぎるファイルは、中身の分からない（`is_broken`）ものとして入れる。もうないものと、
/// GraphQL のないものは除く。読めない TypeScript なども、GraphQL があるとは限らないので除く。
/// `done` は、1 つ終わるごとに呼ぶ。
pub fn summarize_files(files: Vec<PathBuf>, done: impl Fn() + Sync) -> Vec<(PathBuf, FileSummary)> {
    let read = files.into_par_iter().map(|path| {
        // 読めなければ、外側が `None`。
        let summary = if is_introspection(&path) {
            let summary = read(&path).and_then(|source| {
                let summary = AssertUnwindSafe(|| introspection::summarize(&source));
                catch_unwind(summary).ok().flatten()
            });
            summary.map(Some)
        } else {
            read_tree(&path).map(|tree| indexed(&tree))
        };
        done();
        let summary = match summary {
            Some(summary) => summary?,
            None if !matches!(Language::of(&path), Some(Language::Embedded(_)))
                && path.exists() =>
            {
                FileSummary {
                    is_broken: true,
                    hides_declarations: true,
                    ..FileSummary::default()
                }
            }
            None => return None,
        };
        Some((path, summary))
    });
    read.flatten().collect()
}

/// [`summarize_files`] のうち、`layout` の索引に入れるもの。
///
/// 決まった名前なだけの JSON は、introspection の結果でなければ除く。
fn read_wanted(
    layout: &Layout,
    files: Vec<PathBuf>,
    done: impl Fn() + Sync,
) -> Vec<(PathBuf, FileSummary)> {
    let mut files = summarize_files(files, done);
    files.retain(|(path, file)| {
        !file.is_broken || !is_introspection(path) || layout.is_schema(path)
    });
    files
}

/// 設定を読む。GraphQL の設定でないものは除く。
fn read_configs(paths: Vec<PathBuf>) -> Vec<Config> {
    let read = paths.into_par_iter().map(|path| {
        let source = read(&path)?;
        let config = AssertUnwindSafe(|| Config::read(&path, &source));
        catch_unwind(config).ok().flatten()
    });
    read.flatten().collect()
}

/// 使えない設定を、記録に残す。
fn report(layout: &Layout) {
    for config in layout.unreadable() {
        let path = config.path.display();
        match config.content {
            Content::Code => {
                eprintln!("ignored {path}: only JSON and YAML configurations are read")
            }
            _ => eprintln!("ignored {path}: cannot read the configuration"),
        }
    }
}

/// `layout` の索引に入れるファイルすべて。`found` は、作業フォルダーの中で見つけたもの。
fn wanted(layout: &Layout, found: Found) -> Vec<PathBuf> {
    let found = found.sources.into_iter().chain(found.json);
    let mut files: Vec<PathBuf> = found.filter(|path| layout.wants(path)).collect();
    files.extend(named(layout, |_| true));
    files.sort_unstable();
    files.dedup();
    files
}

/// 設定が指すファイルのうち、作業フォルダーを順に見ても見つからないかもしれないもの。
///
/// `is_relevant` は、パターンの始まりのディレクトリか、名前で指されたファイルを調べるか。
fn named(layout: &Layout, is_relevant: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    // シンボリックリンクでも、名前で指されていれば読む。
    let files = layout.named_files().filter(|path| is_relevant(path));
    let files = files.filter(|path| layout.wants(path) && path.is_file());
    let mut files: Vec<PathBuf> = files.map(Path::to_owned).collect();
    let outside = layout.outside().map(|pattern| pattern.base());
    let mut outside: Vec<&Path> = outside.filter(|base| is_relevant(base)).collect();
    outside.sort_unstable();
    outside.dedup();
    for base in outside.into_iter().filter(|base| base.is_dir()) {
        let Some(found) = find_below(base, MAX_OUTSIDE) else {
            eprintln!("ignored {}: too many directories", base.display());
            continue;
        };
        let found = found.sources.into_iter().chain(found.json);
        files.extend(found.filter(|path| layout.wants(path)));
    }
    files
}

/// 作業フォルダーの索引を作る。`progress` は、1 つ読むごとに、読んだ数とすべての数を渡して呼ぶ。
#[must_use]
pub fn load(folders: Folders, progress: impl Fn(usize, usize) + Sync) -> Index {
    let mut found = find_in(&folders);
    let layout = Layout::new(folders, read_configs(take(&mut found.configs)));
    report(&layout);
    let files = wanted(&layout, found);
    let (total, done) = (files.len(), AtomicUsize::new(0));
    let files = read_wanted(&layout, files, || {
        progress(done.fetch_add(1, Ordering::Relaxed) + 1, total);
    });
    Index::arranged(layout, files)
}

/// 読み直した結果。
#[derive(Debug, Default)]
pub struct Reloaded {
    /// 変わった後の、すべての設定。変わっていなければ `None`。
    pub configs: Option<Vec<Config>>,
    /// もうないものは `None`。
    pub files: Vec<(PathBuf, Option<FileSummary>)>,
}

/// `paths` を読み直す。消えたディレクトリの下のものも、除くものに入れる。
///
/// 設定が変わっていれば、新しい割り当てで要るファイルも読み、要らなくなったものを除く。
#[must_use]
pub fn reload(index: &Index, paths: &HashSet<PathBuf>) -> Reloaded {
    let layout = index.layout();
    let is_changed = |path: &Path| path.ancestors().any(|above| paths.contains(above));
    let mut found = Found::default();
    for path in paths {
        found.append(find_under(layout.folders(), path));
    }
    found.sort();
    let known = layout.configs().iter();
    let mut configs: Vec<Config> = known
        .filter(|config| !is_changed(&config.path))
        .cloned()
        .collect();
    configs.extend(read_configs(take(&mut found.configs)));
    configs.sort_by(|a, b| a.path.cmp(&b.path));
    if configs == layout.configs() {
        let found = found.sources.into_iter().chain(found.json);
        let mut files: Vec<PathBuf> = found.filter(|path| layout.wants(path)).collect();
        let is_relevant =
            |base: &Path| is_changed(base) || paths.iter().any(|path| path.starts_with(base));
        let named = named(layout, is_relevant).into_iter();
        files.extend(named.filter(|path| is_changed(path)));
        files.sort_unstable();
        files.dedup();
        return Reloaded {
            configs: None,
            files: changes(index, read_wanted(layout, files, || {}), is_changed),
        };
    }
    let layout = Layout::new(layout.folders().clone(), configs.clone());
    report(&layout);
    let files = wanted(&layout, find_in(layout.folders()));
    let (kept, files): (HashSet<PathBuf>, Vec<PathBuf>) = {
        let is_kept = |path: &PathBuf| !is_changed(path) && index.file(path).is_some();
        let (kept, files): (Vec<_>, Vec<_>) = files.into_iter().partition(is_kept);
        (kept.into_iter().collect(), files)
    };
    Reloaded {
        configs: Some(configs),
        files: changes(index, read_wanted(&layout, files, || {}), |path| {
            !kept.contains(path)
        }),
    }
}

/// 読んだファイル `read` と、`index` の中の、`is_changed` に当たるのに読めなかったもの。
fn changes(
    index: &Index,
    read: Vec<(PathBuf, FileSummary)>,
    is_changed: impl Fn(&Path) -> bool,
) -> Vec<(PathBuf, Option<FileSummary>)> {
    let found: HashSet<&Path> = read.iter().map(|(path, _)| path.as_path()).collect();
    let gone = index.files().map(|(path, _)| &**path);
    let gone = gone.filter(|path| is_changed(path) && !found.contains(path));
    let gone: Vec<_> = gone.map(|path| (path.to_owned(), None)).collect();
    let read = read.into_iter().map(|(path, file)| (path, Some(file)));
    read.chain(gone).collect()
}
