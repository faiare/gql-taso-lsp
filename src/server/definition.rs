//! 定義・型の定義・実装への答え。

use lsp_server::ResponseError;
use lsp_types::LocationLink;
use serde_json::Value;

use super::places::{Places, locations};
use super::pointed::Pointed;
use super::query::{Answer, Each};
use crate::declarations::{Origin, Place, declarations, implementations, type_declarations};
use crate::resolve::Occurrence;

pub fn declared(pointed: &Pointed) -> Result<Answer, ResponseError> {
    answer(pointed, pointed.client.definition_links, declarations)
}

pub fn typed(pointed: &Pointed) -> Result<Answer, ResponseError> {
    let links = pointed.client.type_definition_links;
    answer(pointed, links, type_declarations)
}

pub fn implemented(pointed: &Pointed) -> Result<Answer, ResponseError> {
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
) -> Result<Answer, ResponseError> {
    let locale = pointed.client.locale;
    let asked = pointed
        .origin()
        .and_then(|(origin, offset)| Some((origin, origin.at(offset)?)));
    let Some((origin, occurrence)) = asked else {
        return Answer::new(Value::Null, locale);
    };
    let mut places = Places::new(pointed.snapshot, pointed.client);
    let files = places.files(&find(occurrence, &origin));
    let found = locations(&files);
    if !links {
        return Answer::new(Each(found), locale);
    }
    let origin = pointed.range(&origin, occurrence.range);
    let links = found.map(|location| LocationLink {
        origin_selection_range: Some(origin),
        target_uri: location.uri,
        target_range: location.range,
        target_selection_range: location.range,
    });
    Answer::new(Each(links), locale)
}
