//! 整形した文書と元の文書の違いを、小さな編集にする。
//!
//! 2 つの字句の列は同じなので、字句の間を 1 つずつ比べ、違う所だけを置き換える。字句に触れないので、一部だけを
//! 当てても文書の意味は変わらない。

use super::{Edit, MAX_EDITS, MAX_TOKENS, Unformatted};
use crate::embedded::Section;
use crate::syntax::ast::StringValue;
use crate::syntax::lexer::{Kind, Lexed, Token, lex};
use crate::syntax::strings;
use crate::text::TextRange;

/// 比べる文書。
pub struct Side<'a> {
    text: &'a str,
    /// 最後は [`Kind::Eof`]。
    tokens: Vec<Token>,
    /// 行末の空白を除いた範囲。
    comments: Vec<TextRange>,
}

impl<'a> Side<'a> {
    /// 字句かコメントが多すぎれば [`Unformatted::TooLarge`]。
    pub fn new(text: &'a str, section: &Section) -> Result<Self, Unformatted> {
        let Lexed {
            mut tokens,
            mut comments,
            ..
        } = lex(text, section);
        if tokens.len() + comments.len() > MAX_TOKENS {
            return Err(Unformatted::TooLarge);
        }
        tokens.retain(|token| !matches!(token.kind, Kind::Pipe | Kind::Amp));
        for comment in &mut comments {
            *comment = TextRange::at(comment.start as usize, comment.of(text).trim_end().len());
        }
        Ok(Self {
            text,
            tokens,
            comments,
        })
    }

    /// `output` にする編集。前から順に並び、重ならない。`start` は、整形する所の始まり。`asked` があれば、その外を
    /// 変えない。
    ///
    /// 字句かコメントに違いがあれば [`Unformatted::Unsure`]。`|` と `&` は、先頭のものが増減するので比べない。
    pub fn edits_to(
        &self,
        output: &str,
        start: u32,
        asked: Option<TextRange>,
    ) -> Result<Vec<Edit>, Unformatted> {
        let after = Side::new(output, &Section::whole(output))?;
        if !self.is_same(&after) {
            return Err(Unformatted::Unsure);
        }
        let mut finder = Finder {
            before: self,
            after: &after,
            asked,
            found: Vec::new(),
        };
        finder.run(start);
        Ok(if finder.found.len() > MAX_EDITS {
            joined(self.text, &finder.found)
        } else {
            finder.found
        })
    }

    fn is_same(&self, other: &Self) -> bool {
        let written = |side: &Self, token: &Token| {
            if token.kind == Kind::BlockString {
                let string = StringValue {
                    range: token.range,
                    is_block: true,
                };
                strings::value(side.text, string).into_owned()
            } else {
                token.range.of(side.text).to_owned()
            }
        };
        let mut tokens = self.tokens.iter().zip(&other.tokens);
        let mut comments = self.comments.iter().zip(&other.comments);
        self.tokens.len() == other.tokens.len()
            && self.comments.len() == other.comments.len()
            && tokens.all(|(own, new)| {
                own.kind == new.kind
                    && (own.range.of(self.text) == new.range.of(other.text)
                        || written(self, own) == written(other, new))
            })
            && comments.all(|(own, new)| own.of(self.text) == new.of(other.text))
    }

    /// `at` 番目からのコメントのうち、`offset` より前にあるものの後の番号。
    fn comments_before(&self, at: usize, offset: u32) -> usize {
        let left = self.comments[at..].iter();
        at + left.take_while(|comment| comment.start < offset).count()
    }
}

struct Finder<'a> {
    before: &'a Side<'a>,
    after: &'a Side<'a>,
    asked: Option<TextRange>,
    found: Vec<Edit>,
}

