//! 作業フォルダーのファイルと設定を集めて、索引を作る。
//!
//! `.gitignore` には従わない。Lighthouse などの書き出すスキーマは、入れるよう勧められている。
//!
//! TypeScript などは、GraphQL を埋め込んだものだけを索引に入れる。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read as _;
use std::mem::take;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};

use rayon::Scope;
use rayon::prelude::*;

use crate::config::{self, Config, Content, Total};
use crate::folders::{Folders, is_skipped};
use crate::index::{FileSummary, Index, Layout, is_introspection, summarize};
use crate::introspection;
use crate::syntax::{Language, Tree};

/// 索引に入れるファイルの大きさの上限。公開されている大きなスキーマは、数 MB ある。
const MAX_SIZE: u64 = 16 * 1024 * 1024;

/// 同時に解析するファイルの大きさの合計の上限。構文木は、詰めて書いたファイルの 70 倍ほどになるので、大きな
/// ファイルがコアの数だけ重なると、メモリを使い尽くす。
const MAX_PARSED: u64 = 16 * 1024 * 1024;

/// これより小さいファイルは、[`MAX_PARSED`] に数えない。
const SMALL: u64 = 256 * 1024;

/// 同時に使う量を、上限までに抑える。上限を超えるものは、1 つだけで使う。
struct Gate {
    limit: u64,
    used: Mutex<u64>,
    freed: Condvar,
}

/// 捨てると、使った量を [`Gate`] に返す。
struct Pass<'a>(&'a Gate, u64);

impl Gate {
    fn new(limit: u64) -> Self {
        Self {
            limit,
            used: Mutex::default(),
            freed: Condvar::new(),
        }
    }

    /// 空くまで待つ。
    fn enter(&self, size: u64) -> Pass<'_> {
        let used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        let is_full = |used: &mut u64| *used > 0 && *used + size > self.limit;
        let used = self.freed.wait_while(used, is_full);
        *used.unwrap_or_else(PoisonError::into_inner) += size;
        Pass(self, size)
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        let Self(gate, size) = self;
        *gate.used.lock().unwrap_or_else(PoisonError::into_inner) -= *size;
        gate.freed.notify_all();
    }
}

/// 設定のパターンのために、作業フォルダーの外で調べる量の上限。
#[derive(Clone, Copy)]
struct Limits {
    /// 1 つの始まりの下で見る量。`../**/*.graphql` が、ホームディレクトリなどを指すこともある。
    each: usize,
    /// すべての始まりを合わせた量。
    all: usize,
    /// 設定と照合するファイルの数。同じ所を指すリンクがいくつもあれば、その数だけ数える。
    files: usize,
}

/// 量は、中のものの数。ディレクトリごとに、[`STEP`] の倍数に切り上げる。
///
/// 数万のファイルと、数千のディレクトリのあるモノレポの全体を指しても、当たらない。中身の少ないディレクトリばかり
/// でも、合わせて 6 万個ほどで、数秒のうちに諦める。
const LIMITS: Limits = Limits {
    each: 250_000,
    all: 1_000_000,
    files: 500_000,
};

const STEP: usize = 16;

/// 同じファイルを指すいくつもの名前のために写す、要約の大きさの合計の上限。1 つで 8 バイト。
const MAX_COPIED: usize = 3_000_000;

/// 一度に読む設定の数。どれも大きくても、合計を確かめる前にメモリを使い切らない。
const CONFIGS_AT_ONCE: usize = 32;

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
    // 作業フォルダーそのものが、見ないディレクトリの中にあることもある。
    !folders.iter().any(|folder| folder.starts_with(path))
        && !layout.points_to(path)
        && !layout.wants(path)
}

/// 扱うファイルか。開けば、どこにあっても答える。
#[must_use]
pub fn is_source(path: &Path) -> bool {
    Language::of(path).is_some()
}

/// 見つけたファイル。それぞれ、パスの順。
#[derive(Default)]
struct Found {
    /// GraphQL を書けるもの（ビルドの結果も含む）と、設定のほかの JSON。introspection かどうかは、まだ分からない。
    files: Vec<PathBuf>,
    /// 設定のありうるもの。
    configs: Vec<PathBuf>,
}

