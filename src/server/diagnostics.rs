//! 診断への答え。誤りは [`crate::diagnostics`] が見つける。

use std::path::Path;

use lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString};
use serde_json::{Value, json};

use super::position::Positions;
use super::query::{Client, Snapshot};
use crate::diagnostics::{Severity, diagnose};
use crate::sources::Sources as _;

/// ファイル `path` の誤りすべて。
pub fn report(snapshot: &Snapshot, path: &Path, client: Client) -> Value {
    let Some(tree) = snapshot.tree(path) else {
        return full(&[]);
    };
    let found = diagnose(&tree, client.locale);
    let ends = found.iter();
    let ends = ends.flat_map(|diagnostic| [diagnostic.range.start, diagnostic.range.end]);
    let positions = Positions::new(client.encoding, tree.source.as_bytes(), ends.collect());
    let found = found.into_iter().map(|diagnostic| Diagnostic {
        range: positions.range(diagnostic.range),
        severity: Some(match diagnostic.severity {
            Severity::Error => DiagnosticSeverity::ERROR,
            Severity::Warning => DiagnosticSeverity::WARNING,
            Severity::Hint => DiagnosticSeverity::HINT,
        }),
        code: Some(NumberOrString::String(diagnostic.code.into())),
        source: Some(env!("CARGO_PKG_NAME").into()),
        message: diagnostic.message,
        ..Diagnostic::default()
    });
    full(&found.collect::<Vec<_>>())
}

/// 誤りの一覧の全体を渡す答え。
pub fn full(items: &[Diagnostic]) -> Value {
    json!({ "kind": "full", "items": items })
}
