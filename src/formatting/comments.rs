// Prettier の src/main/comments/attach.js（コミット 1e091656dc8fc802b8b555db8ce891fbdc130bca）から移した。著作権表示は THIRD_PARTY_LICENSES。

//! コメントを置く所。
//!
//! どのコメントも、すぐ前か後ろの節に付ける。決め方は Prettier とほぼ同じで、
//! 自分だけの行にあれば後ろの節に、行の終わりにあれば前の節に付ける。

use foldhash::HashMap;

use crate::syntax::Tree;
use crate::syntax::ast::Definition;
use crate::syntax::nodes::Node;
use crate::text::TextRange;

/// 節ではない字句で、コメントが越えると、整形のたびに場所が変わってしまう所。Prettier は越えてしまう。
#[derive(Clone, Copy, Default)]
struct Walls {
    /// 括弧の並び。閉じる括弧の手前のコメントは、外に出さない。
    group: Option<TextRange>,
    /// 説明のある定義の `type` など。前のコメントは説明に、後ろのものは名前に付ける。
    keyword: Option<TextRange>,
}

impl Walls {
    fn of(node: Node) -> Self {
        let keyword = match node {
            Node::Definition(node) => match node {
                Definition::Operation(node) => node.description.and(node.keyword),
                Definition::Fragment(node) => node.description.and(Some(node.keyword)),
                Definition::Schema(node) => node.description.and(Some(node.keyword)),
                Definition::Type(node) => node.description.and(Some(node.keyword)),
                Definition::Directive(node) => node.description.and(Some(node.keyword)),
            },
            _ => None,
        };
        Self {
            group: node.group(),
            keyword,
        }
    }

    fn hide_following(self, comment: u32, node: TextRange) -> bool {
        let is_inside = |group: TextRange| group.contains(comment) && group.end <= node.start;
        self.group.is_some_and(is_inside)
            || self.keyword.is_some_and(|keyword| comment < keyword.start)
    }

    fn hide_preceding(self, comment: u32, node: TextRange) -> bool {
        let is_between = |keyword: TextRange| node.end <= keyword.start && keyword.end <= comment;
        self.keyword.is_some_and(is_between)
    }
}

/// 節ごとのコメント。範囲の同じ節が重なるときは、外側のものを先に取り出す。
#[derive(Default)]
pub struct Comments {
    leading: HashMap<TextRange, Vec<TextRange>>,
    trailing: HashMap<TextRange, Vec<TextRange>>,
    /// 中に節のない `{ }` と `[ ]` の、中のもの。
    dangling: HashMap<TextRange, Vec<TextRange>>,
}

impl Comments {
    pub fn of(tree: &Tree) -> Self {
        let mut comments = Self::default();
        let whole = TextRange::at(0, tree.source.len());
        let definitions = tree.document.definitions.iter().map(Node::Definition);
        comments.place(
            &tree.source,
            whole,
            Walls::default(),
            definitions,
            &tree.comments,
        );
        comments
    }

    pub fn take_leading(&mut self, node: TextRange) -> Vec<TextRange> {
        self.leading.remove(&node).unwrap_or_default()
    }

    pub fn take_trailing(&mut self, node: TextRange) -> Vec<TextRange> {
        self.trailing.remove(&node).unwrap_or_default()
    }

    pub fn take_dangling(&mut self, node: TextRange) -> Vec<TextRange> {
        self.dangling.remove(&node).unwrap_or_default()
    }

    /// `enclosing` の中のコメント `left` を、`children` と、その中に付ける。
    fn place<'a>(
        &mut self,
        source: &str,
        enclosing: TextRange,
        walls: Walls,
        children: impl IntoIterator<Item = Node<'a>>,
        mut left: &[TextRange],
    ) {
        let mut preceding = None;
        for child in children {
            if left.is_empty() {
                return;
            }
            let range = child.range();
            let (before, after) = split(left, range.start);
            for comment in before {
                let start = comment.start;
                let preceding = preceding.filter(|node| !walls.hide_preceding(start, *node));
                let following = (!walls.hide_following(start, range)).then_some(range);
                self.attach(source, *comment, enclosing, preceding, following);
            }
            let (inside, after) = split(after, range.end);
            if !inside.is_empty() {
                self.place(source, range, Walls::of(child), child.children(), inside);
            }
            left = after;
            preceding = Some(range);
        }
        for comment in left {
            self.attach(source, *comment, enclosing, preceding, None);
        }
    }

    fn attach(
        &mut self,
        source: &str,
        comment: TextRange,
        enclosing: TextRange,
        preceding: Option<TextRange>,
        following: Option<TextRange>,
    ) {
        let is_leading = preceding.is_none() || starts_line(source, comment.start);
        let (found, node) = match (preceding, following) {
            (_, Some(following)) if is_leading => (&mut self.leading, following),
            (Some(preceding), _) => (&mut self.trailing, preceding),
            (None, _) => (&mut self.dangling, enclosing),
        };
        found.entry(node).or_default().push(comment);
    }
}

/// `offset` より前に始まるものと、残り。
fn split(comments: &[TextRange], offset: u32) -> (&[TextRange], &[TextRange]) {
    comments.split_at(comments.partition_point(|comment| comment.start < offset))
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

/// `text` の終わりの、改行 1 つを除いたもの。改行で終わらなければ `None`。
fn without_newline(text: &str) -> Option<&str> {
    let before = text.strip_suffix('\n').map(|text| {
        let carriage = text.strip_suffix('\r');
        carriage.unwrap_or(text)
    });
    before.or_else(|| text.strip_suffix('\r'))
}

fn trim_spaces(text: &str) -> &str {
    text.trim_end_matches([' ', '\t'])
}

/// `offset` が、前の行の改行の後の、最初の字か。
pub fn starts_line(source: &str, offset: u32) -> bool {
    without_newline(trim_spaces(&source[..offset as usize])).is_some()
}

/// `offset` の行のすぐ前が、空の行か。
pub fn follows_blank_line(source: &str, offset: u32) -> bool {
    let before = without_newline(trim_spaces(&source[..offset as usize]));
    before.is_some_and(|before| without_newline(trim_spaces(before)).is_some())
}

/// `offset` の後ろに、`skipped` と空白しかないまま行が終わり、次の行が空か。
pub fn precedes_blank_line(source: &str, offset: u32, skipped: &[u8]) -> bool {
    let bytes = source.as_bytes();
    let mut at = offset as usize;
    let ends_line = |at: &mut usize| match bytes.get(*at) {
        Some(b'\r') => {
            *at += if bytes.get(*at + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            true
        }
        Some(b'\n') => {
            *at += 1;
            true
        }
        _ => false,
    };
    while bytes
        .get(at)
        .is_some_and(|byte| is_space(*byte) || skipped.contains(byte))
    {
        at += 1;
    }
    if !ends_line(&mut at) {
        return false;
    }
    while bytes.get(at).is_some_and(|byte| is_space(*byte)) {
        at += 1;
    }
    ends_line(&mut at)
}