impl Found {
    fn add(&mut self, path: PathBuf) {
        let is_config = config::is_config(&path);
        if is_config {
            self.configs.push(path.clone());
        }
        // `codegen.ts` は、GraphQL を埋め込めるファイルでもある。
        if is_source(&path) || is_introspection(&path) && !is_config {
            self.files.push(path);
        }
    }

    fn append(&mut self, mut other: Self) {
        self.files.append(&mut other.files);
        self.configs.append(&mut other.configs);
    }

    fn sort(&mut self) {
        for files in [&mut self.files, &mut self.configs] {
            files.par_sort_unstable();
            files.dedup();
        }
    }
}

fn find_in(folders: &Folders) -> Found {
    let mut found = Found::default();
    for folder in folders.iter() {
        found.append(find_below(folder, usize::MAX).0.unwrap_or_default());
    }
    found.sort();
    found
}

fn find_under(folders: &Folders, path: &Path) -> Found {
    let mut found = Found::default();
    let mut add_below = |path| found.append(find_below(path, usize::MAX).0.unwrap_or_default());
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
/// 見た量も返す。`limit` を超えたら、途中でやめて `None`。
fn find_below(directory: &Path, limit: usize) -> (Option<Found>, usize) {
    let found = Mutex::new(Found::default());
    let count = AtomicUsize::new(0);
    let walk = Walk {
        found: &found,
        count: &count,
        limit,
    };
    rayon::scope(|scope| walk.collect(directory, scope));
    let found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
    let count = count.into_inner();
    ((count <= limit).then_some(found), count)
}

#[derive(Clone, Copy)]
struct Walk<'a> {
    found: &'a Mutex<Found>,
    /// 見た量。[`Limits`] を参照。
    count: &'a AtomicUsize,
    limit: usize,
}

