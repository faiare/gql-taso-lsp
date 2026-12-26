//! 設定に書かれた、ファイルのパターン。
//!
//! `**`・`*`・`?`・`[…]`・`{a,b}` を読む。`!(a)` などの拡張の書き方は読めないものとし、当たるファイルを
//! 推測しない。

use std::borrow::Cow;
use std::mem::take;
use std::path::{Component, Path, PathBuf};

use crate::folders::is_skipped;

/// 1 つのパターンの長さの上限（バイト）。
const MAX_LENGTH: usize = 4096;

/// `{a,b}` を開いた数の上限。
const MAX_ALTERNATIVES: usize = 256;

/// `{…}` を開いた後の、1 つのパターン。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Pattern {
    /// 初めの `*` などより前の、決まったディレクトリ。`rest` が空なら、ファイルそのもの。
    base: PathBuf,
    rest: Box<[Segment]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Segment {
    /// `**`。いくつのディレクトリにも当たる。
    Any,
    Name(Box<[Token]>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Token {
    /// 続く普通の文字。空にはならない。
    Text(Box<str>),
    /// `?`
    Single,
    /// `*`
    Many,
    /// `[a-z]` と `[!a-z]`。
    Class {
        is_negated: bool,
        ranges: Box<[(char, char)]>,
    },
}

/// `directory` から見た `text` のパターン。読めない書き方なら `None`。
#[must_use]
pub fn parse(directory: &Path, text: &str) -> Option<Vec<Pattern>> {
    let expanded = expand(text)?;
    expanded.iter().map(|text| read(directory, text)).collect()
}

/// `{a,b}` を開いたもの。
fn expand(text: &str) -> Option<Vec<String>> {
    if text.len() > MAX_LENGTH {
        return None;
    }
    let mut found = Vec::new();
    let mut left = vec![text.to_owned()];
    while let Some(text) = left.pop() {
        let Some((start, end, commas)) = braces(&text)? else {
            found.push(text);
            continue;
        };
        let mut from = start + 1;
        for to in commas.into_iter().chain([end]) {
            left.push([&text[..start], &text[from..to], &text[end + 1..]].concat());
            from = to + 1;
        }
        if found.len() + left.len() > MAX_ALTERNATIVES {
            return None;
        }
    }
    Some(found)
}

/// 初めの `{…}` の、始まりと終わりと、すぐ内側の `,` の位置。
///
/// 閉じていないものと、選ぶもののないもの（`{a}`・`{1..3}`）は、読めない。
#[allow(clippy::type_complexity, reason = "すぐ上の 1 か所だけで使う")]
fn braces(text: &str) -> Option<Option<(usize, usize, Vec<usize>)>> {
    let mut start = None;
    let mut depth = 0;
    let mut commas = Vec::new();
    let mut is_escaped = false;
    for (at, byte) in text.bytes().enumerate() {
        match byte {
            _ if is_escaped => {
                is_escaped = false;
                continue;
            }
            b'\\' => is_escaped = true,
            b'{' => {
                depth += 1;
                start = start.or(Some(at));
            }
            b',' if depth == 1 => commas.push(at),
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    return (!commas.is_empty()).then_some(Some((start?, at, commas)));
                }
            }
            _ => {}
        }
    }
    (depth == 0).then_some(None)
}

/// `{…}` を開いた後の 1 つを読む。
fn read(directory: &Path, text: &str) -> Option<Pattern> {
    let mut base = if text.starts_with('/') {
        PathBuf::from("/")
    } else {
        directory.to_owned()
    };
    let mut rest: Vec<Segment> = Vec::new();
    for name in text.split('/') {
        match name {
            "" | "." => {}
            // `*` の後の `..` は、どこを指すか決まらない。
            ".." if !rest.is_empty() => return None,
            ".." => {
                base.pop();
            }
            "**" => {
                if rest.last() != Some(&Segment::Any) {
                    rest.push(Segment::Any);
                }
            }
            _ => {
                let tokens = tokens(name)?;
                match &tokens[..] {
                    [Token::Text(name)] if rest.is_empty() => {
                        if !is_plain(name) {
                            return None;
                        }
                        base.push(&**name);
                    }
                    _ => rest.push(Segment::Name(tokens.into())),
                }
            }
        }
    }
    Some(Pattern {
        base,
        rest: rest.into(),
    })
}

