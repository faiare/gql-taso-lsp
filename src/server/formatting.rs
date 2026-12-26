//! 整形への答え。編集は [`crate::formatting`] が作る。

use std::path::Path;

use lsp_types::{FormattingOptions, Range, TextEdit};
use serde_json::{Value, json};

use super::position::Positions;
use super::query::{Client, Snapshot};
use crate::formatting::{Options, format};
use crate::sources::Sources as _;
use crate::text::TextRange;

/// ファイル `path` を整形する編集。`range` があれば、その中だけ。整形しなければ `null`。
pub fn edits(
    snapshot: &Snapshot,
    path: &Path,
    range: Option<Range>,
    asked: &FormattingOptions,
    client: Client,
) -> Value {
    let Some(tree) = snapshot.tree(path) else {
        return Value::Null;
    };
    let range = range.map(|range| {
        let start = client.encoding.offset(&tree.source, range.start);
        let end = client.encoding.offset(&tree.source, range.end);
        TextRange::at(start, end.saturating_sub(start))
    });
    let options = Options {
        tab_width: usize::try_from(asked.tab_size).unwrap_or(usize::MAX),
        uses_tabs: !asked.insert_spaces,
    };
    let Some(edits) = format(&tree, range, options) else {
        return Value::Null;
    };
    let ends = edits.iter();
    let ends = ends.flat_map(|edit| [edit.range.start, edit.range.end]);
    let positions = Positions::new(client.encoding, tree.source.as_bytes(), ends.collect());
    let edits = edits.into_iter().map(|edit| TextEdit {
        range: positions.range(edit.range),
        new_text: edit.text,
    });
    json!(edits.collect::<Vec<_>>())
}