impl<'scope> Walk<'scope> {
    fn collect(self, directory: &Path, scope: &Scope<'scope>) {
        let is_over = || self.count.fetch_add(STEP, Ordering::Relaxed) + STEP > self.limit;
        if is_over() {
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
        for (at, entry) in entries.flatten().enumerate() {
            if at > 0 && at % STEP == 0 && is_over() {
                return;
            }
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

/// 索引に入れるファイル。
#[derive(Default)]
struct Wanted {
    files: Vec<PathBuf>,
    /// リンクをたどって届いたファイルの、実際の場所。いくつもの名前が、同じファイルを指すことがある。
    real: HashMap<PathBuf, PathBuf>,
}

/// ファイルを並列に読んで、宣言を集める。同じファイルは、名前がいくつあっても 1 度だけ読む。
///
/// 読めないファイルと、大きすぎるファイルは、中身の分からない（`is_broken`）ものとして入れる。もうないものと、
/// GraphQL のないものは除く。読めない TypeScript なども、GraphQL があるとは限らないので除く。
/// `done` は、1 つ終わるごとに呼ぶ。
fn summarize_files(
    Wanted { files, real }: Wanted,
    done: impl Fn() + Sync,
) -> Vec<(PathBuf, FileSummary)> {
    // 読み方は、名前の方の拡張子で決まる。
    let mut names: HashMap<(&Path, Option<&OsStr>), Vec<&Path>> = HashMap::new();
    for (path, real) in &real {
        let known = names.entry((real, path.extension())).or_default();
        known.push(path);
    }
    let mut copies: HashMap<&Path, Vec<&Path>> = HashMap::new();
    for mut names in names.into_values() {
        names.sort_unstable();
        copies.insert(names[0], names.split_off(1));
    }
    let copied = AtomicUsize::new(0);
    let gate = Gate::new(MAX_PARSED);
    let is_first = |path: &PathBuf| !real.contains_key(path) || copies.contains_key(&**path);
    let files = files.into_par_iter().filter(is_first);
    let read = files.map(|path| {
        // 読めなければ、外側が `None`。
        let summary = || {
            let size = fs::metadata(&path).map_or(0, |found| found.len());
            // 大きすぎるものは、読まない。
            let _pass = (SMALL..=MAX_SIZE).contains(&size).then(|| gate.enter(size));
            if is_introspection(&path) {
                introspection::summarize(&read(&path)?).map(Some)
            } else {
                read_tree(&path).map(|tree| indexed(&tree))
            }
        };
        let summary = catch_unwind(AssertUnwindSafe(summary)).ok().flatten();
        let copies = copies.get(&*path).map_or(&[][..], Vec::as_slice);
        (0..=copies.len()).for_each(|_| done());
        let unknown = || FileSummary {
            is_broken: true,
            hides_declarations: true,
            ..FileSummary::default()
        };
        let summary = match summary {
            Some(summary) => summary?,
            None if !matches!(Language::of(&path), Some(Language::Embedded(_)))
                && path.exists() =>
            {
                unknown()
            }
            None => return None,
        };
        let (declared, queries) = summary.sizes();
        let copy = |path: &&Path| {
            // 中身がなくても、ファイルごとに要る分がある。
            let size = 20 + declared + queries;
            let is_over = copied.fetch_add(size, Ordering::Relaxed) + size > MAX_COPIED;
            let summary = if is_over { unknown() } else { summary.clone() };
            (path.to_path_buf(), summary)
        };
        let mut found: Vec<_> = copies.iter().map(copy).collect();
        found.push((path, summary));
        Some(found)
    });
    read.flatten().flatten_iter().collect()
}

/// [`summarize_files`] のうち、`layout` の索引に入れるもの。
///
/// 決まった名前なだけの JSON は、introspection の結果でなければ除く。
fn read_wanted(
    layout: &Layout,
    files: Wanted,
    done: impl Fn() + Sync,
) -> Vec<(PathBuf, FileSummary)> {
    let mut files = summarize_files(files, done);
    files.retain(|(path, file)| {
        !file.is_broken || !is_introspection(path) || layout.is_schema(path)
    });
    files
}

/// `configs` に、読んだ設定を加える。GraphQL の設定でないものは除く。
fn read_configs(mut configs: Vec<Config>, paths: &[PathBuf]) -> Vec<Config> {
    let mut total = Total::default();
    configs.iter_mut().for_each(|config| total.add(config));
    for paths in paths.chunks(CONFIGS_AT_ONCE) {
        let read = paths.par_iter().map(|path| {
            let source = read(path)?;
            let config = AssertUnwindSafe(|| Config::read(path, &source));
            catch_unwind(config).ok().flatten()
        });
        let mut read: Vec<Config> = read.flatten().collect();
        read.iter_mut().for_each(|config| total.add(config));
        configs.append(&mut read);
    }
    configs
}

/// 使えない設定を、記録に残す。
fn report(layout: &Layout) {
    for config in layout.unreadable() {
        let path = config.path.display();
        match config.content {
            Content::Code => {
                eprintln!("ignored {path}: only JSON and YAML configurations are read")
            }
            // 数が多いので、まとめて記録する。
            Content::Excess => {}
            _ => eprintln!("ignored {path}: cannot read the configuration"),
        }
    }
    let excess = layout.configs().iter();
    let excess = excess.filter(|config| config.content == Content::Excess);
    let (configs, projects) = (excess.count(), layout.crowded());
    if configs + projects > 0 {
        eprintln!(
            "ignored {configs} configurations and {projects} projects: too many projects or patterns"
        );
    }
}

/// `layout` の索引に入れるファイルすべて。`found` は、作業フォルダーの中で見つけたもの。
///
/// 広すぎて調べなかった、パターンの始まりも返す。
fn wanted(layout: &Layout, found: Found) -> (Wanted, Vec<PathBuf>) {
    let (mut wanted, skipped) = named(layout, |_| true, LIMITS);
    wanted.add(only_wanted(layout, found.files));
    (wanted, skipped)
}

/// `files` のうち、`layout` の索引に入れるもの。
fn only_wanted(layout: &Layout, mut files: Vec<PathBuf>) -> Vec<PathBuf> {
    let wants: Vec<bool> = files.par_iter().map(|path| layout.wants(path)).collect();
    let mut wants = wants.into_iter();
    files.retain(|_| wants.next().unwrap_or_default());
    files
}

impl Wanted {
    fn add(&mut self, mut files: Vec<PathBuf>) {
        self.files.append(&mut files);
        self.files.par_sort_unstable();
        self.files.dedup();
    }
}

/// 設定が指すファイルのうち、作業フォルダーを順に見ても見つからないかもしれないもの。
///
/// `is_relevant` は、パターンの始まりのディレクトリか、名前で指されたファイルを調べるか。広すぎて調べなかった
/// 始まりも返す。
fn named(
    layout: &Layout,
    is_relevant: impl Fn(&Path) -> bool,
    limits: Limits,
) -> (Wanted, Vec<PathBuf>) {
    let mut wanted = Wanted::default();
    let mut left = limits.files;
    let mut add = |path: PathBuf, real: PathBuf| {
        if path != real {
            wanted.real.insert(path.clone(), real);
        }
        wanted.files.push(path);
    };
    // シンボリックリンクでも、名前で指されていれば読む。
    let files = layout.named_files().filter(|path| is_relevant(path));
    let files = files.filter(|path| path.is_file()).map(Path::to_owned);
    for path in only_wanted(layout, files.collect()) {
        let real = path.canonicalize().unwrap_or_else(|_| path.clone());
        add(path, real);
    }

    // 同じ場所を指すリンクが、いくつあっても 1 度だけ見る。
    let bases: HashSet<&Path> = layout.outside().filter(|base| is_relevant(base)).collect();
    let mut places: BTreeMap<PathBuf, Vec<&Path>> = BTreeMap::new();
    for base in bases.into_iter().filter(|base| base.is_dir()) {
        let place = base.canonicalize().unwrap_or_else(|_| base.to_owned());
        places.entry(place).or_default().push(base);
    }
    let mut unseen = limits.all;
    let mut skipped = Vec::new();
    for (place, bases) in places {
        let (found, seen) = find_below(&place, limits.each.min(unseen));
        unseen = unseen.saturating_sub(seen);
        let Some(found) = found else {
            skipped.extend(bases.into_iter().map(Path::to_owned));
            continue;
        };
        let renamed = |file: &Path, from: &Path, to: &Path| {
            file.strip_prefix(from)
                .map_or_else(|_| file.to_owned(), |inner| to.join(inner))
        };
        for base in bases {
            let Some(rest) = left.checked_sub(found.files.len()) else {
                skipped.push(base.to_owned());
                continue;
            };
            left = rest;
            let files = found.files.iter().map(|file| renamed(file, &place, base));
            for path in only_wanted(layout, files.collect()) {
                let real = renamed(&path, base, &place);
                add(path, real);
            }
        }
    }
    skipped.sort_unstable();
    if let Some(first) = skipped.first() {
        let (first, others) = (first.display(), skipped.len() - 1);
        eprintln!("ignored {first} and {others} other directories: too many files");
    }
    wanted.add(Vec::new());
    (wanted, skipped)
}

/// 作業フォルダーの索引を作る。`progress` は、1 つ読むごとに、読んだ数とすべての数を渡して呼ぶ。
#[must_use]
pub fn load(folders: Folders, progress: impl Fn(usize, usize) + Sync) -> Index {
    let mut found = find_in(&folders);
    let layout = Layout::new(folders, read_configs(Vec::new(), &take(&mut found.configs)));
    report(&layout);
    let (files, skipped) = wanted(&layout, found);
    let (total, done) = (files.files.len(), AtomicUsize::new(0));
    let files = read_wanted(&layout, files, || {
        progress(done.fetch_add(1, Ordering::Relaxed) + 1, total);
    });
    let mut index = Index::arranged(layout, files);
    index.skip(&skipped);
    index
}

/// 読み直した結果。
#[derive(Debug, Default)]
pub struct Reloaded {
    /// 変わった後の、すべての設定。変わっていなければ `None`。
    pub configs: Option<Vec<Config>>,
    /// もうないものは `None`。
    pub files: Vec<(PathBuf, Option<FileSummary>)>,
    /// 広すぎて調べなかった、設定のパターンの始まり。[`Index::skip`] に渡す。
    pub skipped: Vec<PathBuf>,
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
    // 多すぎて使わなかった設定は、ほかの設定が減れば使える。
    let (excess, known): (Vec<&Config>, Vec<&Config>) = layout
        .configs()
        .iter()
        .filter(|config| !is_changed(&config.path))
        .partition(|config| config.content == Content::Excess);
    let excess = excess.into_iter().map(|config| config.path.clone());
    found.configs.extend(excess);
    found.sort();
    let known = known.into_iter().cloned().collect();
    let mut configs = read_configs(known, &take(&mut found.configs));
    configs.sort_by(|a, b| a.path.cmp(&b.path));
    if configs == layout.configs() {
        let files = only_wanted(layout, found.files);
        let above: HashSet<&Path> = paths.iter().flat_map(|path| path.ancestors()).collect();
        let is_relevant = |base: &Path| is_changed(base) || above.contains(base);
        let (mut wanted, skipped) = named(layout, is_relevant, LIMITS);
        wanted.files.retain(|path| is_changed(path));
        wanted.real.retain(|path, _| is_changed(path));
        wanted.add(files);
        return Reloaded {
            configs: None,
            files: changes(index, read_wanted(layout, wanted, || {}), is_changed),
            skipped,
        };
    }
    let layout = Layout::new(layout.folders().clone(), configs.clone());
    report(&layout);
    let (mut files, skipped) = wanted(&layout, find_in(layout.folders()));
    let is_kept = |path: &PathBuf| !is_changed(path) && index.file(path).is_some();
    let (kept, new): (Vec<_>, Vec<_>) = take(&mut files.files).into_iter().partition(is_kept);
    let kept: HashSet<PathBuf> = kept.into_iter().collect();
    files.files = new;
    files.real.retain(|path, _| !kept.contains(path));
    Reloaded {
        configs: Some(configs),
        files: changes(index, read_wanted(&layout, files, || {}), |path| {
            !kept.contains(path)
        }),
        skipped,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_files_are_parsed_within_a_total_size() {
        let gate = Gate::new(10);
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for at in 0..40 {
                let (gate, now, most) = (&gate, &now, &most);
                // 上限を超えるものも、いつまでも待たせない。
                let size = [4, 6, 25][at % 3];
                scope.spawn(move || {
                    let _pass = gate.enter(size as u64);
                    let used = now.fetch_add(size, Ordering::SeqCst) + size;
                    most.fetch_max(if used == 25 { 0 } else { used }, Ordering::SeqCst);
                    std::thread::yield_now();
                    now.fetch_sub(size, Ordering::SeqCst);
                });
            }
        });
        assert!(most.into_inner() <= 10);
        assert_eq!(*gate.used.lock().unwrap(), 0);
    }

    /// 作業フォルダーの外が広すぎれば、途中でやめて、どの名前で指したものも調べなかったことにする。
    #[test]
    fn wide_directories_outside_the_folder_are_given_up() {
        // `cargo test` が単体テストに渡すのは、マニフェストのディレクトリだけ。
        let root = std::env::temp_dir().join(format!("gql-taso-lsp-wide-{}", std::process::id()));
        for name in ["repo", "wide/a", "wide/b", "small"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        for at in 0..STEP * 4 {
            fs::write(root.join(format!("wide/a/{at}.graphql")), "{ a }").unwrap();
        }
        fs::write(root.join("small/s.graphql"), "type Query { a: Int }").unwrap();
        let repo = root.join("repo");
        let source = "schema: ../small/*.graphql\ndocuments: ['../wide/**/*.graphql', '../wide/a/*.graphql']";
        let config = Config::read(&repo.join(".graphqlrc"), source).unwrap();
        let layout = Layout::new(Folders::new([&repo]), vec![config]);
        let named = |each, all, files| named(&layout, |_| true, Limits { each, all, files });
        let count = STEP * 4;
        let (wanted, skipped) = named(usize::MAX, usize::MAX, usize::MAX);
        assert_eq!((wanted.files.len(), skipped.len()), (count + 1, 0));
        // `wide` は `wide/a` を含むので、先に諦める。
        let (wide, narrow) = (root.join("wide"), root.join("wide/a"));
        let both = vec![wide.clone(), narrow];
        assert_eq!(named(count, usize::MAX, usize::MAX).1, [&*wide]);
        assert_eq!(named(STEP, usize::MAX, usize::MAX).1, both);
        assert_eq!(named(usize::MAX, STEP * 3, usize::MAX).1, both);
        assert_eq!(named(usize::MAX, usize::MAX, count).1.len(), 2);

        let (files, skipped) = named(STEP, usize::MAX, usize::MAX);
        let mut index = Index::arranged(layout.clone(), read_wanted(&layout, files, || {}));
        let query = repo.join("q.graphql");
        assert!(index.schema(&query).is_closed() && index.schema(&query).has_all_fragments());
        index.skip(&skipped);
        let schema = index.schema(&query);
        assert!(schema.ty("Query").is_some());
        assert!(!schema.is_closed() && !schema.has_all_fragments() && !schema.has_all_uses());
        fs::remove_dir_all(&root).unwrap();
    }
}
