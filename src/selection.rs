//! 選択範囲の拡大。名前・引数・フィールド・選択・定義・ファイルの順に広げる。

use foldhash::HashMap;

use crate::syntax::Tree;
use crate::syntax::nodes::Node;
use crate::text::TextRange;

/// カーソル `offsets` のそれぞれを含む範囲。内側から順に広くなり、最後は文書の全体。GraphQL の外では空。
#[must_use]
pub fn ranges(tree: &Tree, offsets: &[u32]) -> Vec<Vec<TextRange>> {
    let mut finder = Finder {
        tree,
        known: HashMap::default(),
    };
    offsets
        .iter()
        .map(|offset| finder.ranges(*offset))
        .collect()
}

/// 節か、文書の全体の中のもの。
struct Inside<'a> {
    /// すぐ下の節。書かれた順で、重ならない。
    children: Vec<Node<'a>>,
    /// 括弧で囲んだ並びの全体と、その括弧の中の全体。
    groups: [Option<TextRange>; 2],
    /// 文書のコメント。節では空。
    comments: Vec<TextRange>,
}

struct Finder<'a> {
    tree: &'a Tree,
    /// 深さと範囲で引く、もう見た節。多くの位置を尋ねられても、子を 1 度だけ並べる。
    known: HashMap<(usize, TextRange), Inside<'a>>,
}

impl<'a> Finder<'a> {
    fn ranges(&mut self, offset: u32) -> Vec<TextRange> {
        let tree = self.tree;
        let Some(section) = tree.section_at(offset) else {
            return Vec::new();
        };
        let mut found = vec![section.range];
        let whole = self.known.entry((0, section.range)).or_insert_with(|| {
            let definitions = tree.document.definitions.iter().map(Node::Definition);
            let definitions = definitions.filter(|node| section.owns(node.range()));
            let comments = tree.comments.iter().copied();
            Inside {
                children: definitions.collect(),
                groups: [None; 2],
                comments: comments.filter(|comment| section.owns(*comment)).collect(),
            }
        });
        let comment = last_touching(&whole.comments, offset, |comment| comment);
        let mut next = whole.child_at(offset);
        let mut depth = 0;
        while let Some(node) = next {
            found.push(node.range());
            depth += 1;
            let inside = self.known.entry((depth, node.range()));
            let inside = inside.or_insert_with(|| Inside::of(tree, node));
            next = inside.child_at(offset);
            // 次に選ぶものが括弧の外にあれば、括弧は飛ばす。
            let is_around = |range: &TextRange| {
                let next = next.is_none_or(|next| range.contains_range(next.range()));
                !range.is_empty() && range.touches(offset) && next
            };
            found.extend(inside.groups.into_iter().flatten().filter(is_around));
        }
        // すぐ前に接しているものがあれば、そちらを選ぶ。
        let is_after = found.last().is_some_and(|range| range.end == offset);
        found.extend(comment.filter(|comment| !(is_after && comment.start == offset)));
        found.dedup();
        found.reverse();
        found
    }
}

impl<'a> Inside<'a> {
    fn of(tree: &Tree, node: Node<'a>) -> Self {
        let group = node.group();
        let inner = group.filter(|group| !tree.ends_with_hole(*group));
        let inner = inner.and_then(|group| {
            let text = group.of(&tree.source).strip_prefix(['(', '{', '['])?;
            let text = text.strip_suffix([')', '}', ']'])?;
            let blank = text.len() - text.trim_start().len();
            let start = group.start as usize + 1 + blank;
            Some(TextRange::at(start, text.trim().len()))
        });
        Self {
            children: node.children(),
            groups: [group, inner],
            comments: Vec::new(),
        }
    }

    fn child_at(&self, offset: u32) -> Option<Node<'a>> {
        last_touching(&self.children, offset, Node::range)
    }
}

/// 書かれた順で重ならない `items` のうち、`offset` を含むもの。続けて書かれたものの境では、始まる方を選ぶ。
fn last_touching<T: Copy>(items: &[T], offset: u32, range: impl Fn(T) -> TextRange) -> Option<T> {
    let end = items.partition_point(|item| range(*item).start <= offset);
    let last = items[..end].last().copied();
    last.filter(|item| range(*item).touches(offset))
}
