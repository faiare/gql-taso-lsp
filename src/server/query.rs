//! 文書についての要求の、読み取りと答え。
//!
//! 機能を足すときは、[`Kind`] に種類を、[`read`] に読み取りを、[`Query::answer`] に答えを足し、
//! `capabilities.rs` で知らせる。答えの中身は、機能ごとのファイルに書く。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use lsp_server::{ErrorCode, ResponseError};
use lsp_types::request::{CodeActionRequest, DocumentDiagnosticRequest, GotoDefinition, Request};
use lsp_types::{DiagnosticTag, Position, TextDocumentPositionParams, Uri};
use serde_json::{Value, json};

use super::position::Encoding;
use super::{actions, definition, diagnostics, uri};
use crate::folders::Folders;
use crate::index::{BUILTIN, BUILTIN_SOURCE, Index};
use crate::locale::Locale;
use crate::project;
use crate::sources::Sources;
use crate::syntax::Tree;

/// 開いているファイル。
#[derive(Clone)]
pub struct Document {
    /// 相手の書いたままの URI。
    pub uri: Uri,
    pub tree: Arc<Tree>,
}

/// ある時点の状態。変わらないので、別のスレッドに渡せる。
#[derive(Clone, Default)]
pub struct Snapshot {
    pub folders: Folders,
    pub index: Arc<Index>,
    /// 名前は [`uri::opened`] で決める。
    pub documents: Arc<HashMap<PathBuf, Document>>,
}

impl Sources for Snapshot {
    fn text(&self, path: &Path) -> Option<Arc<str>> {
        if let Some(document) = self.documents.get(path) {
            return Some(document.tree.source.clone());
        }
        if path == Path::new(BUILTIN) {
            return Some(BUILTIN_SOURCE.into());
        }
        project::read(path).map(Into::into)
    }

    fn tree(&self, path: &Path) -> Option<Arc<Tree>> {
        match self.documents.get(path) {
            Some(document) => Some(document.tree.clone()),
            None => project::read_tree(path).map(Arc::new),
        }
    }
}

impl Snapshot {
    /// 文書の名前。扱わない文書なら `None`。
    pub fn path(&self, uri: &Uri) -> Option<PathBuf> {
        let path = uri::name(uri, |name| self.documents.contains_key(name))?;
        project::is_source(&path).then_some(path)
    }

    /// 文書の、相手に伝える URI。開いていれば、相手の書いたままのもの。
    pub fn uri(&self, path: &Path) -> Option<Uri> {
        match self.documents.get(path) {
            Some(document) => Some(document.uri.clone()),
            None => uri::from_path(path),
        }
    }
}

/// 相手の受け取れるもの。`initialize` で決まる。
#[derive(Clone, Copy)]
pub struct Client {
    /// 利用者に見せる文の言語。
    pub locale: Locale,
    pub encoding: Encoding,
    /// 定義を `LocationLink` で受け取る。
    pub definition_links: bool,
    /// コードアクションを `CodeAction` で受け取る。
    pub code_actions: bool,
    /// コードアクションの `isPreferred` を受け取る。
    pub prefers_actions: bool,
    /// 誤りに、関連する場所を添えられる。
    pub related_information: bool,
    pub deprecated_tag: bool,
    pub unnecessary_tag: bool,
}

impl Client {
    /// `params` は、`initialize` のパラメーターの、届いたままの形。
    pub fn new(params: &Value) -> Self {
        let capabilities = &params["capabilities"];
        let document = &capabilities["textDocument"];
        // 3.17 には `diagnostic` の下の宣言がなく、`publishDiagnostics` の下だけにある。
        let diagnostics = [&document["diagnostic"], &document["publishDiagnostics"]];
        let accepts_tag = |tag: DiagnosticTag| {
            let mut tags = diagnostics.iter().map(|one| &one["tagSupport"]["valueSet"]);
            tags.any(|tags| includes(tags, &json!(tag)))
        };
        Self {
            locale: locale(params),
            encoding: Encoding::choose(&capabilities["general"]["positionEncodings"]),
            definition_links: document["definition"]["linkSupport"] == true,
            code_actions: document["codeAction"]["codeActionLiteralSupport"].is_object(),
            prefers_actions: document["codeAction"]["isPreferredSupport"] == true,
            related_information: diagnostics
                .iter()
                .any(|one| one["relatedInformation"] == true),
            deprecated_tag: accepts_tag(DiagnosticTag::DEPRECATED),
            unnecessary_tag: accepts_tag(DiagnosticTag::UNNECESSARY),
        }
    }
}

