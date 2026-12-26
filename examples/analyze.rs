//! 実際のプロジェクトを読み、時間と誤りを書き出す。
//!
//! `cargo run --release --example analyze -- [--errors] <ディレクトリ>...`
//!
//! 速度を比べるときは、`/usr/bin/time -l` の命令数を見る。

use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gql_taso_lsp::diagnostics::diagnose;
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::Schema;
use gql_taso_lsp::locale::Locale;
use gql_taso_lsp::project::{load, read_tree};

fn main() {
    let (options, directories): (Vec<_>, Vec<_>) = env::args()
        .skip(1)
        .partition(|argument| argument.starts_with("--"));
    let shows_errors = options.iter().any(|option| option == "--errors");
    for directory in directories {
        let folders = Folders::new([PathBuf::from(&directory)]);
        let start = Instant::now();
        let index = load(folders, |_, _| {});
        let count = index.files().count();
        let indexed = start.elapsed();
        let start = Instant::now();
        let mut errors = 0;
        for (path, _) in index.files() {
            let Some(tree) = read_tree(path) else {
                continue;
            };
            let found = diagnose(&tree, Locale::English);
            errors += found.len();
            for error in found.iter().filter(|_| shows_errors) {
                let before = &tree.source[..error.range.start as usize];
                let line = before.matches('\n').count() + 1;
                let (code, message) = (error.code, &error.message);
                println!("{}:{line}: [{code}] {message}", path.display());
            }
        }
        let checked = start.elapsed();
        // スキーマごとの、ファイルと型の数。
        let mut schemas: Vec<(&Arc<Schema>, usize)> = Vec::new();
        for (path, _) in index.files() {
            let schema = index.schema(path);
            match schemas
                .iter_mut()
                .find(|(known, _)| Arc::ptr_eq(known, schema))
            {
                Some((_, count)) => *count += 1,
                None => schemas.push((schema, 1)),
            }
        }
        for (schema, count) in schemas {
            let types = schema.types().filter(|entry| !entry.is_builtin()).count();
            println!(
                "  {count} files, {types} types, configured: {}, closed: {}",
                schema.is_configured(),
                schema.is_closed()
            );
        }
        println!("{directory}: {count} files, index {indexed:?}, {errors} errors in {checked:?}");
    }
}
