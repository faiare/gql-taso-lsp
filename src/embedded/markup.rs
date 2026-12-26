//! Vue と Svelte のファイルの `<script>`。

use crate::text::TextRange;

pub struct Script {
    /// 開くタグと閉じるタグの間。
    pub range: TextRange,
    pub has_jsx: bool,
}

/// `source` の `<script>`。閉じていないものは、終わりまで。
pub fn scripts(source: &str) -> Vec<Script> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = source[at..].find('<') {
        at += next;
        if let Some(comment) = source[at..].strip_prefix("<!--") {
            let Some(length) = comment.find("-->") else {
                break;
            };
            at += "<!--".len() + length;
            continue;
        }
        at += 1;
        if !starts_with_name(&bytes[at..], b"script") {
            continue;
        }
        let Some(tag) = opening_tag(&bytes[at..]) else {
            break;
        };
        let attributes = &source[at..at + tag];
        at += tag + 1;
        if attributes.ends_with('/') {
            continue;
        }
        let mut ends = bytes[at..].windows(2).enumerate();
        let end = ends.find_map(|(end, pair)| {
            let is_end = pair == b"</" && starts_with_name(&bytes[at + end + 2..], b"script");
            is_end.then_some(at + end)
        });
        let end = end.unwrap_or(source.len());
        found.push(Script {
            range: TextRange::at(at, end - at),
            has_jsx: ["jsx", "tsx"]
                .iter()
                .any(|language| has_language(attributes, language)),
        });
        at = end;
    }
    found
}

/// 大文字と小文字は区別しない。
fn starts_with_name(bytes: &[u8], name: &[u8]) -> bool {
    let is_same = bytes
        .get(..name.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(name));
    is_same
        && bytes
            .get(name.len())
            .is_none_or(|next| next.is_ascii_whitespace() || matches!(next, b'>' | b'/'))
}

/// 開くタグの `>` までの長さ。引用符の中の `>` は数えない。
fn opening_tag(bytes: &[u8]) -> Option<usize> {
    let mut quote = None;
    bytes.iter().position(|byte| {
        match quote {
            Some(open) if open == *byte => quote = None,
            Some(_) => {}
            None if matches!(byte, b'"' | b'\'') => quote = Some(*byte),
            None => return *byte == b'>',
        }
        false
    })
}

fn has_language(attributes: &str, language: &str) -> bool {
    let mut words = attributes.split_ascii_whitespace();
    words.any(|word| {
        let value = word.strip_prefix("lang=");
        value.is_some_and(|value| value.trim_matches(['"', '\'']) == language)
    })
}
