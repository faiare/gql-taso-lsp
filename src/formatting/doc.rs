// Prettier の src/document/printer/printer.js（コミット 1e091656dc8fc802b8b555db8ce891fbdc130bca）から移した。著作権表示は THIRD_PARTY_LICENSES。

//! 幅に収まれば 1 行に、収まらなければ折り返す文書の部品と、その並べ方。
//!
//! Prettier と同じ規則で並べ、同じ所で折り返す。

use std::borrow::Cow;

use super::width::width;
use super::{MAX_OUTPUT, Options, Unformatted};

#[derive(Debug)]
pub enum Doc<'a> {
    Text(Cow<'a, str>),
    Line(Line),
    Seq(Seq<'a>),
    Indent(Seq<'a>),
    /// 1 行に収まらなければ、すぐ中の [`Line::Space`] と [`Line::Soft`] がすべて改行になる。
    Group(Seq<'a>),
    /// 折り返したときと、1 行に収まるときで違うもの。
    IfBroken {
        broken: Seq<'a>,
        flat: &'static str,
    },
    /// 次の改行のすぐ前に置くコメント。
    Suffix(Suffix<'a>),
    /// 待っている [`Doc::Suffix`] があれば、改行する。
    Boundary,
}

#[derive(Clone, Copy, Debug)]
pub struct Suffix<'a> {
    pub text: &'a str,
    /// 前に置く改行の数。0 なら、行の終わりに続ける。
    pub newlines: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// 折り返さなければ空白。
    Space,
    /// 折り返さなければ、何もない。
    Soft,
    /// 必ず改行する。
    Hard,
    /// 必ず改行し、前の行の終わりの空白も残す。`"""` の中で使う。
    Kept,
}

/// 続けて並べるもの。
#[derive(Debug, Default)]
pub struct Seq<'a> {
    docs: Vec<Doc<'a>>,
    /// 中に必ず改行するものがあり、外側のグループも折り返すか。
    is_broken: bool,
}

impl<'a> Seq<'a> {
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    pub fn push(&mut self, doc: Doc<'a>) -> &mut Self {
        self.is_broken |= match &doc {
            Doc::Line(line) => matches!(line, Line::Hard | Line::Kept),
            Doc::Seq(inner) | Doc::Indent(inner) | Doc::Group(inner) => inner.is_broken,
            // コメントの後には、何も続けられない。
            Doc::Suffix(_) => true,
            Doc::Text(_) | Doc::IfBroken { .. } | Doc::Boundary => false,
        };
        self.docs.push(doc);
        self
    }

    pub fn text(&mut self, text: impl Into<Cow<'a, str>>) -> &mut Self {
        self.push(Doc::Text(text.into()))
    }

    pub fn line(&mut self, line: Line) -> &mut Self {
        self.push(Doc::Line(line))
    }

    /// そのまま並べるもの。1 つだけなら包まない。大きなファイルでは、数百万になる。
    pub fn into_doc(mut self) -> Doc<'a> {
        if self.docs.len() == 1 {
            self.docs.remove(0)
        } else {
            Doc::Seq(self)
        }
    }

    /// [`Doc::Group`]。文字だけなら、折り返しようがないので包まない。
    pub fn into_group(self) -> Doc<'a> {
        if matches!(self.docs[..], [Doc::Text(_)]) {
            self.into_doc()
        } else {
            Doc::Group(self)
        }
    }
}

/// これから置くもの。字下げの段数と、中の行を折り返すかと、中身。
type Command<'d, 'a> = (usize, bool, &'d Doc<'a>);

struct Output {
    text: String,
    /// いまの行の幅。
    column: usize,
    /// まだ書いていない字下げの段数。何も書かずに改行した行には、空白を残さない。
    indent: Option<usize>,
}

impl Output {
    fn write(&mut self, text: &str, options: Options) {
        if text.is_empty() {
            return;
        }
        if let Some(depth) = self.indent.take() {
            let (unit, count) = if options.uses_tabs {
                ("\t", depth)
            } else {
                (" ", depth * options.tab_width)
            };
            (0..count).for_each(|_| self.text.push_str(unit));
        }
        self.text.push_str(text);
        self.column += width(text);
    }

    fn trim(&mut self) {
        let length = self.text.trim_end_matches([' ', '\t']).len();
        self.text.truncate(length);
    }

    fn newline(&mut self, indent: usize, line: Line, options: Options) {
        if line != Line::Kept && self.indent.is_none() {
            self.trim();
        }
        self.text.push('\n');
        self.indent = Some(indent);
        self.column = indent * options.tab_width;
    }

