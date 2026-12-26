//! `initialize` への答え。相手が宣言していない機能は書かない。

use lsp_types::TextDocumentSyncKind;
use serde_json::{Value, json};

use super::query::Client;
use super::{actions, completion, folders, signature};

/// `has_folders` は、作業フォルダーを相手が扱うか。
///
/// `lsp-types` の型は、使わない機能の書き出しまで実行ファイルに入るので、JSON を組み立てる。
pub fn initialize_result(client: Client, has_folders: bool) -> Value {
    let mut capabilities = json!({
        "positionEncoding": client.encoding.kind(),
        "textDocumentSync": {
            "openClose": true,
            "change": TextDocumentSyncKind::INCREMENTAL,
        },
        // 宣言を直すと、それを使うファイルの誤りも変わる。
        "diagnosticProvider": { "interFileDependencies": true, "workspaceDiagnostics": false },
        "completionProvider": completion::options(),
        "definitionProvider": true,
        "signatureHelpProvider": signature::options(),
        "typeDefinitionProvider": true,
        "implementationProvider": true,
        "hoverProvider": true,
        "documentHighlightProvider": true,
        "referencesProvider": true,
        "renameProvider": true,
        "documentFormattingProvider": true,
        "documentRangeFormattingProvider": true,
        "documentSymbolProvider": true,
        "foldingRangeProvider": true,
        "selectionRangeProvider": true,
        "workspaceSymbolProvider": true,
    });
    if client.code_actions {
        capabilities["codeActionProvider"] = actions::options();
    }
    if client.prepares_rename {
        capabilities["renameProvider"] = json!({ "prepareProvider": true });
    }
    if let Some(legend) = client.legend {
        capabilities["semanticTokensProvider"] = legend.options();
    }
    if has_folders {
        capabilities["workspace"] = json!({ "workspaceFolders": folders::options() });
    }
    json!({
        "capabilities": capabilities,
        "serverInfo": {
            "name": env!("CARGO_PKG_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
        },
    })
}