/// つなぐと、すぐ下の 1 つを指す名前か。
///
/// `\\` で書いた文字も入っているので、`..` のほか、Windows では `\\host\share` や `C:` にもなる。つなぐと元の
/// 場所が捨てられ、設定を読むだけで、よそのサーバーにつなぎに行ってしまう。
fn is_plain(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    let is_same = |part| matches!(part, Component::Normal(part) if part == name);
    parts.next().is_some_and(is_same) && parts.next().is_none()
}

fn tokens(name: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut text = String::new();
    let mut characters = name.chars().peekable();
    while let Some(character) = characters.next() {
        if matches!(character, '?' | '*' | '+' | '@' | '!') && characters.peek() == Some(&'(') {
            return None;
        }
        let token = match character {
            '*' => Token::Many,
            '?' => Token::Single,
            '\\' => {
                text.push(characters.next()?);
                continue;
            }
            '[' => {
                let is_negated = characters
                    .next_if(|next| matches!(next, '!' | '^'))
                    .is_some();
                let mut ranges = Vec::new();
                loop {
                    let start = match characters.next()? {
                        ']' if !ranges.is_empty() => break,
                        // `[:alpha:]` など。
                        '[' if characters.peek() == Some(&':') => return None,
                        '\\' => characters.next()?,
                        start => start,
                    };
                    let mut end = start;
                    if characters.next_if_eq(&'-').is_some() {
                        // 終わりの `-` は、ただの文字。
                        if characters.peek() == Some(&']') {
                            ranges.push(('-', '-'));
                        } else {
                            end = characters.next()?;
                        }
                    }
                    ranges.push((start, end));
                }
                Token::Class {
                    is_negated,
                    ranges: ranges.into(),
                }
            }
            character => {
                text.push(character);
                continue;
            }
        };
        if !text.is_empty() {
            tokens.push(Token::Text(take(&mut text).into()));
        }
        if token != Token::Many || tokens.last() != Some(&token) {
            tokens.push(token);
        }
    }
    if !text.is_empty() {
        tokens.push(Token::Text(text.into()));
    }
    Some(tokens)
}

impl Pattern {
    #[must_use]
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// 1 つのファイルを指すか。
    #[must_use]
    pub fn is_literal(&self) -> bool {
        self.rest.is_empty()
    }

    /// 持つメモリと、照合の手間の目安。
    #[must_use]
    pub fn weight(&self) -> usize {
        let names = self.rest.iter().map(|segment| {
            let Segment::Name(tokens) = segment else {
                return 0;
            };
            let sizes = tokens.iter().map(|token| match token {
                Token::Text(text) => text.len(),
                Token::Class { ranges, .. } => ranges.len(),
                Token::Single | Token::Many => 1,
            });
            // `*` の後に、文字列のほかのものがあれば、1 文字ずつずらして試す。
            let is_slow = |token: &Token| matches!(token, Token::Single | Token::Class { .. });
            let is_slow = tokens.contains(&Token::Many) && tokens.iter().any(is_slow);
            sizes.sum::<usize>() * if is_slow { 64 } else { 1 }
        });
        // `**` の後の並びも、1 つずつずらして試す。
        8 + self.base.as_os_str().len() / 16 + self.rest.len().pow(2) + names.sum::<usize>()
    }

    /// 当たるファイルの拡張子。決まっていなければ `None`。
    #[must_use]
    pub fn extension(&self) -> Option<Cow<'_, str>> {
        let Some(last) = self.rest.last() else {
            return self.base.extension().map(|name| name.to_string_lossy());
        };
        let Segment::Name(tokens) = last else {
            return None;
        };
        let Some(Token::Text(text)) = tokens.last() else {
            return None;
        };
        text.rsplit_once('.').map(|(_, name)| name.into())
    }

    /// `path` に当たるか。
    #[must_use]
    pub fn matches(&self, path: &Path) -> bool {
        self.finds(path, false)
    }

    /// `path` を指しているか。`node_modules` などの中のものは、そこまでを決まった名前で書いたときだけ。
    #[must_use]
    pub fn names(&self, path: &Path) -> bool {
        self.finds(path, true)
    }

    fn finds(&self, path: &Path, skips: bool) -> bool {
        let Ok(inner) = path.strip_prefix(&self.base) else {
            return false;
        };
        !(skips && is_hidden(inner)) && self.fits(&names(inner))
    }

    /// [`Self::base`] から見たパスの、[`names`] に当たるか。
    #[must_use]
    pub fn fits(&self, names: &[Cow<str>]) -> bool {
        // `**` を短い方から試す。後の `**` に届いたら、前の `**` は試し直さなくてよい。
        let (mut segment, mut name) = (0, 0);
        let mut retry = None;
        while name < names.len() {
            match self.rest.get(segment) {
                Some(Segment::Any) => {
                    segment += 1;
                    retry = Some((segment, name));
                    continue;
                }
                Some(Segment::Name(tokens)) if is_match(tokens, &names[name]) => {
                    segment += 1;
                    name += 1;
                    continue;
                }
                _ => {}
            }
            let Some((after, from)) = retry else {
                return false;
            };
            retry = Some((after, from + 1));
            (segment, name) = (after, from + 1);
        }
        self.rest[segment..]
            .iter()
            .all(|left| *left == Segment::Any)
    }
}