impl Finder<'_> {
    fn run(&mut self, start: u32) {
        let (before, after) = (self.before, self.after);
        // まだ比べていない所の始まりと、そこからのコメントの番号。
        let mut start = (start, 0);
        let mut comment = 0;
        let mut is_moved = false;
        for (own, new) in before.tokens.iter().zip(&after.tokens) {
            let own_comment = before.comments_before(comment, own.range.start);
            let new_comment = after.comments_before(comment, new.range.start);
            // コメントが字句をまたいで動いたら、元に揃う所までを、1 つの編集にする。
            if own_comment != new_comment {
                is_moved = true;
                continue;
            }
            let gap = |start: (u32, u32), end: (u32, u32)| {
                (
                    TextRange::new(start.0, end.0),
                    TextRange::new(start.1, end.1),
                )
            };
            let end = (own.range.start, new.range.start);
            let mut parts = Vec::new();
            let mut at = start;
            for comment in comment..own_comment {
                let (own, new) = (before.comments[comment], after.comments[comment]);
                parts.push(gap(at, (own.start, new.start)));
                at = (own.end, new.end);
            }
            parts.push(gap(at, end));
            // `|` と `&` も、コメントをまたいで動く。
            let has_separator = |text: &str| text.contains(['|', '&']);
            is_moved |= parts.iter().any(|(own, new)| {
                parts.len() > 1
                    && has_separator(own.of(before.text)) != has_separator(new.of(after.text))
            });
            if is_moved {
                parts = vec![gap(start, end)];
            }
            parts.into_iter().for_each(|part| self.replace(part));
            if own.kind == Kind::BlockString {
                self.replace((own.range, new.range));
            }
            start = (own.range.end, new.range.end);
            comment = own_comment;
            is_moved = false;
        }
    }

    /// `own` を `new` の内容にする。行の数が同じなら、行ごとに編集を分ける。
    fn replace(&mut self, (own, new): (TextRange, TextRange)) {
        let (old_text, new_text) = (own.of(self.before.text), new.of(self.after.text));
        if old_text == new_text {
            return;
        }
        let (old_lines, new_lines) = (lines(old_text), lines(new_text));
        let mut found = Vec::new();
        if old_lines.len() == new_lines.len() {
            let mut at = own.start as usize;
            for (old, new) in old_lines.into_iter().zip(new_lines) {
                found.extend(narrowed(at, old, new));
                at += old.len();
            }
        } else {
            found.extend(narrowed(own.start as usize, old_text, new_text));
        }
        // 一部だけを当てると、`"""` の中の字下げが揃わなくなる。
        let is_asked = |edit: &Edit| {
            self.asked
                .is_none_or(|asked| asked.contains_range(edit.range))
        };
        if found.iter().all(is_asked) {
            self.found.append(&mut found);
        }
    }
}

/// `edits` を、すべての間も書き直す 1 つの編集にしたもの。1 つずつ送ると、整形した文書の何十倍にもなる。
fn joined(source: &str, edits: &[Edit]) -> Vec<Edit> {
    let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
        return Vec::new();
    };
    let range = first.range.cover(last.range);
    let mut text = String::new();
    let mut at = range.start;
    for edit in edits {
        text += TextRange::new(at, edit.range.start).of(source);
        text += &edit.text;
        at = edit.range.end;
    }
    vec![Edit { range, text }]
}

/// 改行を含む行。改行で終わっていれば、最後は空。
fn lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    if text.is_empty() || text.ends_with('\n') {
        lines.push("");
    }
    lines
}

/// 位置 `at` の `old` を `new` にする、いちばん小さな編集。同じなら `None`。
fn narrowed(at: usize, old: &str, new: &str) -> Option<Edit> {
    if old == new {
        return None;
    }
    let pairs = old.char_indices().zip(new.chars());
    let same = pairs.take_while(|((_, old), new)| old == new);
    let mut start = same.last().map_or(0, |((at, old), _)| at + old.len_utf8());
    // `\r\n` の間では分けない。
    if old[..start].ends_with('\r') {
        start -= 1;
    }
    let (old_rest, new_rest) = (&old[start..], &new[start..]);
    let pairs = old_rest.chars().rev().zip(new_rest.chars().rev());
    let same = pairs.take_while(|(old, new)| old == new);
    let mut end: usize = same.map(|(old, _)| old.len_utf8()).sum();
    let splits = |text: &str| {
        text[text.len() - end..].starts_with('\n') && text[..text.len() - end].ends_with('\r')
    };
    if splits(old_rest) || splits(new_rest) {
        end -= 1;
    }
    Some(Edit {
        range: TextRange::at(at + start, old_rest.len() - end),
        text: new_rest[..new_rest.len() - end].to_owned(),
    })
}
