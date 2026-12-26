//! ファイルの収集と読み直し。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::Index;
use gql_taso_lsp::project::{load, reload};

fn root(name: &str, files: &[&str]) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("project")
        .join(name);
    fs::remove_dir_all(&root).ok();
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "type A { a: Int }").unwrap();
    }
    root
}

/// 作業フォルダー `folders` の索引に入るファイル。
fn loaded(folders: &Folders) -> Vec<PathBuf> {
    let index = load(folders.clone(), |_, _| {});
    index.files().map(|(path, _)| path.to_path_buf()).collect()
}

/// `path` が変わったときに、索引に入れるファイル。
fn reloaded(folders: &Folders, path: PathBuf) -> Vec<PathBuf> {
    let index = Index::new(folders.clone(), Vec::new());
    let files = reload(&index, &HashSet::from([path])).files.into_iter();
    files.map(|(path, _)| path).collect()
}

fn names(root: &Path, files: &[PathBuf]) -> Vec<String> {
    let names = files.iter().map(|path| path.strip_prefix(root).unwrap());
    names
        .map(|name| name.to_str().unwrap().to_owned())
        .collect()
}

#[test]
fn dependencies_and_hidden_directories_are_skipped() {
    let files = [
        "a.graphql",
        "b/c.gql",
        "b/d.graphqls",
        "b/e.txt",
        "node_modules/f.graphql",
        "b/vendor/g.graphql",
        ".git/h.graphql",
    ];
    let root = root("skipped", &files);
    fs::write(root.join(".gitignore"), "a.graphql\n").unwrap();
    let folders = Folders::new([&root]);
    let expected = ["a.graphql", "b/c.gql", "b/d.graphqls"];
    assert_eq!(names(&root, &loaded(&folders)), expected);
    let under = |name: &str| names(&root, &reloaded(&folders, root.join(name)));
    assert_eq!(under(""), expected);
    assert_eq!(under("b"), ["b/c.gql", "b/d.graphqls"]);
    assert_eq!(under("a.graphql"), ["a.graphql"]);
    for name in [
        "node_modules",
        "node_modules/f.graphql",
        "b/vendor/g.graphql",
        "b/e.txt",
        "none",
    ] {
        assert!(under(name).is_empty(), "{name}");
    }
    assert!(reloaded(&folders, "/other/a.graphql".into()).is_empty());
    // 見ないディレクトリの中でも、作業フォルダーそのものなら見る。
    let inner = Folders::new([root.join("node_modules"), root.clone()]);
    assert_eq!(loaded(&inner).len(), 4);
}

#[test]
fn files_that_disappeared_are_removed() {
    let root = root("reloaded", &["a.graphql", "b/c.graphql", "b/d.graphql"]);
    let folders = Folders::new([&root]);
    let index = load(folders, |_, _| {});
    fs::remove_file(root.join("b/c.graphql")).unwrap();
    let paths = HashSet::from([root.join("b"), root.join("a.graphql")]);
    let reloaded = reload(&index, &paths);
    assert!(reloaded.configs.is_none());
    let changes = reloaded.files;
    let mut changes: Vec<_> = changes
        .iter()
        .map(|(path, file)| {
            (
                names(&root, std::slice::from_ref(path)).remove(0),
                file.is_some(),
            )
        })
        .collect();
    changes.sort();
    let expected = [
        ("a.graphql", true),
        ("b/c.graphql", false),
        ("b/d.graphql", true),
    ];
    assert_eq!(
        changes,
        expected.map(|(name, is_left)| (name.to_owned(), is_left))
    );
}