/// 始まりのディレクトリから見たパス `inner` の、名前の並び。
#[must_use]
pub fn names(inner: &Path) -> Vec<Cow<'_, str>> {
    let names = inner.components().map(Component::as_os_str);
    names.map(|name| name.to_string_lossy()).collect()
}

/// `inner` が、中を見ないディレクトリの中にあるか。
#[must_use]
pub fn is_hidden(inner: &Path) -> bool {
    inner.parent().into_iter().flatten().any(is_skipped)
}

/// [`Pattern::fits`] と同じ読み方を、1 つの名前の中でする。
fn is_match(tokens: &[Token], name: &str) -> bool {
    // `*` の後の `tokens[at..]` が、`left` の中で次に当たりうる所から。
    let seek = |at: usize, left: &'_ str| -> Option<usize> {
        match &tokens[at..] {
            // 終わりの文字列は、名前の終わりにしか当たらない。
            [Token::Text(text)] => left.ends_with(&**text).then(|| left.len() - text.len()),
            [Token::Text(text), ..] => left.find(&**text),
            _ => Some(0),
        }
    };
    let (mut at, mut left) = (0, name);
    let mut retry = None;
    loop {
        let mut characters = left.chars();
        let rest = match tokens.get(at) {
            Some(Token::Many) => {
                at += 1;
                if at == tokens.len() {
                    return true;
                }
                let Some(start) = seek(at, left) else {
                    return false;
                };
                left = &left[start..];
                retry = Some((at, left));
                continue;
            }
            Some(Token::Text(text)) => left.strip_prefix(&**text),
            Some(Token::Single) => characters.next().map(|_| characters.as_str()),
            Some(Token::Class { is_negated, ranges }) => characters
                .next()
                .filter(|character| {
                    let mut ranges = ranges.iter();
                    ranges.any(|(start, end)| (*start..=*end).contains(character)) != *is_negated
                })
                .map(|_| characters.as_str()),
            None if left.is_empty() => return true,
            None => None,
        };
        if let Some(rest) = rest {
            at += 1;
            left = rest;
            continue;
        }
        // 1 文字ずらして、やり直す。
        let Some((after, from)) = retry else {
            return false;
        };
        let mut characters = from.chars();
        if characters.next().is_none() {
            return false;
        }
        let Some(start) = seek(after, characters.as_str()) else {
            return false;
        };
        (at, left) = (after, &characters.as_str()[start..]);
        retry = Some((after, left));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn matches(pattern: &str, path: &str) -> bool {
        let patterns = parse(Path::new("/p/a"), pattern).expect(pattern);
        patterns
            .iter()
            .any(|pattern| pattern.names(Path::new(path)))
    }

    #[test]
    fn patterns_match_as_they_are_written() {
        for (pattern, path, expected) in [
            ("s.graphql", "/p/a/s.graphql", true),
            ("./s.graphql", "/p/a/s.graphql", true),
            ("../s.graphql", "/p/s.graphql", true),
            ("/s.graphql", "/s.graphql", true),
            ("s.graphql", "/p/a/b/s.graphql", false),
            ("*.graphql", "/p/a/s.graphql", true),
            ("*.graphql", "/p/a/b/s.graphql", false),
            ("**/*.graphql", "/p/a/s.graphql", true),
            ("**/*.graphql", "/p/a/b/c/s.graphql", true),
            ("**/*.graphql", "/p/s.graphql", false),
            ("b/**", "/p/a/b/c/s.graphql", true),
            ("**/b/**/s.*", "/p/a/b/x/b/s.graphql", true),
            ("**/b/*/s.*", "/p/a/b/x/b/s.graphql", false),
            ("**/b/*/s.*", "/p/a/b/x/b/y/s.graphql", true),
            ("a*b*c", "/p/a/axbxbc", true),
            ("a*b*c", "/p/a/axbxb", false),
            ("?.graphql", "/p/a/あ.graphql", true),
            ("?.graphql", "/p/a/ab.graphql", false),
            ("[a-c].graphql", "/p/a/b.graphql", true),
            ("[!a-c].graphql", "/p/a/b.graphql", false),
            ("[^a-c].graphql", "/p/a/d.graphql", true),
            ("[]a-].graphql", "/p/a/-.graphql", true),
            ("{b,c}/*.{graphql,gql}", "/p/a/c/s.gql", true),
            ("{b,c}/*.{graphql,gql}", "/p/a/d/s.gql", false),
            ("{b,c/{d,e}}/s.gql", "/p/a/c/e/s.gql", true),
            ("s{,.min}.gql", "/p/a/s.gql", true),
            ("\\[id\\]/\\*.gql", "/p/a/[id]/*.gql", true),
            ("\\[id\\]/\\*.gql", "/p/a/i/b.gql", false),
        ] {
            assert_eq!(matches(pattern, path), expected, "{pattern}: {path}");
        }
    }

    #[test]
    fn dependencies_are_found_only_by_name() {
        let path = "/p/a/node_modules/x/schema/s.graphql";
        assert!(!matches("**/*.graphql", path));
        assert!(matches("node_modules/x/**/*.graphql", path));
        assert!(matches("node_modules/x/schema/s.graphql", path));
        let ignored = &parse(Path::new("/p/a"), "**/node_modules/**").unwrap()[0];
        assert!(ignored.matches(Path::new(path)) && !ignored.names(Path::new(path)));
    }

    #[test]
    fn what_cannot_be_read_is_refused() {
        for text in [
            "!(a).graphql",
            "@(a|b)/*",
            "{a}",
            "{1..3}",
            "{a,b",
            "[a",
            "[[:alpha:]]",
            "*/../a",
            "a\\",
        ] {
            assert_eq!(parse(Path::new("/p"), text), None, "{text}");
        }
        assert_eq!(parse(Path::new("/p"), &"{a,b}".repeat(100)), None);
        assert_eq!(parse(Path::new("/p"), &"{a,".repeat(1000)), None);
        assert_eq!(parse(Path::new("/p"), &"a".repeat(MAX_LENGTH + 1)), None);
    }

    #[test]
    fn extensions_are_known_when_they_are_written() {
        let of = |text: &str| {
            let pattern = parse(Path::new("/p"), text).unwrap().remove(0);
            pattern.extension().map(Cow::into_owned)
        };
        assert_eq!(of("a/s.json").as_deref(), Some("json"));
        assert_eq!(of("**/*.graphql").as_deref(), Some("graphql"));
        for text in ["**/*", "**", "*.*", "a", "*.g?l"] {
            assert_eq!(of(text), None, "{text}");
        }
    }

    /// 戻ってやり直す所が掛け合わさるなら、終わらない。
    #[test]
    fn nasty_patterns_are_fast() {
        let start = Instant::now();
        let name = "a".repeat(200);
        assert!(!matches(
            &("*a".repeat(1000) + "b"),
            &format!("/p/a/{name}")
        ));
        let deep = format!("/p/a/{}c", "a/".repeat(400));
        assert!(!matches(&("**/a/".repeat(500) + "b"), &deep));
        assert!(!matches(&("**/*a*/".repeat(300) + "b"), &deep));
        assert!(start.elapsed().as_secs() < 5);
    }

    /// 逆斜線で書いた文字が、よその場所を指さない。
    #[test]
    fn escaped_names_stay_below_the_directory() {
        let directory = Path::new("/p");
        for text in [r"\.\./a.graphql", r"\../a.graphql"] {
            assert_eq!(parse(directory, text), None, "{text}");
        }
        let network = [
            r"\\\\host\\share/a.graphql",
            r"\\\\host\\share\\a.graphql",
            r"\\\\\?\\UNC\\host\\share/*.graphql",
            r"\\\\.\\pipe\\a/*.graphql",
            r"\\a/*.graphql",
            "C:/a.graphql",
            "a/C:b/*.graphql",
        ];
        for text in network {
            let found = parse(directory, text);
            // ほかの OS では、どれも普通の名前。
            let is_below = |all: &Vec<Pattern>| all.iter().all(|one| one.base.starts_with("/p"));
            assert_eq!(found.is_none(), cfg!(windows), "{text}: {found:?}");
            assert!(found.as_ref().is_none_or(is_below), "{text}: {found:?}");
        }
        // `?` は 1 文字に当たる印なので、つなぐ名前にはならない。
        let found = parse(directory, r"\\\\?\\UNC\\host\\share/*.graphql").unwrap();
        assert_eq!(found[0].base, directory);
    }
}
