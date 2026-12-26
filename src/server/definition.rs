//! 定義・型の定義・実装への答え。

use lsp_types::LocationLink;
use serde_json::{Value, json};

use super::places::Places;
use super::pointed::Pointed;
use crate::declarations::{Origin, Place, declarations, implementations, type_declarations};
use crate::resolve::Occurrence;

pub fn declared(pointed: &Pointed) -> Value {
    answer(pointed, pointed.client.definition_links, declarations)
}

pub fn typed(pointed: &Pointed) -> Value {
    let links = pointed.client.type_definition_links;
    answer(pointed, links, type_declarations)
}

pub fn implemented(pointed: &Pointed) -> Value {
    let links = pointed.client.implementation_links;
    answer(pointed, links, |occurrence, origin| {
        implementations(occurrence.symbol, origin.schema())
    })
}

/// `links` は、相手がその要求で `LocationLink` を受け取るか。
fn answer(
    pointed: &Pointed,
    links: bool,
    find: impl Fn(Occurrence, &Origin) -> Vec<Place>,
) -> Value {
    let Some((origin, offset)) = pointed.origin() else {
        return Value::Null;
    };
    let Some(occurrence) = origin.at(offset) else {
        return Value::Null;
    };
    let mut places = Places::new(pointed.snapshot, pointed.client);
    let found = places.locations(&find(occurrence, &origin));
    if !links {
        return json!(found);
    }
    let origin = pointed.range(&origin, occurrence.range);
    let links = found.into_iter().map(|location| LocationLink {
        origin_selection_range: Some(origin),
        target_uri: location.uri,
        target_range: location.range,
        target_selection_range: location.range,
    });
    json!(links.collect::<Vec<_>>())
}
