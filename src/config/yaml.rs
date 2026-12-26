//! YAML のうち、設定に使われる範囲。
//!
//! 対応・並び・フロー形式・引用符・複数行の文字列・コメントを読む。アンカー・タグ・複数の文書などと、
//! 決まりに合わない書き方があれば、読めた所を推測で使わず、全体を読めないものとする。
//! 決まりは YAML 1.2.2（<https://yaml.org/spec/1.2.2/>）。

use std::collections::HashSet;

use super::value::Node;

/// 入れ子の深さの上限。再帰で読んでも、スタックがあふれない。
const MAX_DEPTH: usize = 64;

/// `source` の値。何も書かれていなければ [`Node::Null`]。読めなければ `None`。
#[must_use]
pub fn parse(source: &str) -> Option<Node> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let source = source.replace("\r\n", "\n");
    let breaks = source.match_indices('\n').map(|(at, _)| at);
    let mut parser = Parser {
        source: &source,
        breaks: &breaks.collect::<Vec<_>>(),
        at: 0,
        depth: 0,
    };
    parser.blank()?;
    if parser.is_marker("---") {
        parser.at += 3;
        parser.blank()?;
    }
    if parser.is_end() {
        return Some(Node::Null);
    }
    let node = parser.node(None)?;
    parser.blank()?;
    parser.is_end().then_some(node)
}

