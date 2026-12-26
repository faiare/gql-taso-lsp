//! 標準入力の JSON（ファイルの名前と中身の組の配列）のそれぞれを 1 つのプロジェクトとして調べ、
//! 見つけた誤りをファイルごとに `[code, 始まり, 終わり]` の配列で書き出す。
//!
//! 公式の実装との突き合わせ（`tools/oracle/rules.mjs`）に使う。

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gql_taso_lsp::diagnostics::{Target, diagnose};
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{BUILTIN, BUILTIN_SOURCE, Index, summarize};
use gql_taso_lsp::locale::Locale;
use gql_taso_lsp::sources::Sources;
use gql_taso_lsp::syntax::{Language, Tree};
use rayon::prelude::*;

/// ファイルごとの、`[code, 始まり, 終わり]`。
type Found = BTreeMap<String, Vec<(&'static str, u32, u32)>>;

struct Files(HashMap<PathBuf, Arc<Tree>>);

impl Sources for Files {
    fn text(&self, path: &Path) -> Option<Arc<str>> {
        Some(self.0.get(path)?.source.clone())
    }

    fn tree(&self, path: &Path) -> Option<Arc<Tree>> {
        self.0.get(path).cloned()
    }
}

fn main() {
    let projects: Vec<BTreeMap<String, String>> =
        serde_json::from_reader(io::stdin().lock()).unwrap();
    let found = projects.into_par_iter().map(|project| {
        let parse = |text: &str| Arc::new(Tree::parse(text, Language::GraphQl));
        let root = Path::new("/p");
        let files: Vec<(&String, Arc<Tree>)> = project
            .iter()
            .map(|(name, text)| (name, parse(text)))
            .collect();
        let summaries = files.iter();
        let summaries = summaries.map(|(name, tree)| (root.join(name), summarize(tree)));
        let index = Index::new(Folders::new([root]), summaries.collect());
        let trees = files
            .iter()
            .map(|(name, tree)| (root.join(name), tree.clone()));
        let mut trees: HashMap<PathBuf, Arc<Tree>> = trees.collect();
        trees.insert(BUILTIN.into(), parse(BUILTIN_SOURCE));
        let sources = Files(trees);
        let found = files.iter().map(|(name, tree)| {
            let path = root.join(name);
            let target = Target {
                path: &path,
                tree,
                schema: index.schema(&path),
                sources: &sources,
            };
            let found = diagnose(target, Locale::English, &AtomicBool::new(false));
            let found = found
                .iter()
                .map(|one| (one.code, one.range.start, one.range.end));
            ((*name).clone(), found.collect())
        });
        found.collect()
    });
    let found: Vec<Found> = found.collect();
    println!("{}", serde_json::json!(found));
}
