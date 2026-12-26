//! ホバーへの答え。中身は [`crate::hover`] が作る。

use lsp_types::{Hover, HoverContents, MarkupContent, MarkupKind};
use serde_json::{Value, json};

use super::pointed::Pointed;
use super::writer::{relative, some};
use crate::hover::hover;
use crate::locale::localized;

/// 伝えることがなければ `null`。
pub fn answer(pointed: &Pointed) -> Value {
    let client = pointed.client;
    let Some((origin, offset)) = pointed.origin() else {
        return Value::Null;
    };
    let Some(found) = hover(&origin, offset, client.locale) else {
        return Value::Null;
    };
    let mut parts = vec![if client.markdown {
        fenced(&found.code)
    } else {
        found.code
    }];
    if let Some(reason) = found.deprecated {
        let label = localized!(client.locale, "Deprecated", "非推奨");
        let label = if client.markdown {
            format!("**{label}**")
        } else {
            label
        };
        parts.push(match reason.trim() {
            "" => label,
            reason => format!("{label}: {reason}"),
        });
    }
    parts.extend(found.description);
    if !found.files.is_empty() {
        let files = found.files.iter();
        let files = files.map(|path| {
            let path = relative(pointed.snapshot, path);
            if client.markdown {
                code_span(&path)
            } else {
                path
            }
        });
        let files = some(files.collect(), client.locale);
        parts.push(localized!(
            client.locale,
            "Declared in {files}",
            "宣言: {files}"
        ));
    }
    if client.markdown {
        parts = parts.into_iter().map(closed).collect();
    }
    let kind = if client.markdown {
        MarkupKind::Markdown
    } else {
        MarkupKind::PlainText
    };
    json!(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind,
            value: parts.join("\n\n"),
        }),
        range: Some(pointed.range(&origin, found.range)),
    })
}

/// `text` の中で、`` ` `` が続くいちばん長い数。
fn longest_run(text: &str) -> usize {
    let runs = text.split(|character| character != '`').map(str::len);
    runs.max().unwrap_or(0)
}

/// コードの囲い。中に `` ``` `` があっても終わらない長さにする。
fn fenced(code: &str) -> String {
    let fence = "`".repeat((longest_run(code) + 1).max(3));
    format!("{fence}graphql\n{code}\n{fence}")
}

fn code_span(text: &str) -> String {
    let mark = "`".repeat(longest_run(text) + 1);
    // 端が `` ` `` なら、空白で離す。
    let space = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{mark}{space}{text}{space}{mark}")
}

/// 閉じていないコードの囲いを閉じて、後に続くものを巻き込まないようにする。決まりは CommonMark の
/// 「Fenced code blocks」。
fn closed(mut text: String) -> String {
    let mut open: Option<(char, usize)> = None;
    for line in text.lines() {
        let inner = line.trim_start_matches(' ');
        let Some(mark) = inner.chars().next().filter(|mark| "`~".contains(*mark)) else {
            continue;
        };
        let rest = inner.trim_start_matches(mark);
        let length = inner.len() - rest.len();
        if line.len() - inner.len() > 3 || length < 3 {
            continue;
        }
        open = match open {
            None if mark == '`' && rest.contains('`') => None,
            None => Some((mark, length)),
            Some((known, least)) if known == mark && length >= least && rest.trim().is_empty() => {
                None
            }
            open => open,
        };
    }
    if let Some((mark, length)) = open {
        text.push('\n');
        text.extend(std::iter::repeat_n(mark, length));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_never_escapes_its_fence() {
        assert_eq!(fenced("a"), "```graphql\na\n```");
        assert_eq!(fenced("a = \"```\""), "````graphql\na = \"```\"\n````");
        assert_eq!(code_span("a"), "`a`");
        assert_eq!(code_span("a``b`"), "``` a``b` ```");
    }

    #[test]
    fn open_fences_are_closed() {
        for (text, expected) in [
            ("a\n```js\nb", "a\n```js\nb\n```"),
            ("~~~~\n```\n~~~", "~~~~\n```\n~~~\n~~~~"),
            ("```\na\n````", "```\na\n````"),
            ("```a``` b", "```a``` b"),
            ("    ```", "    ```"),
            ("``", "``"),
        ] {
            assert_eq!(closed(text.to_owned()), expected);
        }
    }
}
