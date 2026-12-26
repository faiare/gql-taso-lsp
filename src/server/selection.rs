//! 選択範囲の拡大への答え。範囲は [`crate::selection`] が見つける。

use std::path::Path;

use lsp_types::{Position, Range, SelectionRange};
use serde_json::{Value, json};

use super::position::Positions;
use super::query::{Client, Snapshot};
use crate::selection::ranges;
use crate::sources::Sources as _;

/// `asked` のそれぞれの位置について、内側から広がる範囲。順は `asked` と同じ。
///
/// GraphQL の外の位置には、仕様のとおり、その位置の空の範囲を返す。外だけを尋ねられたら `null`。
pub fn answer(snapshot: &Snapshot, path: &Path, asked: &[Position], client: Client) -> Value {
    let Some(tree) = snapshot.tree(path) else {
        return Value::Null;
    };
    let offsets = asked.iter().map(|position| {
        let offset = client.encoding.offset(&tree.source, *position);
        u32::try_from(offset).unwrap_or(u32::MAX)
    });
    let found: Vec<_> = offsets.map(|offset| ranges(&tree, offset)).collect();
    if found.iter().all(Vec::is_empty) {
        return Value::Null;
    }
    let ends = found.iter().flatten();
    let ends = ends.flat_map(|range| [range.start, range.end]);
    let positions = Positions::new(client.encoding, tree.source.as_bytes(), ends.collect());
    let found = found.into_iter().zip(asked).map(|(ranges, position)| {
        let widest_first = ranges.into_iter().rev();
        let found = widest_first.fold(None, |parent, range| {
            Some(SelectionRange {
                range: positions.range(range),
                parent: parent.map(Box::new),
            })
        });
        found.unwrap_or(SelectionRange {
            range: Range::new(*position, *position),
            parent: None,
        })
    });
    json!(found.collect::<Vec<_>>())
}