/// `initialize` のパラメーターに書かれた、相手の画面の言語。
pub fn locale(params: &Value) -> Locale {
    params["locale"]
        .as_str()
        .map(Locale::of)
        .unwrap_or_default()
}

/// 配列 `list` に `value` があるか。
pub fn includes(list: &Value, value: &Value) -> bool {
    list.as_array().is_some_and(|list| list.contains(value))
}

/// 尋ねられたこと。
#[derive(Clone)]
pub enum Kind {
    Actions(actions::Asked),
    Diagnostics,
    Definition(Position),
}

#[derive(Clone)]
pub struct Query {
    pub kind: Kind,
    /// 尋ねられた文書。文書を指さない要求では空。
    pub path: PathBuf,
}

/// 要求を読んだ結果。
pub enum Asked {
    Query(Query),
    /// 調べるまでもなく決まった答え。扱わない文書など。
    Known(Value),
}

/// 要求を読む。扱わない要求なら `None`。
pub fn read(
    method: &str,
    params: Value,
    snapshot: &Snapshot,
) -> Option<Result<Asked, ResponseError>> {
    // 文書 `uri` について尋ねる。扱わない文書なら `unknown` と答える。
    let about = |uri: &Uri, kind: Kind, unknown: Value| match snapshot.path(uri) {
        Some(path) => Asked::Query(Query { kind, path }),
        None => Asked::Known(unknown),
    };
    let at = |params: TextDocumentPositionParams, kind: fn(Position) -> Kind| {
        about(
            &params.text_document.uri,
            kind(params.position),
            Value::Null,
        )
    };
    Some(match method {
        CodeActionRequest::METHOD => match actions::Asked::read(&params) {
            Ok((uri, asked)) => Ok(about(&uri, Kind::Actions(asked), json!([]))),
            Err(cause) => Err(error(ErrorCode::InvalidParams, &cause.to_string())),
        },
        GotoDefinition::METHOD => parsed::<GotoDefinition>(params)
            .map(|params| at(params.text_document_position_params, Kind::Definition)),
        DocumentDiagnosticRequest::METHOD => {
            parsed::<DocumentDiagnosticRequest>(params).map(|params| {
                // `null` では応えられない。
                let nothing = diagnostics::full(&[]);
                about(&params.text_document.uri, Kind::Diagnostics, nothing)
            })
        }
        _ => return None,
    })
}

fn parsed<R: Request>(params: Value) -> Result<R::Params, ResponseError> {
    serde_json::from_value(params)
        .map_err(|cause| error(ErrorCode::InvalidParams, &cause.to_string()))
}

pub fn error(code: ErrorCode, message: &str) -> ResponseError {
    ResponseError {
        code: code as i32,
        message: message.into(),
        data: None,
    }
}

/// 要求への答えと、利用者に知らせること。
pub struct Answer {
    pub value: Value,
    pub notice: Option<String>,
}

impl From<Value> for Answer {
    fn from(value: Value) -> Self {
        Self {
            value,
            notice: None,
        }
    }
}

impl Query {
    /// 多くのファイルを読むので、時間がかかりうるか。
    pub fn is_slow(&self) -> bool {
        match self.kind {
            Kind::Actions(_) | Kind::Diagnostics | Kind::Definition(_) => false,
        }
    }

    /// 文書の内容が変わっても、いまの内容で答え直せるか。位置を尋ねるものは、前の内容の位置なので、できない。
    pub fn survives_edits(&self) -> bool {
        match self.kind {
            Kind::Diagnostics => true,
            Kind::Actions(_) | Kind::Definition(_) => false,
        }
    }

    /// 答えを作る。`cancelled` が立ったら、途中でやめてよい（答えは捨てられる）。
    pub fn answer(
        &self,
        snapshot: &Snapshot,
        client: Client,
        cancelled: &AtomicBool,
    ) -> Result<Answer, ResponseError> {
        match &self.kind {
            Kind::Actions(asked) => {
                Ok(actions::answer(snapshot, &self.path, client, asked, cancelled).into())
            }
            Kind::Diagnostics => {
                Ok(diagnostics::report(snapshot, &self.path, client, cancelled).into())
            }
            Kind::Definition(position) => {
                Ok(definition::answer(snapshot, &self.path, *position, client).into())
            }
        }
    }
}