struct Parser<'a> {
    source: &'a str,
    /// 改行の位置。長い行で、いつも端まで探さない。
    breaks: &'a [usize],
    at: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.source[self.at..]
    }

    fn is_end(&self) -> bool {
        self.at >= self.source.len()
    }

    fn peek(&self) -> Option<u8> {
        self.source.as_bytes().get(self.at).copied()
    }

    /// `ahead` バイト先が、空白か行末か終わりか。
    fn is_space(&self, ahead: usize) -> bool {
        let next = self.source.as_bytes().get(self.at + ahead);
        matches!(next, None | Some(b' ' | b'\t' | b'\n'))
    }

    fn breaks_before(&self) -> usize {
        self.breaks.partition_point(|at| *at < self.at)
    }

    fn line_start(&self) -> usize {
        let line = self.breaks_before();
        line.checked_sub(1).map_or(0, |line| self.breaks[line] + 1)
    }

    fn column(&self) -> usize {
        self.at - self.line_start()
    }

    /// 行の初めの `---` か `...`。
    fn is_marker(&self, marker: &str) -> bool {
        self.rest().starts_with(marker) && self.is_space(3) && self.column() == 0
    }

    /// 行の残りの、行末を除いたもの。
    fn line(&self) -> &'a str {
        let end = self.breaks.get(self.breaks_before());
        &self.source[self.at..end.copied().unwrap_or(self.source.len())]
    }

    /// 同じ行の空白を飛ばす。
    fn spaces(&mut self) {
        let rest = self.rest();
        self.at += rest.len() - rest.trim_start_matches([' ', '\t']).len();
    }

    /// 空白とコメントと改行を飛ばして、次の値の前まで進む。
    ///
    /// 字下げのタブは、幅が決まらないので読めない。
    fn blank(&mut self) -> Option<()> {
        loop {
            let from = self.at;
            let is_line_start = self.column() == 0;
            self.spaces();
            match self.peek() {
                None => return Some(()),
                Some(b'\n') => self.at += 1,
                // `a#b` の `#` は、コメントでない。
                Some(b'#') if is_line_start || self.at > from => self.at += self.line().len(),
                Some(_) => {
                    let is_indented = self.source[self.line_start()..self.at].trim().is_empty();
                    let skipped = &self.source[from..self.at];
                    return (!is_indented || !skipped.contains('\t')).then_some(());
                }
            }
        }
    }

    /// 値の後ろに、コメントのほかは何も書かれていないか。
    fn line_end(&mut self) -> Option<()> {
        let from = self.at;
        self.spaces();
        match self.peek() {
            None | Some(b'\n') => Some(()),
            Some(b'#') if self.at > from => {
                self.at += self.line().len();
                Some(())
            }
            _ => None,
        }
    }

    fn nested(&mut self, read: impl FnOnce(&mut Self) -> Option<Node>) -> Option<Node> {
        if self.depth == MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let node = read(self);
        self.depth -= 1;
        node
    }

    /// 値の始まりから読む。`parent` は、外側の対応か並びの字下げ。
    fn node(&mut self, parent: Option<usize>) -> Option<Node> {
        if self.is_marker("---") || self.is_marker("...") {
            return None;
        }
        if self.is_item() {
            return self.nested(Self::sequence);
        }
        if self.is_key() {
            return self.nested(Self::mapping);
        }
        self.scalar(parent)
    }

    /// 並びの項目の `- ` か。
    fn is_item(&self) -> bool {
        self.peek() == Some(b'-') && self.is_space(1)
    }

    /// 対応の `名前:` の前か。
    fn is_key(&self) -> bool {
        let mut ahead = Parser { ..*self };
        ahead.key().is_some()
    }

    /// `名前:` を読む。名前は 1 行に書く。
    fn key(&mut self) -> Option<String> {
        let line = self.at + self.line().len();
        let name = match self.peek()? {
            b'"' | b'\'' => {
                let name = self.quoted()?;
                if self.at > line {
                    return None;
                }
                self.spaces();
                name
            }
            _ => {
                let name = self.plain_line(false)?;
                name.to_owned()
            }
        };
        if self.peek() != Some(b':') || !self.is_space(1) {
            return None;
        }
        self.at += 1;
        Some(name)
    }

    fn sequence(&mut self) -> Option<Node> {
        let indent = self.column();
        let mut items = Vec::new();
        loop {
            self.at += 1;
            items.push(self.value(indent, false)?);
            if !self.continues(indent)? || !self.is_item() {
                return Some(Node::List(items));
            }
        }
    }

    fn mapping(&mut self) -> Option<Node> {
        let indent = self.column();
        let mut entries = Vec::new();
        let mut names = HashSet::new();
        loop {
            let name = self.key()?;
            // 同じ名前が 2 度あるのは、誤り。
            if !names.insert(name.clone()) {
                return None;
            }
            entries.push((name, self.value(indent, true)?));
            if !self.continues(indent)? {
                return Some(Node::Map(entries));
            }
        }
    }

    /// 次の項目が、字下げ `indent` の同じ対応か並びに続くか。より深ければ、読めない。
    fn continues(&mut self, indent: usize) -> Option<bool> {
        self.blank()?;
        if self.is_end() || self.is_marker("---") || self.is_marker("...") {
            return Some(false);
        }
        let column = self.column();
        (column <= indent).then_some(column == indent)
    }

    /// `:` か `-` の後ろの値。`indent` は、その対応か並びの字下げ。
    fn value(&mut self, indent: usize, is_mapping: bool) -> Option<Node> {
        let line = self.line_start();
        self.blank()?;
        if self.is_end() {
            return Some(Node::Null);
        }
        if self.line_start() == line {
            // 対応の値は、同じ行から対応や並びを始められない。
            return if is_mapping {
                self.scalar(Some(indent))
            } else {
                self.node(Some(indent))
            };
        }
        let column = self.column();
        if column > indent {
            return self.node(Some(indent));
        }
        // 対応の値の並びは、名前と同じ深さにも書ける。
        if is_mapping && column == indent && self.is_item() {
            return self.nested(Self::sequence);
        }
        Some(Node::Null)
    }

    /// 対応と並びのほかの値。後ろに続くものがなければ、読める。
    fn scalar(&mut self, parent: Option<usize>) -> Option<Node> {
        let node = match self.peek()? {
            b'|' | b'>' => return self.block_scalar(parent).map(Node::Text),
            b'[' | b'{' => self.nested(Self::flow)?,
            b'"' | b'\'' => {
                let from = self.at;
                let text = self.quoted()?;
                // 続きの行は、外側より深く字下げする。
                let mut lines = self.source[from..self.at].split('\n').skip(1);
                let limit = parent.map_or(0, |parent| parent + 1);
                let is_deep = |line: &str| {
                    let inner = line.trim_start_matches(' ');
                    inner.is_empty() || line.len() - inner.len() >= limit
                };
                if !lines.all(is_deep) {
                    return None;
                }
                Node::Text(text)
            }
            _ => return self.plain(parent),
        };
        self.line_end()?;
        Some(node)
    }

    /// 引用符のない 1 行。`is_flow` なら、`,` や括弧で終わる。
    fn plain_line(&mut self, is_flow: bool) -> Option<&'a str> {
        let line = self.line();
        let next = line.as_bytes().get(1);
        let is_open = matches!(next, None | Some(b' ' | b'\t'));
        match line.as_bytes().first()? {
            b'-' | b'?' | b':' if is_open => return None,
            b',' | b'[' | b']' | b'{' | b'}' | b'#' | b'&' | b'*' | b'!' | b'|' | b'>' | b'\''
            | b'"' | b'%' | b'@' | b'`' => return None,
            _ => {}
        }
        let bytes = line.as_bytes();
        let is_flow_mark = |byte: u8| is_flow && b",[]{}".contains(&byte);
        let end = (0..bytes.len()).find(|&at| match bytes[at] {
            b':' => bytes
                .get(at + 1)
                .is_none_or(|next| matches!(next, b' ' | b'\t') || is_flow_mark(*next)),
            b'#' => matches!(bytes[at - 1], b' ' | b'\t'),
            byte => is_flow_mark(byte),
        });
        let text = line[..end.unwrap_or(line.len())].trim_end_matches([' ', '\t']);
        self.at += text.len();
        // `名前 :` の空白も飛ばす。
        if self.rest().trim_start_matches([' ', '\t']).starts_with(':') {
            self.spaces();
        }
        Some(text)
    }

    fn plain(&mut self, parent: Option<usize>) -> Option<Node> {
        let mut text = self.plain_line(false)?.to_owned();
        let mut is_single = true;
        loop {
            let end = self.at;
            self.line_end()?;
            // コメントの後には続かない。
            if self.source[end..self.at].contains('#') {
                break;
            }
            let rest = self.rest();
            let next = rest.trim_start_matches([' ', '\t', '\n']);
            let skipped = &rest[..rest.len() - next.len()];
            let Some(line) = skipped.rfind('\n') else {
                break;
            };
            let indent = &skipped[line + 1..];
            let ends = next.is_empty()
                || next.starts_with('#')
                || parent.is_some_and(|parent| indent.len() <= parent);
            if ends {
                break;
            }
            if indent.contains('\t') {
                return None;
            }
            let start = self.at;
            self.at += skipped.len();
            if self.is_marker("---") || self.is_marker("...") {
                self.at = start;
                break;
            }
            push_break(&mut text, skipped.matches('\n').count());
            // 続きの行は、値の始まりに書けない文字で始まってもよい。
            let from = self.at;
            let line = self.line();
            let end = line.find(" #").or_else(|| line.find("\t#"));
            let line = line[..end.unwrap_or(line.len())].trim_end_matches([' ', '\t']);
            if line.contains(": ") || line.ends_with(':') {
                return None;
            }
            text.push_str(line);
            self.at = from + line.len();
            is_single = false;
        }
        let is_null = is_single && matches!(&*text, "~" | "null" | "Null" | "NULL");
        Some(if is_null {
            Node::Null
        } else {
            Node::Text(text)
        })
    }

    /// `|` と `>`。
    fn block_scalar(&mut self, parent: Option<usize>) -> Option<String> {
        let is_folded = self.peek()? == b'>';
        self.at += 1;
        let (mut chomping, mut explicit) = (None, None);
        while let Some(mark) = self.peek() {
            match mark {
                b'+' | b'-' if chomping.is_none() => chomping = Some(mark),
                b'1'..=b'9' if explicit.is_none() => explicit = Some(usize::from(mark - b'0')),
                _ => break,
            }
            self.at += 1;
        }
        self.line_end()?;
        self.at += usize::from(!self.is_end());
        let outer = parent.map_or(0, |parent| parent + 1);
        let mut indent = explicit.map(|explicit| parent.unwrap_or(0) + explicit);
        let mut lines: Vec<&str> = Vec::new();
        while !self.is_end() {
            let line = self.line();
            let spaces = line.len() - line.trim_start_matches(' ').len();
            if spaces == line.len() {
                lines.push(
                    indent
                        .and_then(|indent| line.get(indent..))
                        .unwrap_or_default(),
                );
            } else {
                let width = *indent.get_or_insert(spaces);
                if spaces < width.max(outer) || self.is_marker("---") || self.is_marker("...") {
                    break;
                }
                lines.push(&line[width..]);
            }
            self.at += line.len();
            self.at += usize::from(!self.is_end());
        }
        let content = lines.iter().rposition(|line| !line.is_empty());
        let content = content.map_or(0, |last| last + 1);
        let blank = lines.len() - content;
        let mut text = String::new();
        let mut breaks = 0;
        let is_more = |line: &str| line.starts_with([' ', '\t']);
        let mut before: Option<&str> = None;
        for line in &lines[..content] {
            if line.is_empty() {
                breaks += 1;
                continue;
            }
            if let Some(before) = before {
                if is_folded && !is_more(before) && !is_more(line) {
                    push_break(&mut text, breaks + 1);
                } else {
                    text.extend(std::iter::repeat_n('\n', breaks + 1));
                }
            } else {
                text.extend(std::iter::repeat_n('\n', breaks));
            }
            text.push_str(line);
            before = Some(line);
            breaks = 0;
        }
        match chomping {
            Some(b'-') => {}
            Some(_) => text.extend(std::iter::repeat_n('\n', blank + usize::from(content > 0))),
            None if content > 0 => text.push('\n'),
            None => {}
        }
        Some(text)
    }

    fn quoted(&mut self) -> Option<String> {
        let quote = self.peek()?;
        self.at += 1;
        let mut text = String::new();
        loop {
            let rest = self.rest();
            let end = rest.find(['\'', '"', '\\', '\n'])?;
            text.push_str(&rest[..end]);
            self.at += end + 1;
            match rest.as_bytes()[end] {
                b'\n' => {
                    let kept = text.trim_end_matches([' ', '\t']).len();
                    // エスケープで書いた空白まで消さないよう、この行に書かれた分だけにする。
                    text.truncate(kept.max(text.len() - end));
                    let rest = self.rest();
                    let next = rest.trim_start_matches([' ', '\t', '\n']);
                    let skipped = &rest[..rest.len() - next.len()];
                    push_break(&mut text, skipped.matches('\n').count() + 1);
                    self.at += skipped.len();
                    if self.is_marker("---") || self.is_marker("...") {
                        return None;
                    }
                }
                b'\\' if quote == b'"' => self.escape(&mut text)?,
                byte if byte != quote => text.push(char::from(byte)),
                b'\'' if self.peek() == Some(b'\'') => {
                    text.push('\'');
                    self.at += 1;
                }
                _ => return Some(text),
            }
        }
    }

    /// `\` の後ろ。
    fn escape(&mut self, text: &mut String) -> Option<()> {
        let mark = self.peek()?;
        self.at += 1;
        let digits = match mark {
            b'x' => 2,
            b'u' => 4,
            b'U' => 8,
            b'\n' => {
                self.spaces();
                return Some(());
            }
            _ => {
                text.push(match mark {
                    b'"' | b'\\' | b'/' | b' ' => char::from(mark),
                    b'n' => '\n',
                    b't' | b'\t' => '\t',
                    b'r' => '\r',
                    b'0' => '\0',
                    b'a' => '\u{7}',
                    b'b' => '\u{8}',
                    b'v' => '\u{b}',
                    b'f' => '\u{c}',
                    b'e' => '\u{1b}',
                    b'N' => '\u{85}',
                    b'_' => '\u{a0}',
                    b'L' => '\u{2028}',
                    b'P' => '\u{2029}',
                    _ => return None,
                });
                return Some(());
            }
        };
        let hex = self.rest().get(..digits)?;
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        self.at += digits;
        let mut code = u32::from_str_radix(hex, 16).ok()?;
        // JSON と同じ、2 つに分けた書き方。
        if let 0xd800..=0xdbff = code {
            let low = self.rest().strip_prefix("\\u")?.get(..4)?;
            let low = u32::from_str_radix(low, 16).ok()?.checked_sub(0xdc00)?;
            code = 0x10000 + ((code - 0xd800) << 10) + low;
            self.at += 6;
        }
        text.push(char::from_u32(code)?);
        Some(())
    }

    /// `[…]` と `{…}`。
    fn flow(&mut self) -> Option<Node> {
        let is_map = self.peek()? == b'{';
        let close = if is_map { b'}' } else { b']' };
        self.at += 1;
        let mut items = Vec::new();
        let mut entries = Vec::new();
        let mut names = HashSet::new();
        loop {
            self.flow_blank();
            if self.peek()? == close {
                break;
            }
            if is_map {
                let is_quoted = matches!(self.peek()?, b'"' | b'\'');
                let Node::Text(name) = self.flow_scalar()? else {
                    return None;
                };
                if !names.insert(name.clone()) {
                    return None;
                }
                self.flow_blank();
                let is_open = |next: u8| b",[]{}".contains(&next);
                let mut value = Node::Null;
                if self.peek()? == b':' {
                    let next = self.source.as_bytes().get(self.at + 1);
                    if !is_quoted && !self.is_space(1) && !next.is_some_and(|next| is_open(*next)) {
                        return None;
                    }
                    self.at += 1;
                    self.flow_blank();
                    if !matches!(self.peek()?, b',' | b'}') {
                        value = self.flow_node()?;
                    }
                }
                entries.push((name, value));
            } else {
                items.push(self.flow_node()?);
            }
            self.flow_blank();
            match self.peek()? {
                b',' => self.at += 1,
                next if next == close => break,
                _ => return None,
            }
        }
        self.at += 1;
        Some(if is_map {
            Node::Map(entries)
        } else {
            Node::List(items)
        })
    }

    fn flow_node(&mut self) -> Option<Node> {
        match self.peek()? {
            b'[' | b'{' => self.nested(Self::flow),
            _ => self.flow_scalar(),
        }
    }

    fn flow_scalar(&mut self) -> Option<Node> {
        if matches!(self.peek()?, b'"' | b'\'') {
            return self.quoted().map(Node::Text);
        }
        let text = self.plain_line(true)?;
        Some(match text {
            "~" | "null" | "Null" | "NULL" => Node::Null,
            _ => Node::Text(text.to_owned()),
        })
    }

    /// 括弧の中の空白。字下げは問わない。
    fn flow_blank(&mut self) {
        loop {
            let from = self.at;
            self.spaces();
            match self.peek() {
                Some(b'\n') => self.at += 1,
                Some(b'#') if self.at > from || self.column() == 0 => self.at += self.line().len(),
                _ => return,
            }
        }
    }
}

