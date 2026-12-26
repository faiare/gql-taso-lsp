//! 補完の時間と候補の数を書き出す。
//!
//! `cargo run --release --example complete -- <ディレクトリ> <足すコード>...`
//!
//! コードの `$0` がカーソル。なければ終わり。`@<ファイル>` なら、そのファイルの終わりにカーソルを置く。
//! 索引を作る時間は含まない。

use std::env;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use gql_taso_lsp::completion::{Request, complete};
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{BUILTIN, BUILTIN_SOURCE, Index, summarize};
use gql_taso_lsp::project::{read, read_tree, source_files_in, summarize_files};
use gql_taso_lsp::sources::Sources;
use gql_taso_lsp::syntax::{Language, Tree};

const TIMES: u32 = 50;

struct Disk;

impl Sources for Disk {
    fn text(&self, path: &Path) -> Option<Arc<str>> {
        if path == Path::new(BUILTIN) {
            return Some(BUILTIN_SOURCE.into());
        }
        read(path).map(Into::into)
    }

    fn tree(&self, path: &Path) -> Option<Arc<Tree>> {
        read_tree(path).map(Arc::new)
    }
}

fn main() {
    let mut arguments = env::args().skip(1);
    let directory = PathBuf::from(arguments.next().expect("ディレクトリがない"));
    let folders = Folders::new([directory.clone()]);
    let files = source_files_in(&folders);
    let index = Index::new(folders, summarize_files(files, || {}));
    for code in arguments {
        let (path, code) = match code.strip_prefix('@') {
            Some(file) => (file.into(), read(Path::new(file)).expect("読めない")),
            None => (directory.join("taso_complete.graphql"), code.clone()),
        };
        let offset = code.find("$0").unwrap_or(code.len());
        let tree = Tree::parse(code.replacen("$0", "", 1), Language::GraphQl);
        let mut index = index.clone();
        index.set(&path, summarize(&tree));
        let request = Request {
            schema: index.schema(&path),
            sources: &Disk,
            path: &path,
            tree: &tree,
            offset: u32::try_from(offset).unwrap_or(u32::MAX),
        };
        let start = Instant::now();
        for _ in 0..TIMES {
            black_box(complete(black_box(&request)));
        }
        let each = start.elapsed() / TIMES;
        let found = complete(&request);
        let first = found.items.iter().take(5).map(|item| &*item.label);
        let first = first.collect::<Vec<_>>().join(" ");
        let (count, more) = (found.items.len(), found.is_incomplete);
        let end = code.len().saturating_sub(40);
        let end = code.get(end..).unwrap_or_default().replace('\n', " ");
        println!("{each:?}: {count} items (more: {more}): {first} … | {end}");
    }
}
