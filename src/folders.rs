//! 作業フォルダー。片方がもう片方の中にあってもよい。

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::syntax::Language;

/// 中を見ないディレクトリ。依存パッケージと、作り直せるもの。ほかに、`.` で始まるものも見ない。
const SKIPPED: [&str; 3] = ["node_modules", "vendor", "target"];

/// ビルドの結果を置くディレクトリ。中の `.js` は、束ねたものか、元のファイルの写し。
///
/// 元と同じ操作が重なるうえ、大きいので見ない。スキーマはここにだけ書き出すこともあるので、`.graphql` は見る。
const OUTPUTS: [&str; 4] = ["build", "coverage", "dist", "out"];

/// 設定で名指ししない限り、中を見ないディレクトリの名前か。
#[must_use]
pub fn is_skipped(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with('.') || SKIPPED.contains(&&*name)
}

/// 相手の並べた順の、作業フォルダー。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folders(Arc<[PathBuf]>);

impl Folders {
    /// 同じものは 1 つにする。
    pub fn new(paths: impl IntoIterator<Item = impl Into<PathBuf>>) -> Self {
        let mut folders: Vec<PathBuf> = Vec::new();
        for path in paths {
            let path = path.into();
            if !folders.contains(&path) {
                folders.push(path);
            }
        }
        Self(folders.into())
    }

    pub fn iter(&self) -> impl Iterator<Item = &Path> {
        self.0.iter().map(PathBuf::as_path)
    }

    /// `path` の属するフォルダーと、そこからのパス。重なっていれば、いちばん内側のもの。
    #[must_use]
    pub fn split<'a>(&'a self, path: &'a Path) -> Option<(&'a Path, &'a Path)> {
        let containing = self
            .iter()
            .filter_map(|folder| Some((folder, path.strip_prefix(folder).ok()?)));
        containing.min_by_key(|(_, inner)| inner.as_os_str().len())
    }

    /// `path` が、どれかのフォルダーの中で、中を見ないディレクトリの外にあるか。
    ///
    /// 外側のフォルダーの、見ないディレクトリの中でも、作業フォルダーそのものの中なら見る。
    #[must_use]
    pub fn shows(&self, path: &Path) -> bool {
        self.split(path).is_some_and(|(_, inner)| {
            let mut above = inner.parent().into_iter().flatten();
            !above.any(is_skipped)
        })
    }

    /// `path` が、設定になくても索引に入れるファイルか。
    #[must_use]
    pub fn collects(&self, path: &Path) -> bool {
        let is_shown = || self.shows(path);
        match Language::of(path) {
            Some(Language::GraphQl) => is_shown(),
            Some(Language::Embedded(_)) => {
                // `a.min.js` は、縮めた写し。
                let stem = path.file_stem().map(Path::new);
                let is_minified = stem.and_then(Path::extension) == Some(OsStr::new("min"));
                let inner = self.split(path).and_then(|(_, inner)| inner.parent());
                let mut above = inner.into_iter().flatten();
                let is_output = above.any(|name| OUTPUTS.iter().any(|output| name == *output));
                !is_minified && !is_output && is_shown()
            }
            None => false,
        }
    }

    /// `removed` を除いて、`added` を加えたもの。
    #[must_use]
    pub fn changed(&self, removed: &[PathBuf], added: &[PathBuf]) -> Self {
        let kept = self.0.iter().filter(|folder| !removed.contains(folder));
        Self::new(kept.chain(added))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_belongs_to_the_innermost_folder() {
        let folders = Folders::new(["/a", "/a/b/", "/ab", "/a"]);
        assert_eq!(folders.iter().count(), 3);
        let split = |path: &str| {
            let (folder, inner) = folders.split(Path::new(path))?;
            Some((folder.to_owned(), inner.to_owned()))
        };
        let pair = |folder: &str, inner: &str| Some((folder.into(), inner.into()));
        assert_eq!(split("/a/c.graphql"), pair("/a", "c.graphql"));
        assert_eq!(split("/a/b/c.graphql"), pair("/a/b", "c.graphql"));
        assert_eq!(split("/ab/c.graphql"), pair("/ab", "c.graphql"));
        assert_eq!(split("/abc/c.graphql"), None);
    }

    #[test]
    fn folders_are_added_and_removed() {
        let folders = Folders::new(["/a", "/b"]);
        let changed = folders.changed(&["/a/".into(), "/none".into()], &["/b".into(), "/c".into()]);
        assert_eq!(changed, Folders::new(["/b", "/c"]));
        assert_eq!(folders.changed(&[], &["/a".into()]), folders);
    }
}