/// 折り返した `count` 個の改行。1 つなら空白になり、続けて書けば 1 つ少ない改行になる。
fn push_break(text: &mut String, count: usize) {
    if count == 1 {
        text.push(' ');
    } else {
        text.extend(std::iter::repeat_n('\n', count - 1));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// JSON で書いた値と同じか。
    fn check(source: &str, expected: &str) {
        let expected: Node = serde_json::from_str(expected).unwrap();
        assert_eq!(parse(source), Some(expected), "{source}");
    }

    #[test]
    fn mappings_and_sequences_are_read() {
        check(
            "# 設定\nschema: a.graphql # 後ろ\ndocuments:\n  - src/**/*.graphql\n  - 'b c'\n",
            r#"{"schema": "a.graphql", "documents": ["src/**/*.graphql", "b c"]}"#,
        );
        check(
            "a:\n- x\n- y\nb:\n\n  c: 1\n  d:\ne: ~\n",
            r#"{"a": ["x", "y"], "b": {"c": "1", "d": null}, "e": null}"#,
        );
        check(
            "- a: 1\n  b: 2\n- - x\n  - y\n-\n  z\n-\n- http://h:1/g:\n    headers:\n      A: b\n",
            r#"[{"a": "1", "b": "2"}, ["x", "y"], "z", null,
                {"http://h:1/g": {"headers": {"A": "b"}}}]"#,
        );
        check("---\r\na: b\r\n", r#"{"a": "b"}"#);
        check("\u{feff}a : b", r#"{"a": "b"}"#);
        check("", "null");
        check("# x\n", "null");
        check(
            "\"a\": 'it''s'\n'b': \"\\u3042\\n\\x41\"\n",
            r#"{"a": "it's", "b": "あ\nA"}"#,
        );
        check("a#b: c#d", r#"{"a#b": "c#d"}"#);
    }

    #[test]
    fn long_text_is_folded() {
        check("a: b\n  c\n\n  d # x\ne: f", r#"{"a": "b c\nd", "e": "f"}"#);
        check("a: b\n  - c", r#"{"a": "b - c"}"#);
        check("a: \"b\n  c\n\n  d\\\n  e\"", r#"{"a": "b c\nde"}"#);
        check(
            "a: |\n  b\n   c\n\n  d\n\ne: f",
            r#"{"a": "b\n c\n\nd\n", "e": "f"}"#,
        );
        check("a: >-\n  b\n  c\n\n  d\n", r#"{"a": "b c\nd"}"#);
        check("a: |+\n  b\n\n", r#"{"a": "b\n\n"}"#);
        check("a: |2\n   b\n", r#"{"a": " b\n"}"#);
        check(
            "- |\n  type A {\n    a: Int # x\n  }\n- b",
            r#"["type A {\n  a: Int # x\n}\n", "b"]"#,
        );
    }

    #[test]
    fn flows_are_read() {
        check(
            "a: [b, 'c', {d: e, f}, [], ]\ng: {h: [\n  i, # x\n j\n]}\n",
            r#"{"a": ["b", "c", {"d": "e", "f": null}, []], "g": {"h": ["i", "j"]}}"#,
        );
        let json = r#"{"a":"b","c":{"d":["\ud83d\ude00\/",null]},"e":"http://x"}"#;
        check(json, json);
        check("\n{\n\t\"a\": [\n\t\t\"b\"\n\t]\n}\n", r#"{"a": ["b"]}"#);
    }

    #[test]
    fn what_cannot_be_read_is_refused() {
        for source in [
            "a: &x b\nc: *x",
            "a: !!str b",
            "<<: *x",
            "a: *.graphql",
            "a: b: c",
            "a: b\n c: d",
            "a: - b",
            "a: 1\na: 2",
            "a:\n\tb: c",
            "a: [b",
            "a: {b: c",
            "a: 'b",
            "a: \"\\q\"",
            "a: @b",
            "a: [b] c",
            "a: 'b' c",
            "a: b\n---\nc: d",
            "? a\n: b",
            "%YAML 1.2\n---\na: b",
            "a:\n    b: c\n  d: e",
            "- a\nb: c",
            "a: b\nc",
            "a: \"b\nc\"",
        ] {
            assert_eq!(parse(source), None, "{source}");
        }
    }

    #[test]
    fn deep_and_large_input_is_harmless() {
        assert_eq!(parse(&"- ".repeat(100_000)), None);
        assert_eq!(parse(&"[".repeat(100_000)), None);
        assert_eq!(parse(&"{a: ".repeat(100_000)), None);
        let deep: String = (0..1000).map(|depth| " ".repeat(depth) + "a:\n").collect();
        assert_eq!(parse(&deep), None);
        let start = Instant::now();
        let many: String = (0..50_000).map(|at| format!("k{at}: 'v'\n")).collect();
        assert_eq!(parse(&many).unwrap().entries().len(), 50_000);
        let long = format!("a: {}", "b\n  ".repeat(100_000));
        assert!(parse(&long).is_some());
        assert!(parse(&"a".repeat(1_000_000)).is_some());
        assert!(start.elapsed().as_secs() < 5);
        // どこで切れても、落ちない。
        let source = "a: [b, 'c', {d: \"e\\u3042\"}]\nf: |\n  g\n- h: >-\n   あ\n";
        for (end, _) in source.char_indices() {
            let _ = parse(&source[..end]);
            let _ = parse(&source[end..]);
        }
    }
}
