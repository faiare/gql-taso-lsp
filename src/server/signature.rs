//! 引数の案内への答え。

use std::path::Path;

use lsp_types::{Position, SignatureHelpOptions};
use serde_json::{Value, json};

use super::completion::{markup, prefers_markdown};
use super::query::{Client, Snapshot};
use crate::completion::Request;
use crate::signature::signature;
use crate::sources::Sources as _;

/// 相手の受け取れる案内。
#[derive(Clone, Copy)]
pub struct Support {
    markdown: bool,
    /// 引数を、`label` の中の位置で示せる。
    label_offsets: bool,
    /// いまの引数を、署名ごとに書ける。
    own_active: bool,
    /// どの引数でもないことを、`null` で書ける。
    no_active: bool,
}

impl Support {
    /// `signature_help` は、相手の `textDocument.signatureHelp` の宣言。
    pub fn new(signature_help: &Value) -> Self {
        let information = &signature_help["signatureInformation"];
        let parameter = &information["parameterInformation"];
        Self {
            markdown: prefers_markdown(&information["documentationFormat"]),
            label_offsets: parameter["labelOffsetSupport"] == true,
            own_active: information["activeParameterSupport"] == true,
            no_active: information["noActiveParameterSupport"] == true,
        }
    }
}

pub fn options() -> SignatureHelpOptions {
    let characters = ["(", ",", ":"];
    SignatureHelpOptions {
        trigger_characters: Some(characters.map(str::to_owned).to_vec()),
        ..SignatureHelpOptions::default()
    }
}

/// `lsp-types` は `null` の `activeParameter` を書けないので、JSON を組み立てる。
pub fn answer(snapshot: &Snapshot, path: &Path, position: Position, client: Client) -> Value {
    let Some(tree) = snapshot.tree(path) else {
        return Value::Null;
    };
    let offset = client.encoding.offset(&tree.source, position);
    let found = signature(&Request {
        schema: snapshot.index.schema(path),
        sources: snapshot,
        path,
        tree: &tree,
        offset: u32::try_from(offset).unwrap_or(u32::MAX),
    });
    let Some(found) = found else {
        return Value::Null;
    };
    let support = client.signature;
    // 位置は、文書の符号化によらず UTF-16 で数える。
    let units = |end: usize| found.label[..end].encode_utf16().count();
    let parameters = found.parameters.iter().map(|parameter| {
        let range = parameter.range.clone();
        let label = if support.label_offsets {
            json!([units(range.start), units(range.end)])
        } else {
            json!(found.label[range])
        };
        described(json!({ "label": label }), &parameter.description, support)
    });
    let parameters: Vec<_> = parameters.collect();
    let signature = json!({ "label": found.label, "parameters": parameters });
    let mut signature = described(signature, &found.description, support);
    // 省くと初めの引数とみなされる。`null` を書けなければ、次に書く引数を示す。
    let active = match found.active {
        None if !support.no_active => found.next.unwrap_or(0).into(),
        active => json!(active),
    };
    if support.own_active {
        signature["activeParameter"] = active.clone();
    }
    json!({ "signatures": [signature], "activeSignature": 0, "activeParameter": active })
}

fn described(mut value: Value, description: &Option<String>, support: Support) -> Value {
    if let Some(text) = description {
        value["documentation"] = json!(markup(text.clone(), support.markdown));
    }
    value
}
