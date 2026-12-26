//! 選択範囲の拡大。名前・引数・フィールド・選択・定義・ファイルの順に広げる。

use crate::syntax::Tree;
use crate::syntax::nodes::Node;
use crate::text::TextRange;

/// カーソル `offset` を含む範囲。内側から順に広くなり、最後は文書の全体。GraphQL の外では空。
#[must_use]
pub fn ranges(tree: &Tree, offset: u32) -> Vec<TextRange> {
    let Some(section) = tree.section_at(offset) else {
        return Vec::new();
    };
    let mut found = vec![section.range];
    let definitions = tree.document.definitions.iter().map(Node::Definition);
    let definitions = definitions.filter(|node| section.owns(node.range()));
    expand(tree, definitions.collect(), offset, &mut found);
    let comments = tree.comments.iter().copied();
    let mut comments = comments.filter(|comment| section.owns(*comment));
    // すぐ前に接しているものがあれば、そちらを選ぶ。
    let is_after = found.last().is_some_and(|range| range.end == offset);
    found.extend(
        comments.find(|comment| comment.touches(offset) && !(is_after && comment.start == offset)),
    );
    found.dedup();
    found.reverse();
    found
}

fn expand(tree: &Tree, nodes: Vec<Node>, offset: u32, found: &mut Vec<TextRange>) {
    // 続けて書かれたものの境では、始まる方を選ぶ。
    let touched = |nodes: Vec<_>| {
        let mut nodes = nodes.into_iter().rev();
        nodes.find(|node: &Node| node.range().touches(offset))
    };
    let mut next = touched(nodes);
    while let Some(node) = next {
        found.push(node.range());
        next = touched(node.children());
        let Some(group) = node.group() else {
            continue;
        };
        // 括弧の中の全体。
        let text = group.of(&tree.source);
        let inner = text.strip_prefix(['(', '{', '[']);
        let inner = inner.filter(|_| !tree.ends_with_hole(group));
        let inner = inner.and_then(|text| text.strip_suffix([')', '}', ']']));
        let inner = inner.map(|text| {
            let blank = text.len() - text.trim_start().len();
            TextRange::at(group.start as usize + 1 + blank, text.trim().len())
        });
        // 次に選ぶものが括弧の外にあれば、括弧は飛ばす。
        let is_around = |range: &TextRange| {
            let next = next.is_none_or(|next| range.contains_range(next.range()));
            !range.is_empty() && range.touches(offset) && next
        };
        found.extend([Some(group), inner].into_iter().flatten().filter(is_around));
    }
}
