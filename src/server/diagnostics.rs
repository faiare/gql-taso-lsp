//! 診断への答え。誤りは [`crate::diagnostics`] が見つける。

use std::path::Path;
use std::sync::atomic::AtomicBool;

use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, DiagnosticTag, NumberOrString,
};
use serde_json::{Value, json};

use super::places::Places;
use super::position::Positions;
use super::query::{Client, Snapshot};
use crate::diagnostics::{Related, Severity, Tag, Target, diagnose};
use crate::sources::Sources as _;

/// ファイル `path` の誤りすべて。
pub fn report(snapshot: &Snapshot, path: &Path, client: Client, cancelled: &AtomicBool) -> Value {
    let Some(tree) = snapshot.tree(path) else {
        return full(&[]);
    };
    let target = Target {
        path,
        tree: &tree,
        schema: snapshot.index.schema(path),
        sources: snapshot,
    };
    let found = diagnose(target, client.locale, cancelled);
    let ends = found.iter();
    let ends = ends.flat_map(|diagnostic| [diagnostic.range.start, diagnostic.range.end]);
    let positions = Positions::new(client.encoding, tree.source.as_bytes(), ends.collect());
    let mut places = Places::new(snapshot, client);
    let found = found.into_iter().map(|diagnostic| Diagnostic {
        range: positions.range(diagnostic.range),
        severity: Some(match diagnostic.severity {
            Severity::Error => DiagnosticSeverity::ERROR,
            Severity::Warning => DiagnosticSeverity::WARNING,
            Severity::Hint => DiagnosticSeverity::HINT,
        }),
        code: Some(NumberOrString::String(diagnostic.code.into())),
        source: Some(SOURCE.into()),
        message: diagnostic.message,
        related_information: related(&mut places, diagnostic.related, client),
        tags: tags(diagnostic.tag, client),
        ..Diagnostic::default()
    });
    full(&found.collect::<Vec<_>>())
}

/// 誤りを見つけたものの名前。
pub const SOURCE: &str = env!("CARGO_PKG_NAME");

/// 開ける場所だけ。なければ書かない。
fn related(
    places: &mut Places,
    related: Vec<Related>,
    client: Client,
) -> Option<Vec<DiagnosticRelatedInformation>> {
    if !client.related_information {
        return None;
    }
    let found = related.into_iter().filter_map(|related| {
        Some(DiagnosticRelatedInformation {
            location: places.locations(&[related.place]).pop()?,
            message: related.message,
        })
    });
    let found: Vec<_> = found.collect();
    (!found.is_empty()).then_some(found)
}

fn tags(tag: Option<Tag>, client: Client) -> Option<Vec<DiagnosticTag>> {
    let (tag, is_accepted) = match tag? {
        Tag::Deprecated => (DiagnosticTag::DEPRECATED, client.deprecated_tag),
        Tag::Unnecessary => (DiagnosticTag::UNNECESSARY, client.unnecessary_tag),
    };
    is_accepted.then(|| vec![tag])
}

/// 誤りの一覧の全体を渡す答え。
pub fn full(items: &[Diagnostic]) -> Value {
    json!({ "kind": "full", "items": items })
}
