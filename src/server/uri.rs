//! 文書の URI と、索引などで使う名前（パス）の対応。
//!
//! `file:` の文書の名前は、ディスクのパス。ほかの文書（保存していないものなど）の名前は、URI の `/` を NUL に
//! 替え、書き方の決まる拡張子を付けたもの。NUL はディスクのパスにも URI にも書けないので、どのファイルとも
//! 重ならず、読もうとしても必ず失敗する。`/` で始まらないので、どのディレクトリの中でもない。

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use lsp_types::Uri;

/// 絶対パスの URI。
///
/// 使う側（Taso Code）は URI を文字列で比べるので、同じく unreserved と `/` のほかをすべて
/// `%XX` にする。
pub fn from_path(path: &Path) -> Option<Uri> {
    if !path.is_absolute() {
        return None;
    }
    let path = path.to_str()?;
    let path = if cfg!(windows) {
        with_slashes(path)?
    } else {
        path.to_owned()
    };
    let mut uri = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").ok()?;
        }
    }
    uri.parse().ok()
}

/// Windows のパス `C:\a` を、URI に書く `/C:/a` にしたもの。
///
/// 共有フォルダーなど、`\\` で始まるものは `None`。URI では、ホストを書くことになる。
fn with_slashes(path: &str) -> Option<String> {
    (!path.starts_with(r"\\")).then(|| format!("/{}", path.replace('\\', "/")))
}

/// [`with_slashes`] の逆。区切りは `/` のまま。Windows では、どちらで書いても同じパスになる。
fn without_slash(path: &str) -> &str {
    match path.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => &path[1..],
        _ => path,
    }
}

/// `languageId` と、その言語で開いた `file:` でない文書の名前の終わり。
const LANGUAGES: [(&str, &str); 7] = [
    ("graphql", "\0.graphql"),
    ("typescript", "\0.ts"),
    ("typescriptreact", "\0.tsx"),
    ("javascript", "\0.js"),
    ("javascriptreact", "\0.jsx"),
    ("vue", "\0.vue"),
    ("svelte", "\0.svelte"),
];

/// `language` の文書として開いたものの名前。扱わないものは `None`。
///
/// `file:` では、言語をパスで決める。
pub fn opened(uri: &Uri, language: &str) -> Option<PathBuf> {
    if is_file(uri) {
        return to_path(uri);
    }
    let mut languages = LANGUAGES.iter();
    let (_, end) = languages.find(|(known, _)| *known == language)?;
    Some(named(uri, end))
}

/// `uri` の指す文書の名前。`file:` でないものは、開いている（`is_open`）ときだけ。
pub fn name(uri: &Uri, is_open: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if is_file(uri) {
        return to_path(uri);
    }
    let mut names = LANGUAGES.iter().map(|(_, end)| named(uri, end));
    names.find(|name| is_open(name))
}

fn is_file(uri: &Uri) -> bool {
    let scheme = uri.as_str().split(':').next();
    scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case("file"))
}

fn named(uri: &Uri, end: &str) -> PathBuf {
    let name = uri.as_str().replace('/', "\0");
    PathBuf::from(name + end)
}

/// 利用者に見せる文の中の名前を、もとの URI に戻したもの。
pub fn readable(text: &str) -> String {
    let ends = LANGUAGES.iter().map(|(_, end)| end);
    // `\0.ts` は `\0.tsx` の一部。長い方を先に除く。
    let mut ends: Vec<_> = ends.collect();
    ends.sort_by_key(|end| std::cmp::Reverse(end.len()));
    let text = ends
        .into_iter()
        .fold(text.to_owned(), |text, end| text.replace(end, ""));
    text.replace('\0', "/")
}

/// `file://` の URI のパス。ほかのスキームと、ホストの付いたものは `None`。
pub fn to_path(uri: &Uri) -> Option<PathBuf> {
    let encoded = uri.as_str().strip_prefix("file://")?;
    if !encoded.starts_with('/') {
        return None;
    }
    let mut path = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.bytes();
    while let Some(byte) = bytes.next() {
        path.push(if byte == b'%' {
            let mut digit = || char::from(bytes.next()?).to_digit(16);
            u8::try_from(digit()? * 16 + digit()?).ok()?
        } else {
            byte
        });
    }
    let path = String::from_utf8(path).ok()?;
    Some(if cfg!(windows) {
        without_slash(&path).into()
    } else {
        path.into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::Language;

    #[test]
    fn paths_round_trip() {
        let root = if cfg!(windows) { "C:/" } else { "/" };
        let path = Path::new(root).join("a b/日本/c#(1)%.graphql");
        let uri = from_path(&path).unwrap();
        let drive = if cfg!(windows) { "/C%3A" } else { "" };
        assert_eq!(
            uri.as_str(),
            format!("file://{drive}/a%20b/%E6%97%A5%E6%9C%AC/c%23%281%29%25.graphql")
        );
        assert_eq!(to_path(&uri).unwrap(), path);
    }

    #[test]
    fn paths_of_windows_are_written_with_slashes() {
        assert_eq!(with_slashes(r"C:\a b\c").as_deref(), Some("/C:/a b/c"));
        assert_eq!(with_slashes(r"\\host\a"), None);
        for (written, expected) in [("/c:/a", "c:/a"), ("/a/c:/b", "/a/c:/b"), ("/a", "/a")] {
            assert_eq!(without_slash(written), expected);
        }
    }

    #[test]
    fn other_documents_have_names_that_no_file_has() {
        let parsed = |uri: &str| -> Uri { uri.parse().unwrap() };
        let mut names = Vec::new();
        for uri in [
            "untitled:Untitled-1",
            "untitled:/p/vendor/a.graphql",
            "untitled:/p//vendor/a.graphql",
            "untitled:%2Fp/vendor/a.graphql",
            "git:/p/a.graphql?ref=~#1",
        ] {
            let uri = parsed(uri);
            for (language, _) in LANGUAGES {
                let name = opened(&uri, language).unwrap();
                assert!(name.is_relative() && name.iter().count() == 1, "{name:?}");
                assert!(std::fs::read(&name).is_err());
                let is_graphql = Language::of(&name).unwrap() == Language::GraphQl;
                assert_eq!(is_graphql, language == "graphql");
                assert_eq!(super::name(&uri, |open| open == name).as_ref(), Some(&name));
                let shown = readable(&format!("{} を読めない", name.display()));
                assert_eq!(shown, format!("{} を読めない", uri.as_str()));
                names.push(name);
            }
            assert_eq!(opened(&uri, "plaintext"), None);
            assert_eq!(super::name(&uri, |_| false), None);
        }
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count);
    }

    #[test]
    fn the_path_decides_the_language_of_files() {
        let uri = "file:///a/b.graphql".parse().unwrap();
        assert_eq!(opened(&uri, "plaintext"), Some("/a/b.graphql".into()));
        assert_eq!(name(&uri, |_| false), Some("/a/b.graphql".into()));
        for uri in ["file://host/a.graphql", "FILE:a.graphql"] {
            assert_eq!(opened(&uri.parse().unwrap(), "graphql"), None, "{uri}");
        }
    }

    #[test]
    fn only_local_files_have_paths() {
        assert!(from_path(Path::new("a.graphql")).is_none());
        for uri in [
            "untitled:Untitled-1",
            "https://example.com/a",
            "file://host/a",
        ] {
            assert!(to_path(&uri.parse().unwrap()).is_none(), "{uri}");
        }
    }
}
