//! 整形への答え。編集は [`crate::formatting`] が作る。

use std::path::Path;

use lsp_server::{ErrorCode, ResponseError};
use lsp_types::{FormattingOptions, Range, TextEdit};
use serde_json::Value;

use super::position::Positions;
use super::query::{Answer, Client, Each, Snapshot, error, is_replaced};
use crate::formatting::{Options, Unformatted, format};
use crate::locale::localized;
use crate::sources::Sources as _;
use crate::text::TextRange;

/// ファイル `path` を整形する編集。`range` があれば、その中だけ。整形しなければ `null`。
///
/// 絵文字の片側だけを書き写すことになるときも、整形しない。相手の文書の片側が `U+FFFD` に変わる。
///
/// # Errors
///
/// 大きすぎるとき。
pub fn edits(
    snapshot: &Snapshot,
    path: &Path,
    range: Option<Range>,
    asked: &FormattingOptions,
    client: Client,
) -> Result<Answer, ResponseError> {
    let Some(tree) = snapshot.tree(path) else {
        return Answer::new(Value::Null, client.locale);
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
    let edits = match format(&tree, range, options) {
        Ok(edits) => edits,
        Err(Unformatted::Unsure) => return Answer::new(Value::Null, client.locale),
        Err(Unformatted::TooLarge) => {
            let message = localized!(
                client.locale,
                "The document is too large to format",
                "文書が大きすぎるので、整形しない"
            );
            return Err(error(ErrorCode::RequestFailed, &message));
        }
    };
    // 書く文字は、この文書から来たものだけ。
    if snapshot.has_halves(path) && edits.iter().any(|edit| is_replaced(&edit.text)) {
        return Answer::new(Value::Null, client.locale);
    }
    let ends = edits.iter();
    let ends = ends.flat_map(|edit| [edit.range.start, edit.range.end]);
    let positions = Positions::new(client.encoding, tree.source.as_bytes(), ends.collect());
    let edits = edits.iter().map(|edit| TextEdit {
        range: positions.range(edit.range),
        new_text: edit.text.clone(),
    });
    Answer::new(Each(edits), client.locale)
}
