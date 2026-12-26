//! 折りたたみ。括弧で囲んだ並びと、説明などの複数の行の文字列と、続くコメント。

use crate::syntax::Tree;
use crate::syntax::ast::Value;
use crate::syntax::nodes::Node;
use crate::text::TextRange;

/// 折りたためる所。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fold {
    /// 括弧と引用符を含む全体。
    pub range: TextRange,
    pub kind: FoldKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoldKind {
    /// 括弧で囲んだもの。
    Group,
    /// union の `=` から後ろ。
    Members,
    /// 宣言の説明。
    Description,
    /// 値の文字列。
    String,
    /// 1 行ずつ続くコメント。
    Comment,
}

impl Fold {
    /// たたむと隠れる所。括弧と、文字列とコメントの 1 行目は残す。
    #[must_use]
    pub fn hidden(&self, source: &str) -> TextRange {
        let TextRange { start, end } = self.range;
        let first_line = || {
            let line = self.range.of(source).lines().next().unwrap_or_default();
            TextRange::at(start as usize, line.len()).end
        };
        match self.kind {
            FoldKind::Group => TextRange::new(start + 1, end - 1),
            FoldKind::Members => TextRange::new(start + 1, end),
            FoldKind::Description | FoldKind::String => TextRange::new(first_line(), end - 3),
            FoldKind::Comment => TextRange::new(first_line(), end),
        }
    }
}

/// `tree` の、複数の行にわたるもの。始まりの順。
#[must_use]
pub fn folds(tree: &Tree) -> Vec<Fold> {
    let mut found = Vec::new();
    for definition in &tree.document.definitions {
        collect(tree, Node::Definition(definition), &mut found);
    }
    comments(tree, &mut found);
    found.retain(|fold| fold.range.of(&tree.source).contains('\n'));
    // 始まりが同じなら、外側のものを先にする。
    found.sort_by_key(|fold| (fold.range.start, u32::MAX - fold.range.end));
    found
}

fn collect(tree: &Tree, node: Node, found: &mut Vec<Fold>) {
    let source = &*tree.source;
    let string = match node {
        Node::Description(string) => Some((string.range, FoldKind::Description)),
        Node::Value(Value::String(string)) => Some((string.range, FoldKind::String)),
        _ => None,
    };
    // 閉じていないものは、どこまでか分からない。
    let string = string.filter(|(range, _)| {
        let text = range.of(source);
        text.len() >= 6 && text.starts_with("\"\"\"") && text.ends_with("\"\"\"")
    });
    found.extend(string.map(|(range, kind)| Fold { range, kind }));
    if let Some(range) = node.group() {
        let text = range.of(source);
        let kind = if text.starts_with('=') {
            Some(FoldKind::Members)
        } else {
            let is_closed = text.ends_with([')', '}', ']']) && !tree.ends_with_hole(range);
            is_closed.then_some(FoldKind::Group)
        };
        found.extend(kind.map(|kind| Fold { range, kind }));
    }
    for child in node.children() {
        collect(tree, child, found);
    }
}

/// 自分だけの行にあって、間に何もなく続くコメント。
fn comments(tree: &Tree, found: &mut Vec<Fold>) {
    let source = &*tree.source;
    let is_alone = |comment: &TextRange| {
        let before = &source[..comment.start as usize];
        let line = before.rfind('\n').map_or(0, |newline| newline + 1);
        before[line..].trim().is_empty()
    };
    let mut last: Option<TextRange> = None;
    for comment in tree.comments.iter().copied().filter(is_alone) {
        let follows = last.filter(|last| {
            let between = TextRange::new(last.end, comment.start).of(source);
            between.trim().is_empty() && between.matches('\n').count() == 1
        });
        let range = follows.map_or(comment, |last| last.cover(comment));
        if follows.is_some() {
            found.pop();
        }
        let kind = FoldKind::Comment;
        found.push(Fold { range, kind });
        last = Some(range);
    }
}
