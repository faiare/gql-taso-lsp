//! コードアクションへの答え。直し方は [`crate::actions`] が見つける。

use std::path::Path;
use std::sync::atomic::AtomicBool;

use lsp_types::{
    CodeActionKind, CodeActionOptions, CodeActionProviderCapability, Range, TextDocumentIdentifier,
    Uri,
};
use serde_json::{Value, json};

use super::diagnostics::SOURCE;
use super::query::{Client, Snapshot};
use crate::actions::{Action, find};
use crate::diagnostics::Target;
use crate::sources::Sources as _;
use crate::text::TextRange;

/// 尋ねられたこと。
#[derive(Clone)]
pub struct Asked {
    range: Range,
    /// 望む種類。なければ、どれでもよい。
    only: Option<Vec<String>>,
    /// 相手の知っている誤り。返すときに変わらないように、届いたままの形で持つ。
    diagnostics: Vec<Value>,
}

impl Asked {
    /// `lsp-types` は 3.17 までで、3.18 の診断の値を断ることがあるので、要る項目だけを読む。
    pub fn read(params: &Value) -> serde_json::Result<(Uri, Self)> {
        let document: TextDocumentIdentifier =
            serde_json::from_value(params["textDocument"].clone())?;
        let context = &params["context"];
        let asked = Self {
            range: serde_json::from_value(params["range"].clone())?,
            only: serde_json::from_value(context["only"].clone())?,
            diagnostics: serde_json::from_value(context["diagnostics"].clone())?,
        };
        Ok((document.uri, asked))
    }

    /// 種類は `.` で区切った階層で、上のものは下のものを含む。空の種類は、すべてを含む。
    fn wants_fixes(&self) -> bool {
        let quick_fix = CodeActionKind::QUICKFIX;
        self.only.as_ref().is_none_or(|only| {
            let mut only = only.iter();
            only.any(|wanted| wanted.is_empty() || wanted == quick_fix.as_str())
        })
    }
}

/// `CodeAction` を受け取れない相手には、返せるものがない。
pub fn capabilities(client: Client) -> Option<CodeActionProviderCapability> {
    client.code_actions.then(|| {
        CodeActionProviderCapability::Options(CodeActionOptions {
            code_action_kinds: Some(vec![CodeActionKind::QUICKFIX]),
            ..CodeActionOptions::default()
        })
    })
}

/// ファイル `path` への提案。
pub fn answer(
    snapshot: &Snapshot,
    path: &Path,
    client: Client,
    asked: &Asked,
    cancelled: &AtomicBool,
) -> Value {
    let (Some(tree), Some(uri)) = (snapshot.tree(path), snapshot.uri(path)) else {
        return json!([]);
    };
    if !client.code_actions || !asked.wants_fixes() {
        return json!([]);
    }
    let offset = |position| {
        let offset = client.encoding.offset(&tree.source, position);
        u32::try_from(offset).unwrap_or(u32::MAX)
    };
    let start = offset(asked.range.start);
    let range = TextRange::new(start, offset(asked.range.end).max(start));
    let target = Target {
        path,
        tree: &tree,
        schema: snapshot.index.schema(path),
        sources: snapshot,
    };
    let found = find(target, range, client.locale, cancelled);
    let place = |range| client.encoding.range(tree.source.as_bytes(), range);
    let found = found.iter().map(|action| {
        let edit = json!({ "range": place(action.edit.range), "newText": action.edit.text });
        let mut written = json!({
            "title": action.title,
            "kind": CodeActionKind::QUICKFIX,
            "edit": { "changes": { uri.as_str(): [edit] } },
        });
        if client.prefers_actions && action.is_only {
            written["isPreferred"] = json!(true);
        }
        let fixed = fixed(action, place(action.fixes), asked);
        if !fixed.is_empty() {
            written["diagnostics"] = json!(fixed);
        }
        written
    });
    found.collect()
}

/// 相手の知っている誤りのうち、`action` で直るもの。
fn fixed<'a>(action: &Action, range: Range, asked: &'a Asked) -> Vec<&'a Value> {
    let range = json!(range);
    let known = asked.diagnostics.iter().filter(|diagnostic| {
        diagnostic["source"] == SOURCE
            && diagnostic["code"] == action.code
            && diagnostic["range"] == range
    });
    known.collect()
}
