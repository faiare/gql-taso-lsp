//! 設定に書かれた、ファイルのパターン。
//!
//! `**`・`*`・`?`・`[…]`・`{a,b}` を読む。`!(a)` などの拡張の書き方は読めないものとし、当たるファイルを
//! 推測しない。

use std::borrow::Cow;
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
    One(char),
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
                let literal = tokens.iter().map(|token| match token {
                    Token::One(character) => Some(*character),
                    _ => None,
                });
                match literal.collect::<Option<String>>() {
                    Some(name) if rest.is_empty() => base.push(name),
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

fn tokens(name: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut characters = name.chars().peekable();
    while let Some(character) = characters.next() {
        if matches!(character, '?' | '*' | '+' | '@' | '!') && characters.peek() == Some(&'(') {
            return None;
        }
        tokens.push(match character {
            '*' => {
                if tokens.last() == Some(&Token::Many) {
                    continue;
                }
                Token::Many
            }
            '?' => Token::Single,
            '\\' => Token::One(characters.next()?),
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
            character => Token::One(character),
        });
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
        let segments = self.rest.iter().map(|segment| match segment {
            Segment::Any => 1,
            Segment::Name(tokens) => 1 + tokens.len(),
        });
        8 + self.base.as_os_str().len() / 16 + segments.sum::<usize>()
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
        let dot = tokens.iter().rposition(|token| *token == Token::One('.'))?;
        let name = tokens[dot + 1..].iter().map(|token| match token {
            Token::One(character) => Some(*character),
            _ => None,
        });
        name.collect::<Option<String>>().map(Cow::Owned)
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
    let mut at = 0;
    let mut left = name.chars();
    let mut retry = None;
    loop {
        let before = left.clone();
        let Some(character) = left.next() else {
            return tokens[at..].iter().all(|token| *token == Token::Many);
        };
        let is_hit = match tokens.get(at) {
            Some(Token::Many) => {
                at += 1;
                left = before.clone();
                retry = Some((at, before));
                continue;
            }
            Some(Token::Single) => true,
            Some(Token::One(expected)) => *expected == character,
            Some(Token::Class { is_negated, ranges }) => {
                let mut ranges = ranges.iter();
                ranges.any(|(start, end)| (*start..=*end).contains(&character)) != *is_negated
            }
            None => false,
        };
        if is_hit {
            at += 1;
            continue;
        }
        let Some((after, mut from)) = retry else {
            return false;
        };
        from.next();
        (at, left) = (after, from.clone());
        retry = Some((after, from));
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
}
