//! 文書についての要求の、読み取りと答え。
//!
//! 機能を足すときは、[`Kind`] に種類を、[`read`] に読み取りを、[`Query::answer`] に答えを足し、
//! `capabilities.rs` で知らせる。答えの中身は、機能ごとのファイルに書く。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use lsp_server::{ErrorCode, ResponseError};
use lsp_types::request::{
    DocumentDiagnosticRequest, DocumentSymbolRequest, FoldingRangeRequest, Formatting,
    GotoDefinition, RangeFormatting, Request, SelectionRangeRequest, SemanticTokensFullRequest,
    SemanticTokensRangeRequest, WorkspaceSymbolRequest,
};
use lsp_types::{FormattingOptions, Position, Range, TextDocumentPositionParams, Uri};
use serde_json::Value;

use super::folding::{self, Folding};
use super::position::Encoding;
use super::symbols::{self, Support};
use super::tokens::{self, Legend};
use super::{definition, diagnostics, formatting, selection, uri};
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
    pub folding: Folding,
    /// 色分けに使える種類と修飾。
    pub legend: Option<Legend>,
    pub outline: Support,
    pub search: Support,
}

impl Client {
    /// `params` は、`initialize` のパラメーターの、届いたままの形。
    pub fn new(params: &Value) -> Self {
        let capabilities = &params["capabilities"];
        let document = &capabilities["textDocument"];
        Self {
            locale: locale(params),
            encoding: Encoding::choose(&capabilities["general"]["positionEncodings"]),
            definition_links: document["definition"]["linkSupport"] == true,
            folding: Folding::new(&document["foldingRange"]),
            legend: Legend::new(&document["semanticTokens"]),
            outline: Support::new(&document["documentSymbol"]),
            search: Support::new(&capabilities["workspace"]["symbol"]),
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
    Diagnostics,
    Definition(Position),
    Folding,
    /// 範囲がなければ、文書の全体。
    Format(Option<Range>, FormattingOptions),
    Outline,
    /// 名前による、プロジェクト全体の宣言の検索。
    Search(String),
    Selection(Vec<Position>),
    /// 範囲がなければ、文書の全体。
    Tokens(Option<Range>),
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
        GotoDefinition::METHOD => parsed::<GotoDefinition>(params)
            .map(|params| at(params.text_document_position_params, Kind::Definition)),
        DocumentDiagnosticRequest::METHOD => {
            parsed::<DocumentDiagnosticRequest>(params).map(|params| {
                // `null` では応えられない。
                let nothing = diagnostics::full(&[]);
                about(&params.text_document.uri, Kind::Diagnostics, nothing)
            })
        }
        DocumentSymbolRequest::METHOD => parsed::<DocumentSymbolRequest>(params)
            .map(|params| about(&params.text_document.uri, Kind::Outline, Value::Null)),
        FoldingRangeRequest::METHOD => parsed::<FoldingRangeRequest>(params)
            .map(|params| about(&params.text_document.uri, Kind::Folding, Value::Null)),
        Formatting::METHOD => parsed::<Formatting>(params).map(|params| {
            let kind = Kind::Format(None, params.options);
            about(&params.text_document.uri, kind, Value::Null)
        }),
        RangeFormatting::METHOD => parsed::<RangeFormatting>(params).map(|params| {
            let kind = Kind::Format(Some(params.range), params.options);
            about(&params.text_document.uri, kind, Value::Null)
        }),
        SelectionRangeRequest::METHOD => parsed::<SelectionRangeRequest>(params).map(|params| {
            let kind = Kind::Selection(params.positions);
            about(&params.text_document.uri, kind, Value::Null)
        }),
        SemanticTokensFullRequest::METHOD => parsed::<SemanticTokensFullRequest>(params)
            .map(|params| about(&params.text_document.uri, Kind::Tokens(None), Value::Null)),
        SemanticTokensRangeRequest::METHOD => {
            parsed::<SemanticTokensRangeRequest>(params).map(|params| {
                let kind = Kind::Tokens(Some(params.range));
                about(&params.text_document.uri, kind, Value::Null)
            })
        }
        WorkspaceSymbolRequest::METHOD => parsed::<WorkspaceSymbolRequest>(params).map(|params| {
            Asked::Query(Query {
                kind: Kind::Search(params.query),
                path: PathBuf::new(),
            })
        }),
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
            Kind::Search(_) => true,
            Kind::Diagnostics
            | Kind::Definition(_)
            | Kind::Folding
            | Kind::Format(..)
            | Kind::Outline
            | Kind::Selection(_)
            | Kind::Tokens(_) => false,
        }
    }

    /// 文書の内容が変わっても、いまの内容で答え直せるか。位置を尋ねるものは、前の内容の位置なので、できない。
    pub fn survives_edits(&self) -> bool {
        match self.kind {
            Kind::Diagnostics
            | Kind::Folding
            | Kind::Outline
            | Kind::Search(_)
            | Kind::Tokens(None) => true,
            Kind::Definition(_) | Kind::Format(..) | Kind::Selection(_) | Kind::Tokens(Some(_)) => {
                false
            }
        }
    }

    /// 答えを作る。`cancelled` が立ったら、途中でやめてよい（答えは捨てられる）。
    pub fn answer(
        &self,
        snapshot: &Snapshot,
        client: Client,
        cancelled: &AtomicBool,
    ) -> Result<Answer, ResponseError> {
        let path = &*self.path;
        let value = match &self.kind {
            Kind::Diagnostics => diagnostics::report(snapshot, path, client),
            Kind::Definition(position) => definition::answer(snapshot, path, *position, client),
            Kind::Folding => folding::answer(snapshot, path, client),
            Kind::Format(range, options) => {
                formatting::edits(snapshot, path, *range, options, client)
            }
            Kind::Outline => symbols::document(snapshot, path, client),
            Kind::Search(query) => symbols::search(snapshot, query, client, cancelled),
            Kind::Selection(positions) => selection::answer(snapshot, path, positions, client),
            Kind::Tokens(range) => tokens::answer(snapshot, path, *range, client),
        };
        Ok(value.into())
    }
}
