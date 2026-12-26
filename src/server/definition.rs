//! 定義への答え。

use std::path::Path;

use lsp_types::{LocationLink, Position};
use serde_json::{Value, json};

use super::places::Places;
use super::query::{Client, Snapshot};
use crate::declarations::declarations;
use crate::resolve;
use crate::sources::Sources as _;

pub fn answer(snapshot: &Snapshot, path: &Path, position: Position, client: Client) -> Value {
    let Some(tree) = snapshot.tree(path) else {
        return Value::Null;
    };
    let schema = snapshot.index.schema(path);
    let offset = client.encoding.offset(&tree.source, position);
    let offset = u32::try_from(offset).unwrap_or(u32::MAX);
    let Some(occurrence) = resolve::at(&tree, schema, offset) else {
        return Value::Null;
    };
    let mut places = Places::new(snapshot, client);
    let found = declarations(occurrence.symbol, path, &tree, schema);
    let found = found.iter().filter_map(|place| places.location(place));
    if !client.definition_links {
        return json!(found.collect::<Vec<_>>());
    }
    let origin = client
        .encoding
        .range(tree.source.as_bytes(), occurrence.range);
    let links = found.map(|location| LocationLink {
        origin_selection_range: Some(origin),
        target_uri: location.uri,
        target_range: location.range,
        target_selection_range: location.range,
    });
    json!(links.collect::<Vec<_>>())
}
