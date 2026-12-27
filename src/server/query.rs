//! 文書についての要求の、読み取りと答え。
//!
//! 機能を足すときは、[`Kind`] に種類を、[`read`] に読み取りを、[`Query::answer`] に答えを足し、
//! `capabilities.rs` で知らせる。答えの中身は、機能ごとのファイルに書く。

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lsp_server::{ErrorCode, ResponseError};
use lsp_types::request::{
    CodeActionRequest, Completion, DocumentDiagnosticRequest, DocumentHighlightRequest,
    DocumentSymbolRequest, FoldingRangeRequest, Formatting, GotoDefinition, GotoImplementation,
    GotoTypeDefinition, HoverRequest, PrepareRenameRequest, RangeFormatting, References, Rename,
    Request, ResolveCompletionItem, SelectionRangeRequest, SemanticTokensFullRequest,
    SemanticTokensRangeRequest, SignatureHelpRequest, WorkspaceSymbolRequest,
};
use lsp_types::{
    DiagnosticTag, FormattingOptions, Position, Range, TextDocumentPositionParams, Uri,
};
use serde::de::DeserializeOwned;
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use taso_lsp_base::text::Text;

use super::folding::{self, Folding};
use super::pointed::Pointed;
use super::position::Encoding;
use super::symbols::{self, Support};
use super::tokens::{self, Legend};
use super::{
    actions, completion, definition, diagnostics, formatting, hover, references, selection,
    signature, uri,
};
use crate::folders::Folders;
use crate::index::{BUILTIN, BUILTIN_SOURCE, Index};
use crate::locale::{Locale, localized};
use crate::project;
use crate::sources::Sources;
use crate::syntax::{Language, Tree};

/// 開いているファイル。
#[derive(Clone)]
pub struct Document {
    /// 相手の書いたままの URI。
    pub uri: Uri,
    /// 相手の付けた版。
    pub version: i32,
    /// `tree` の読んだ内容と、その中の片側だけの文字。編集は、これに当てる。
    pub text: Text,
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

    fn is_open(&self, path: &Path) -> bool {
        self.documents.contains_key(path)
    }
}

impl Snapshot {
    /// 文書の名前。扱わない文書なら `None`。
    pub fn path(&self, uri: &Uri) -> Option<PathBuf> {
        let path = uri::name(uri, |name| self.documents.contains_key(name))?;
        project::is_source(&path).then_some(path)
    }

    /// 開いていて、片側だけの文字（絵文字の片側など）が残っているか。
    pub fn has_halves(&self, path: &Path) -> bool {
        let document = self.documents.get(path);
        document.is_some_and(|document| document.text.has_halves())
    }

    /// ほかの文書からも写した `written` に、片側だけの文字の代わりのものがあるかもしれないか。
    ///
    /// もとの値と違うので、相手の文書に書いてはならない。
    pub fn has_lost(&self, written: &str) -> bool {
        let mut documents = self.documents.values();
        is_replaced(written) && documents.any(|document| document.text.has_halves())
    }

    /// 開いている文書 `path` に、GraphQL があるか。開いていなければ、読むまで分からないので真。
    fn has_graphql(&self, path: &Path) -> bool {
        let document = self.documents.get(path);
        document.is_none_or(|document| document.tree.has_graphql())
    }

    /// 開いている文書の、GraphQL の外の位置か。
    fn is_outside(&self, uri: &Uri, position: Position, encoding: Encoding) -> bool {
        let path = self.path(uri);
        // `.graphql` は、全体が GraphQL。
        let path = path.filter(|path| Language::of(path) != Some(Language::GraphQl));
        let Some(document) = path.and_then(|path| self.documents.get(&path)) else {
            return false;
        };
        let tree = &document.tree;
        tree.section_at(encoding.at(&tree.source, position))
            .is_none()
    }

    /// 文書の、相手に伝える URI。開いていれば、相手の書いたままのもの。
    pub fn uri(&self, path: &Path) -> Option<Uri> {
        match self.documents.get(path) {
            Some(document) => Some(document.uri.clone()),
            None => uri::from_path(path),
        }
    }
}

