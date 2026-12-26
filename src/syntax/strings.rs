//! 文字列に書かれた値。

use std::borrow::Cow;

use super::ast::StringValue;
use crate::text::TextRange;

/// `source` の中の文字列 `string` の表す値。書きかけや壊れたエスケープは、書かれたまま残す。
#[must_use]
pub fn value(source: &str, string: StringValue) -> Cow<'_, str> {
    let quoted = string.range.of(source);
    if string.is_block {
        let raw = quoted.strip_prefix("\"\"\"").unwrap_or(quoted);
        let raw = raw.strip_suffix("\"\"\"").unwrap_or(raw);
        return block_value(raw).into();
    }
    let raw = quoted.strip_prefix('"').unwrap_or(quoted);
    let raw = raw.strip_suffix('"').unwrap_or(raw);
    if raw.contains('\\') {
        unescaped(raw).into()
    } else {
        raw.into()
    }
}

/// テンプレートの中に `written` と書かれた文字列の表す値。
///
/// GraphQL として読まれるのは、JavaScript がエスケープを置き換えた後のもの。
#[must_use]
pub fn embedded_value(written: &str, is_block: bool) -> String {
    let cooked = cooked(written);
    let range = TextRange::at(0, cooked.len());
    value(&cooked, StringValue { range, is_block }).into_owned()
}

/// JavaScript のエスケープを置き換えたもの。読めないものは、書かれたまま残す。
fn cooked(written: &str) -> String {
    let mut text = String::with_capacity(written.len());
    let mut rest = written;
    while let Some(at) = rest.find('\\') {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(escaped) = rest[1..].chars().next() else {
            break;
        };
        let plain = 1 + escaped.len_utf8();
        let (character, length) = match escaped {
            'n' => (Some('\n'), plain),
            'r' => (Some('\r'), plain),
            't' => (Some('\t'), plain),
            // 次の行に続ける。
            '\r' if rest[plain..].starts_with('\n') => (None, plain + 1),
            '\n' | '\r' => (None, plain),
            'u' => unicode(rest).map_or((Some('\\'), 1), |(character, length)| {
                (Some(character), length)
            }),
            escaped => (Some(escaped), plain),
        };
        text.extend(character);
        rest = &rest[length..];
    }
    text + rest
}

/// 仕様の「BlockStringValue」。共通の字下げと、前後の空の行を除く。
fn block_value(raw: &str) -> String {
    let raw = raw.replace("\\\"\"\"", "\"\"\"").replace("\r\n", "\n");
    let mut lines: Vec<&str> = raw.split(['\n', '\r']).collect();
    let indent = |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let is_blank = |line: &str| indent(line) == line.len();
    let common = lines.iter().skip(1).filter(|line| !is_blank(line));
    let common = common.map(|line| indent(line)).min().unwrap_or(0);
    for line in lines.iter_mut().skip(1) {
        *line = line.get(common..).unwrap_or_default();
    }
    let first = lines.iter().position(|line| !is_blank(line));
    let last = lines.iter().rposition(|line| !is_blank(line));
    match (first, last) {
        (Some(first), Some(last)) => lines[first..=last].join("\n"),
        _ => String::new(),
    }
}

fn unescaped(raw: &str) -> String {
    let mut value = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('\\') {
        value.push_str(&rest[..at]);
        rest = &rest[at..];
        let simple = match rest.as_bytes().get(1) {
            Some(b'"') => Some('"'),
            Some(b'\\') => Some('\\'),
            Some(b'/') => Some('/'),
            Some(b'b') => Some('\u{8}'),
            Some(b'f') => Some('\u{c}'),
            Some(b'n') => Some('\n'),
            Some(b'r') => Some('\r'),
            Some(b't') => Some('\t'),
            _ => None,
        };
        let (character, length) = match simple {
            Some(character) => (character, 2),
            None => unicode(rest).unwrap_or(('\\', 1)),
        };
        value.push(character);
        rest = &rest[length..];
    }
    value + rest
}

/// `\u` で始まるエスケープの文字と、書かれた長さ。
fn unicode(text: &str) -> Option<(char, usize)> {
    let hex = |digits: &str| u32::from_str_radix(digits, 16).ok();
    let rest = text.strip_prefix("\\u")?;
    if let Some(rest) = rest.strip_prefix('{') {
        let end = rest.find('}')?;
        return Some((char::from_u32(hex(&rest[..end])?)?, end + 4));
    }
    let code = hex(rest.get(..4)?)?;
    if let 0xd800..=0xdbff = code {
        let low = hex(rest.get(4..)?.strip_prefix("\\u")?.get(..4)?)?;
        let low = low.checked_sub(0xdc00).filter(|low| *low < 0x400)?;
        let code = 0x10000 + ((code - 0xd800) << 10) + low;
        return Some((char::from_u32(code)?, 12));
    }
    Some((char::from_u32(code)?, 6))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(source: &str) -> String {
        let string = StringValue {
            range: TextRange::at(0, source.len()),
            is_block: source.starts_with("\"\"\""),
        };
        value(source, string).into_owned()
    }

    #[test]
    fn escapes_are_replaced() {
        assert_eq!(read(r#""a\n\"\\\/\u3042""#), "a\n\"\\/あ");
        assert_eq!(read(r#""\u{1F600}\uD83D\uDE00""#), "😀😀");
        assert_eq!(read(r#""\x \uD83D \u{""#), r"\x \uD83D \u{");
        assert_eq!(read("\"abc"), "abc");
    }

    #[test]
    fn templates_are_unescaped_twice() {
        let read = |written: &str| embedded_value(written, written.starts_with("\"\"\""));
        assert_eq!(read(r#""\\"a\\" \`b\` \${c}""#), r#""a" `b` ${c}"#);
        assert_eq!(read("\"\"\"\n  \\`a\\`\n  \\u3042\\\nb\"\"\""), "`a`\nあb");
        assert_eq!(read(r#""\\u3042\\\\ \u""#), r"あ\ \u");
        assert_eq!(read("\"a\\"), "a\\");
    }

    #[test]
    fn blocks_lose_the_common_indent() {
        let source = "\"\"\"\n\n    Hello,\n      World!\r\n\n    Yours,\n  \"\"\"";
        assert_eq!(read(source), "Hello,\n  World!\n\nYours,");
        assert_eq!(read("\"\"\"  a \\\"\"\" b\"\"\""), "  a \"\"\" b");
        assert_eq!(read("\"\"\"\n  \n\"\"\""), "");
        assert_eq!(read("\"\"\"あ\n　い\"\"\""), "あ\n　い");
    }
}
