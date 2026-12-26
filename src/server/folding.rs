//! 折りたたみへの答え。範囲は [`crate::folding`] が見つける。

use std::cmp::Reverse;
use std::path::Path;

use lsp_types::{FoldingRange, FoldingRangeKind};
use serde_json::{Value, json};

use super::position::Positions;
use super::query::{Client, Snapshot};
use crate::folding::{FoldKind, folds};
use crate::sources::Sources as _;

/// 相手の受け取れる折りたたみ。
#[derive(Clone, Copy)]
pub struct Folding {
    /// 行の途中からは、たためない。
    only_lines: bool,
    limit: usize,
}

impl Folding {
    /// `declared` は、相手の宣言した `textDocument.foldingRange`。
    pub fn new(declared: &Value) -> Self {
        let limit = declared["rangeLimit"].as_u64();
        Self {
            only_lines: declared["lineFoldingOnly"] == true,
            limit: limit.map_or(usize::MAX, |limit| {
                usize::try_from(limit).unwrap_or(usize::MAX)
            }),
        }
    }
}

pub fn answer(snapshot: &Snapshot, path: &Path, client: Client) -> Value {
    let Some(tree) = snapshot.tree(path) else {
        return Value::Null;
    };
    let source = &*tree.source;
    let folds: Vec<_> = folds(&tree)
        .into_iter()
        .map(|fold| (fold, fold.hidden(source)))
        .collect();
    let ends = folds.iter();
    let ends = ends.flat_map(|(fold, hidden)| [fold.range.end, hidden.start, hidden.end]);
    let positions = Positions::new(client.encoding, source.as_bytes(), ends.collect());
    let Folding { only_lines, limit } = client.folding;
    let found = folds.into_iter().filter_map(|(fold, hidden)| {
        let range = positions.range(hidden);
        let mut end_line = range.end.line;
        if only_lines {
            // 閉じる括弧や、後ろに続くもののある行は隠さない。
            let after = source[fold.range.end as usize..].lines().next();
            let has_more = after.is_some_and(|after| !after.trim().is_empty());
            end_line -= u32::from(has_more || fold.kind == FoldKind::Group);
        }
        let is_comment = matches!(fold.kind, FoldKind::Description | FoldKind::Comment);
        (range.start.line < end_line).then(|| FoldingRange {
            start_line: range.start.line,
            start_character: (!only_lines).then_some(range.start.character),
            end_line,
            end_character: (!only_lines).then_some(range.end.character),
            kind: is_comment.then_some(FoldingRangeKind::Comment),
            collapsed_text: None,
        })
    });
    let mut found: Vec<_> = found.collect();
    if only_lines {
        // 同じ行から始まるものは、見分けられない。
        found.sort_by_key(|fold| (fold.start_line, Reverse(fold.end_line)));
        found.dedup_by_key(|fold| fold.start_line);
    }
    if found.len() > limit {
        found.sort_by_key(|fold| Reverse(fold.end_line - fold.start_line));
        found.truncate(limit);
        found.sort_by_key(|fold| (fold.start_line, fold.start_character));
    }
    json!(found)
}