/// 片側だけの文字の代わりと同じ文字を含むか。もとからある `U+FFFD` かもしれない。
pub fn is_replaced(text: &str) -> bool {
    text.contains(char::REPLACEMENT_CHARACTER)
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
    pub completion: completion::Support,
    pub signature: signature::Support,
    pub type_definition_links: bool,
    pub implementation_links: bool,
    /// ホバーを Markdown で受け取る。
    pub markdown: bool,
    /// `prepareRename` を使う。
    pub prepares_rename: bool,
    /// 編集を `documentChanges` で受け取る。
    pub document_changes: bool,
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
        let edit = &capabilities["workspace"]["workspaceEdit"];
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
            type_definition_links: document["typeDefinition"]["linkSupport"] == true,
            implementation_links: document["implementation"]["linkSupport"] == true,
            // 形式は、相手の望む順に並んでいる。
            markdown: document["hover"]["contentFormat"][0] == "markdown",
            prepares_rename: document["rename"]["prepareSupport"] == true,
            document_changes: edit["documentChanges"] == true,
            completion: completion::Support::new(&document["completion"]),
            signature: signature::Support::new(&document["signatureHelp"]),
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
    Actions(actions::Asked),
    Diagnostics,
    Definition(Position),
    Completion {
        position: Position,
        /// 空白を打って尋ねられたか。
        after_space: bool,
    },
    /// 相手の送り返した候補。
    ResolveCompletion(Value),
    Signature(Position),
    TypeDefinition(Position),
    Implementation(Position),
    Hover(Position),
    Highlight(Position),
    /// 宣言も含めるか。
    References(Position, bool),
    PrepareRename(Position),
    /// 新しい名前。
    Rename(Position, String),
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
    encoding: Encoding,
) -> Option<Result<Asked, ResponseError>> {
    // 文書 `uri` について尋ねる。扱わない文書と、GraphQL のない TypeScript などなら `unknown` と答える。
    // ほかの言語サーバーと一緒に使われるので、索引ができるまで待たせない。
    let about = |uri: &Uri, kind: Kind, unknown: Value| match snapshot.path(uri) {
        Some(path) if snapshot.has_graphql(&path) => Asked::Query(Query { kind, path }),
        _ => Asked::Known(unknown),
    };
    // 位置を尋ねる要求は、必ずこれを通す。GraphQL の外では `null` と答える。
    let placed = |uri: &Uri, position: Position, kind: Kind| {
        if snapshot.is_outside(uri, position, encoding) {
            Asked::Known(Value::Null)
        } else {
            about(uri, kind, Value::Null)
        }
    };
    // 位置だけを尋ねる要求。ほかの項目は使わないので読まない。
    let at = |params: Value, kind: fn(Position) -> Kind| {
        read_params(params).map(|params: TextDocumentPositionParams| {
            let position = params.position;
            placed(&params.text_document.uri, position, kind(position))
        })
    };
    Some(match method {
        CodeActionRequest::METHOD => match actions::Asked::read(&params) {
            Ok((uri, asked)) => Ok(about(&uri, Kind::Actions(asked), json!([]))),
            Err(cause) => Err(error(ErrorCode::InvalidParams, &cause.to_string())),
        },
        GotoDefinition::METHOD => at(params, Kind::Definition),
        Completion::METHOD => parsed::<Completion>(params).map(|params| {
            let typed = params.context.and_then(|context| context.trigger_character);
            let kind = Kind::Completion {
                position: params.text_document_position.position,
                after_space: typed.as_deref() == Some(" "),
            };
            let TextDocumentPositionParams {
                text_document,
                position,
            } = &params.text_document_position;
            placed(&text_document.uri, *position, kind)
        }),
        // 相手の候補をそのまま返すので、候補に見えるかだけを確かめる。
        ResolveCompletionItem::METHOD => {
            if params["label"].is_string() {
                Ok(Asked::Query(Query {
                    kind: Kind::ResolveCompletion(params),
                    path: PathBuf::new(),
                }))
            } else {
                Err(error(ErrorCode::InvalidParams, "missing field `label`"))
            }
        }
        SignatureHelpRequest::METHOD => at(params, Kind::Signature),
        GotoTypeDefinition::METHOD => at(params, Kind::TypeDefinition),
        GotoImplementation::METHOD => at(params, Kind::Implementation),
        HoverRequest::METHOD => at(params, Kind::Hover),
        DocumentHighlightRequest::METHOD => at(params, Kind::Highlight),
        References::METHOD => parsed::<References>(params).map(|params| {
            let place = params.text_document_position;
            let kind = Kind::References(place.position, params.context.include_declaration);
            placed(&place.text_document.uri, place.position, kind)
        }),
        PrepareRenameRequest::METHOD => at(params, Kind::PrepareRename),
        Rename::METHOD => parsed::<Rename>(params).map(|params| {
            let place = params.text_document_position;
            let kind = Kind::Rename(place.position, params.new_name);
            placed(&place.text_document.uri, place.position, kind)
        }),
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
    read_params(params)
}

fn read_params<T: DeserializeOwned>(params: Value) -> Result<T, ResponseError> {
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

/// 答えの JSON の大きさの上限。16 MB のスキーマのアウトラインも、普通は収まる。
///
/// 超えたら、途中で切らずに断る。どこまで届いたかを、相手は知ることができない。
const MAX_ANSWER: usize = 100 << 20;

/// 要求への答えと、利用者に知らせること。
pub struct Answer {
    /// 結果の JSON。[`Value`] に組み立てずに書く。大きなファイルの色分けなどは、数 MB になる。
    pub result: String,
    pub notice: Option<String>,
}

impl Answer {
    /// # Errors
    ///
    /// [`MAX_ANSWER`] を超えるとき。
    pub fn new(result: impl Serialize, locale: Locale) -> Result<Self, ResponseError> {
        let mut written = Limited(Vec::new());
        // ほかに失敗するのは、文字列にならない名前の対応があるときだけで、答えにはない。
        serde_json::to_writer(&mut written, &result).map_err(|_| {
            let message = localized!(
                locale,
                "The answer is too large to send",
                "答えが大きすぎるので、送らない"
            );
            error(ErrorCode::RequestFailed, &message)
        })?;
        Ok(Self {
            result: String::from_utf8(written.0).expect("JSON is written in UTF-8"),
            notice: None,
        })
    }
}

/// [`MAX_ANSWER`] まで書けるもの。
struct Limited(Vec<u8>);

impl io::Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_ANSWER {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 配列の答え。書くときに 1 つずつ作り、すべてを並べて持たない。
pub struct Each<I>(pub I);

impl<I: Iterator<Item: Serialize> + Clone> Serialize for Each<I> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.clone())
    }
}

impl Query {
    /// 多くのファイルを読むので、時間がかかりうるか。
    pub fn is_slow(&self) -> bool {
        match self.kind {
            Kind::References(..) | Kind::Rename(..) | Kind::Search(_) => true,
            Kind::Actions(_)
            | Kind::Diagnostics
            | Kind::Definition(_)
            | Kind::Completion { .. }
            | Kind::ResolveCompletion(_)
            | Kind::Signature(_)
            | Kind::TypeDefinition(_)
            | Kind::Implementation(_)
            | Kind::Hover(_)
            | Kind::Highlight(_)
            | Kind::PrepareRename(_)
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
            | Kind::ResolveCompletion(_)
            | Kind::Folding
            | Kind::Outline
            | Kind::Search(_)
            | Kind::Tokens(None) => true,
            Kind::Actions(_)
            | Kind::Definition(_)
            | Kind::Completion { .. }
            | Kind::Signature(_)
            | Kind::TypeDefinition(_)
            | Kind::Implementation(_)
            | Kind::Hover(_)
            | Kind::Highlight(_)
            | Kind::References(..)
            | Kind::PrepareRename(_)
            | Kind::Rename(..)
            | Kind::Format(..)
            | Kind::Selection(_)
            | Kind::Tokens(Some(_)) => false,
        }
    }

    /// 答えを作る。`cancelled` が立ったら、途中でやめる（答えは捨てられる）。
    pub fn answer(
        &self,
        snapshot: &Snapshot,
        client: Client,
        cancelled: &AtomicBool,
    ) -> Result<Answer, ResponseError> {
        let locale = client.locale;
        // 順を待つ間に、要らなくなったもの。
        if cancelled.load(Ordering::Relaxed) {
            return Answer::new(Value::Null, locale);
        }
        let path = &self.path;
        let pointed = |position| Pointed::new(snapshot, path, position, client);
        match &self.kind {
            Kind::Actions(asked) => {
                let found = actions::answer(snapshot, path, client, asked, cancelled);
                Answer::new(found, locale)
            }
            Kind::Diagnostics => {
                let found = diagnostics::report(snapshot, path, client, cancelled);
                Answer::new(found, locale)
            }
            Kind::Definition(position) => definition::declared(&pointed(*position)),
            Kind::TypeDefinition(position) => definition::typed(&pointed(*position)),
            Kind::Implementation(position) => definition::implemented(&pointed(*position)),
            Kind::Hover(position) => Answer::new(hover::answer(&pointed(*position)), locale),
            Kind::Highlight(position) => {
                Answer::new(references::highlights(&pointed(*position)), locale)
            }
            Kind::References(position, include_declaration) => {
                references::list(&pointed(*position), *include_declaration, cancelled)
            }
            Kind::Completion {
                position,
                after_space,
            } => {
                let found = completion::answer(snapshot, path, *position, *after_space, client);
                Answer::new(found, locale)
            }
            Kind::ResolveCompletion(item) => {
                Answer::new(completion::resolve(snapshot, item, client), locale)
            }
            Kind::Signature(position) => {
                let found = signature::answer(snapshot, path, *position, client);
                Answer::new(found, locale)
            }
            Kind::PrepareRename(position) => {
                Answer::new(references::prepare(&pointed(*position))?, locale)
            }
            Kind::Rename(position, new) => references::rename(&pointed(*position), new, cancelled),
            Kind::Folding => Answer::new(folding::answer(snapshot, path, client), locale),
            Kind::Format(range, options) => {
                formatting::edits(snapshot, path, *range, options, client)
            }
            Kind::Outline => symbols::document(snapshot, path, client),
            Kind::Search(query) => {
                let found = symbols::search(snapshot, query, client, cancelled);
                Answer::new(found, locale)
            }
            Kind::Selection(positions) => {
                Answer::new(selection::answer(snapshot, path, positions, client), locale)
            }
            Kind::Tokens(range) => {
                Answer::new(tokens::answer(snapshot, path, *range, client), locale)
            }
        }
    }
}