    /// 待っていたコメントを、字下げの段数とともに受け取って置く。
    fn release(&mut self, suffixes: &mut Vec<(usize, Suffix)>, options: Options) {
        for (at, (indent, suffix)) in suffixes.drain(..).enumerate() {
            // 前のコメントと同じ行に置くと、1 つになってしまう。
            let newlines = suffix.newlines.max(at.min(1));
            if newlines == 0 {
                self.trim();
                self.write(" ", options);
            }
            (0..newlines).for_each(|_| self.newline(indent, Line::Hard, options));
            self.write(suffix.text, options);
        }
    }
}

/// `doc` を、幅 `limit` に収めた文字列にする。改行は `\n`。
pub fn print(doc: &Doc, options: Options, limit: usize) -> Result<String, Unformatted> {
    let mut output = Output {
        text: String::new(),
        column: 0,
        indent: None,
    };
    let mut suffixes = Vec::new();
    let mut commands: Vec<Command> = vec![(0, true, doc)];
    loop {
        if output.text.len() > MAX_OUTPUT {
            return Err(Unformatted::TooLarge);
        }
        let Some((indent, is_broken, doc)) = commands.pop() else {
            // 改行がないまま終わったら、待っていたものを置く。
            output.release(&mut suffixes, options);
            return Ok(output.text);
        };
        match doc {
            Doc::Text(text) => output.write(text, options),
            Doc::Seq(seq) => push(&mut commands, indent, is_broken, seq),
            Doc::Indent(seq) => push(&mut commands, indent + 1, is_broken, seq),
            Doc::Group(seq) => {
                let is_flat = !seq.is_broken
                    && (!is_broken || fits(seq, &commands, limit.checked_sub(output.column)));
                push(&mut commands, indent, !is_flat, seq);
            }
            Doc::IfBroken { broken, .. } if is_broken => {
                push(&mut commands, indent, is_broken, broken);
            }
            Doc::IfBroken { flat, .. } => output.write(flat, options),
            Doc::Suffix(suffix) => suffixes.push((indent, *suffix)),
            Doc::Boundary if suffixes.is_empty() => {}
            Doc::Boundary => {
                output.release(&mut suffixes, options);
                output.newline(indent, Line::Hard, options);
            }
            Doc::Line(Line::Soft) if !is_broken => {}
            Doc::Line(Line::Space) if !is_broken => output.write(" ", options),
            Doc::Line(line) => {
                output.release(&mut suffixes, options);
                output.newline(indent, *line, options);
            }
        }
    }
}

fn push<'d, 'a>(
    commands: &mut Vec<Command<'d, 'a>>,
    indent: usize,
    is_broken: bool,
    seq: &'d Seq<'a>,
) {
    let docs = seq.docs.iter().rev();
    commands.extend(docs.map(|doc| (indent, is_broken, doc)));
}

/// 折り返さずに並べた `seq` と、`rest`（後ろのものほど先に置く）の次の改行までが、幅 `left` に収まるか。
fn fits(seq: &Seq, rest: &[Command], left: Option<usize>) -> bool {
    let Some(mut left) = left else {
        return false;
    };
    let mut rest = rest.iter().rev();
    let mut docs: Vec<(bool, &Doc)> = seq.docs.iter().rev().map(|doc| (false, doc)).collect();
    // 行末の空白は、除かれるので数えない。
    let mut has_space = false;
    loop {
        let next = docs.pop();
        let next = next.or_else(|| rest.next().map(|(_, is_broken, doc)| (*is_broken, *doc)));
        let Some((is_broken, doc)) = next else {
            return true;
        };
        let text = match doc {
            Doc::Text(text) => &**text,
            Doc::IfBroken { flat, .. } if !is_broken => flat,
            Doc::Seq(seq) | Doc::Indent(seq) | Doc::IfBroken { broken: seq, .. } => {
                docs.extend(seq.docs.iter().rev().map(|doc| (is_broken, doc)));
                continue;
            }
            Doc::Group(seq) => {
                let is_broken = is_broken || seq.is_broken;
                docs.extend(seq.docs.iter().rev().map(|doc| (is_broken, doc)));
                continue;
            }
            Doc::Line(line) => {
                if is_broken || matches!(line, Line::Hard | Line::Kept) {
                    return true;
                }
                has_space |= *line == Line::Space;
                continue;
            }
            Doc::Suffix(_) | Doc::Boundary => continue,
        };
        if !text.is_empty() {
            let needed = width(text) + usize::from(has_space);
            has_space = false;
            let Some(after) = left.checked_sub(needed) else {
                return false;
            };
            left = after;
        }
    }
}
