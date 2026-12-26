//! `initialize` への答え。相手が宣言していない機能は書かない。

use lsp_types::{
    DiagnosticOptions, DiagnosticServerCapabilities, InitializeResult, OneOf, ServerCapabilities,
    ServerInfo, TextDocumentSyncCapability, TextDocumentSyncKind, TextDocumentSyncOptions,
    WorkspaceServerCapabilities,
};

use super::query::Client;
use super::{completion, folders, signature};

/// `has_folders` は、作業フォルダーを相手が扱うか。
pub fn initialize_result(client: Client, has_folders: bool) -> InitializeResult {
    InitializeResult {
        capabilities: ServerCapabilities {
            position_encoding: Some(client.encoding.kind()),
            text_document_sync: Some(TextDocumentSyncCapability::Options(
                TextDocumentSyncOptions {
                    open_close: Some(true),
                    change: Some(TextDocumentSyncKind::INCREMENTAL),
                    ..TextDocumentSyncOptions::default()
                },
            )),
            diagnostic_provider: Some(DiagnosticServerCapabilities::Options(DiagnosticOptions {
                // 宣言を直すと、それを使うファイルの誤りも変わる。
                inter_file_dependencies: true,
                ..DiagnosticOptions::default()
            })),
            completion_provider: Some(completion::options()),
            definition_provider: Some(OneOf::Left(true)),
            signature_help_provider: Some(signature::options()),
            workspace: Some(WorkspaceServerCapabilities {
                workspace_folders: folders::capabilities(has_folders),
                ..WorkspaceServerCapabilities::default()
            }),
            ..ServerCapabilities::default()
        },
        server_info: Some(ServerInfo {
            name: env!("CARGO_PKG_NAME").into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
        }),
    }
}
