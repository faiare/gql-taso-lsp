//! 標準入出力で話す言語サーバー。
//!
//! 状態を変えるのはメインループだけで、入力と裏の仕事の結果を 1 本の列（[`Event`]）で受け取る。
//! 要求には、その時点の写し（[`Snapshot`]）を渡し、専用のスレッドで答えを作る。

mod actions;
mod capabilities;
mod completion;
mod definition;
mod diagnostics;
mod folders;
mod folding;
mod formatting;
mod hover;
mod places;
mod pointed;
mod position;
mod query;
mod references;
mod selection;
mod settings;
mod signature;
mod symbols;
mod tokens;
mod uri;
mod writer;

use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufRead, BufReader};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use lsp_server::{ErrorCode, Message, Notification, Request, RequestId, Response, ResponseError};
use lsp_types::notification::{
    Cancel, DidChangeConfiguration, DidChangeTextDocument, DidChangeWatchedFiles,
    DidChangeWorkspaceFolders, DidCloseTextDocument, DidOpenTextDocument, Exit, Initialized,
    Notification as _, Progress, ShowMessage,
};
use lsp_types::request::{
    Initialize, RegisterCapability, Request as _, SemanticTokensRefresh, Shutdown,
    UnregisterCapability, WorkDoneProgressCreate, WorkspaceConfiguration,
    WorkspaceDiagnosticRefresh,
};
use lsp_types::{
    DidChangeWatchedFilesRegistrationOptions, FileSystemWatcher, GlobPattern, MessageType,
    NumberOrString, OneOf, ProgressParams, ProgressParamsValue, Registration, RegistrationParams,
    RelativePattern, ShowMessageParams, Unregistration, UnregistrationParams, Uri,
    VersionedTextDocumentIdentifier, WatchKind, WorkDoneProgress, WorkDoneProgressBegin,
    WorkDoneProgressCreateParams, WorkDoneProgressEnd, WorkDoneProgressReport,
};
use rayon::{ThreadPool, ThreadPoolBuilder};
use serde_json::{Value, json};
use taso_lsp_base::text::Text;
use taso_lsp_base::transport::{self, Incoming, Marked, Outgoing};

use crate::config;
use crate::index::{FileSummary, Index, Watched};
use crate::locale::{Locale, localized};
use crate::project::{Reloaded, indexed, is_ignored, load, reload};
use crate::syntax::{Language, Tree};
use query::{Answer, Asked, Client, Document, Query, Snapshot, error};

/// 構文木の深さには上限がある（[`crate::syntax::MAX_DEPTH`]）ので、これで足りる。
const STACK: usize = 8 << 20;

/// 操作への応答に使うスレッドの数。ホバーと定義を同時に尋ねられても待たせない。
const RESPONDERS: usize = 2;

/// 索引が変わったら、相手に尋ね直してもらうもの。相手の宣言（`workspace` の下）と、頼む要求。
const REFRESHED: [(&str, &str); 2] = [
    ("diagnostics", WorkspaceDiagnosticRefresh::METHOD),
    ("semanticTokens", SemanticTokensRefresh::METHOD),
];

/// GraphQL を埋め込めるファイルの拡張子。
const CODE: &str = "ts,tsx,mts,cts,js,jsx,mjs,cjs,vue,svelte";

/// 索引作りの進み具合の印。知らせる前の要求の番号にも使う。
const INDEXING: &str = "gql-taso-lsp/indexing";

/// ファイルの変更を知らせてもらう登録の印。登録の要求の番号にも使う。
const WATCHING: &str = "gql-taso-lsp/watching";

/// 設定の指すファイルの見張りの登録の印。変わるたびに、後ろに番号を付けて登録し直す。
const WATCHING_NAMED: &str = "gql-taso-lsp/watching-named";

/// 相手の設定の変更を知らせてもらう登録の印。登録の要求の番号にも使う。
const CONFIGURING: &str = "gql-taso-lsp/configuring";

/// 相手の設定の答えを待って、要求に答え始めない時間の上限。普通は、すぐに届く。
const SETTINGS_WAIT: Duration = Duration::from_secs(2);

/// メインループが受け取るもの。
enum Event {
    Message(Incoming),
    /// 標準入力が閉じた。
    Disconnected,
    /// 索引作りの進み具合（百分率）。
    Indexing(u32),
    Indexed(Box<Index>),
    Reloaded(Reloaded),
    Answered {
        ticket: u64,
        answer: Result<Answer, ResponseError>,
    },
}

/// 標準入出力で、終わるまで話す。
///
/// # Errors
///
/// スレッドを作れないとき。
pub fn run() -> io::Result<ExitCode> {
    let (events, incoming) = channel();
    let (outgoing, messages) = channel::<Outgoing>();
    let input = events.clone();
    thread::Builder::new()
        .name("reader".into())
        .spawn(move || read(&mut BufReader::new(io::stdin()), &input))?;
    let writer = thread::Builder::new()
        .name("writer".into())
        .spawn(move || {
            let mut output = io::stdout().lock();
            messages
                .into_iter()
                .try_for_each(|message| message.write(&mut output))
        })?;
    let main = thread::Builder::new()
        .name("main loop".into())
        .stack_size(STACK)
        .spawn(move || serve(events, &incoming, outgoing))?;
    let code = main
        .join()
        .map_err(|_| io::Error::other("the main loop panicked"))??;
    // 残りの応答を書き終えてから終わる。相手が先に閉じていれば、書けなくてよい。
    writer.join().ok();
    Ok(code)
}

/// 入力が閉じるまで読み、最後に必ず [`Event::Disconnected`] を送る。
fn read(input: &mut impl BufRead, events: &Sender<Event>) {
    // 途中で落ちても知らせないと、メインループが、もう来ない入力を待ち続ける。落ちた場所は標準エラーに出る。
    catch_unwind(AssertUnwindSafe(|| read_messages(input, events))).ok();
    events.send(Event::Disconnected).ok();
}

fn read_messages(input: &mut impl BufRead, events: &Sender<Event>) {
    loop {
        match transport::read(input) {
            Ok(Some(incoming)) => {
                if events.send(Event::Message(incoming)).is_err() {
                    return;
                }
            }
            // 壊れたメッセージは飛ばす。番号も読めないので、応えようがない。
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                eprintln!("skipped an unreadable message: {error}");
            }
            Ok(None) | Err(_) => return,
        }
    }
}

fn serve(
    events: Sender<Event>,
    incoming: &Receiver<Event>,
    outgoing: Sender<Outgoing>,
) -> io::Result<ExitCode> {
    let Some((id, params)) = await_initialize(incoming, &outgoing) else {
        return Ok(ExitCode::FAILURE);
    };
    let mut server = Server::new(&params, events, outgoing)?;
    let result = capabilities::initialize_result(server.client, server.has_folders);
    server.respond(id, Ok(result.to_string()));
    server.start_indexing();
    loop {
        let event = match server.settings_deadline {
            Some(deadline) => {
                incoming.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            }
            None => incoming.recv().map_err(RecvTimeoutError::from),
        };
        match event {
            Ok(event) => {
                if let Some(code) = server.handle(event) {
                    return Ok(code);
                }
            }
            Err(RecvTimeoutError::Timeout) => server.stop_waiting_for_settings(),
            Err(RecvTimeoutError::Disconnected) => return Ok(ExitCode::FAILURE),
        }
    }
}

/// `initialize` を待つ。その前に終わったら `None`。
///
/// パラメーターは、届いたままの形で返す。`lsp-types` は 3.17 までで、3.18 の値を断ってしまう。使わない
/// 項目のために話を始められなくならないよう、要るものだけを読む。
fn await_initialize(
    incoming: &Receiver<Event>,
    outgoing: &Sender<Outgoing>,
) -> Option<(RequestId, Value)> {
    for event in incoming {
        let message = match event {
            Event::Message(incoming) => incoming.message,
            Event::Disconnected => break,
            _ => continue,
        };
        let (id, code, message) = match message {
            Message::Request(request) if request.method == Initialize::METHOD => {
                if request.params["capabilities"].is_object() {
                    return Some((request.id, request.params));
                }
                let message = localized!(
                    query::locale(&request.params),
                    "`capabilities` is missing",
                    "capabilities がない"
                );
                (request.id, ErrorCode::InvalidParams, message)
            }
            Message::Request(request) => (
                request.id,
                ErrorCode::ServerNotInitialized,
                // 相手の言語は、まだ分からない。
                "The server is not initialized".into(),
            ),
            Message::Notification(sent) if sent.method == Exit::METHOD => break,
            _ => continue,
        };
        let response = Response::new_err(id, code as i32, message);
        outgoing.send(Outgoing::Message(response.into())).ok();
    }
    None
}

/// まだ応えていない要求。
struct Pending {
    id: RequestId,
    query: Query,
    /// 届いた時点で知らされていた、ファイルの変更の回。
    needs: u64,
    /// 答えを作り始めたときの状態の版。待っていれば `None`。
    revision: Option<u64>,
    cancelled: Arc<AtomicBool>,
}

/// 答えを尋ね直すように頼むこと。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Refreshing {
    /// 相手が受け付けない。
    Off,
    Idle,
    /// 相手の答えを待っている。
    Asked,
    /// 待つ間に、また索引が変わった。答えが届いたら、もう 1 度頼む。
    Outdated,
}

/// 索引作りの進み具合を、相手に見せてよいか。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reporting {
    /// 知らせないか、もう終わった。
    Off,
    /// 相手の了承を待っている。
    Asked,
    Begun,
}

struct Server {
    client: Client,
    events: Sender<Event>,
    outgoing: Sender<Outgoing>,
    responders: ThreadPool,
    /// 参照の検索。長くかかっても、ほかの応答と、ファイルの読み直しを待たせない。
    searchers: ThreadPool,
    background: ThreadPool,

    snapshot: Snapshot,
    /// `snapshot` が変わるたびに増やす（[`Self::snapshot_changed`]）。
    revision: u64,

    /// 届いた順。待っていたものも、この順に答えを作り始める。
    requests: BTreeMap<u64, Pending>,
    next_ticket: u64,

    /// ディスクから読む回。最初の索引作りが 1 回目。
    received: u64,
    applied: u64,
    /// 読んでいる回。1 度に 1 つずつ読み、古い内容で上書きしない。
    reading: Option<u64>,
    /// 次の回で読み直すパス。
    changed: Vec<PathBuf>,

    /// 知らせてほしいファイルの登録を、相手が受け付けるか。
    registers_watchers: bool,
    /// 決まったディレクトリの下だけの見張りを、相手が受け付けるか。
    has_relative_patterns: bool,
    /// 設定の指すファイルのために見張っている所と、それを登録した回。
    watched: Vec<Watched>,
    watched_times: u32,
    /// 相手の設定を尋ねられるか。
    has_settings: bool,
    /// 設定が変わったら知らせてほしいことの登録を、相手が受け付けるか。
    registers_settings: bool,
    /// 設定を尋ねた回数。後から尋ねたものの答えだけを使う。
    settings_times: u32,
    /// 最後に尋ねた設定の答えを、いつまで待つか。待つ間は、要求に答え始めない。
    settings_deadline: Option<Instant>,
    /// 作業フォルダーを、相手が扱うか。
    has_folders: bool,
    shows_progress: bool,
    reporting: Reporting,
    /// [`REFRESHED`] のそれぞれ。
    refreshing: [Refreshing; REFRESHED.len()],
    shut_down: bool,
}

impl Server {
    fn new(params: &Value, events: Sender<Event>, outgoing: Sender<Outgoing>) -> io::Result<Self> {
        let capabilities = &params["capabilities"];
        let workspace = &capabilities["workspace"];
        let folders = folders::initial(params);
        Ok(Self {
            client: Client::new(params),
            events,
            outgoing,
            responders: pool("responder", RESPONDERS)?,
            // 0 は、CPU の数だけ。
            searchers: pool("searcher", 0)?,
            background: pool("background", 0)?,
            snapshot: Snapshot {
                index: Arc::new(Index::new(folders.clone(), Vec::new())),
                folders,
                documents: Arc::default(),
            },
            revision: 0,
            requests: BTreeMap::new(),
            next_ticket: 0,
            received: 0,
            applied: 0,
            reading: None,
            changed: Vec::new(),
            registers_watchers: workspace["didChangeWatchedFiles"]["dynamicRegistration"] == true,
            has_relative_patterns: workspace["didChangeWatchedFiles"]["relativePatternSupport"]
                == true,
            watched: Vec::new(),
            watched_times: 0,
            has_settings: workspace["configuration"] == true,
            registers_settings: workspace["didChangeConfiguration"]["dynamicRegistration"] == true,
            settings_times: 0,
            settings_deadline: None,
            has_folders: workspace["workspaceFolders"] == true,
            shows_progress: capabilities["window"]["workDoneProgress"] == true,
            reporting: Reporting::Off,
            refreshing: REFRESHED.map(|(feature, _)| {
                if workspace[feature]["refreshSupport"] == true {
                    Refreshing::Idle
                } else {
                    Refreshing::Off
                }
            }),
            shut_down: false,
        })
    }

    /// 起きたことを 1 つ扱う。終わるときは、終了コードを返す。
    fn handle(&mut self, event: Event) -> Option<ExitCode> {
        match event {
            Event::Message(Incoming { message, marked }) => match message {
                Message::Request(request) => self.request(request),
                Message::Notification(sent) if sent.method == Exit::METHOD => {
                    return Some(self.exit_code());
                }
                Message::Notification(sent) => self.notified(sent, &marked),
                Message::Response(response) => self.answered_by_client(&response),
            },
            Event::Disconnected => return Some(self.exit_code()),
            Event::Indexing(percentage) => {
                if self.reporting == Reporting::Begun {
                    self.report(WorkDoneProgress::Report(WorkDoneProgressReport {
                        percentage: Some(percentage),
                        ..WorkDoneProgressReport::default()
                    }));
                }
            }
            Event::Indexed(index) => self.indexed(*index),
            Event::Reloaded(reloaded) => self.reloaded(reloaded),
            Event::Answered { ticket, answer } => self.answered(ticket, answer),
        }
        None
    }

    fn exit_code(&self) -> ExitCode {
        if self.shut_down {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }

    fn send(&self, message: impl Into<Message>) {
        // 相手が閉じていれば、まもなく `Disconnected` が届く。
        self.outgoing.send(Outgoing::Message(message.into())).ok();
    }

    /// `answer` は、結果を JSON にしたもの。
    fn respond(&self, id: RequestId, answer: Result<String, ResponseError>) {
        match answer {
            Ok(result) => {
                self.outgoing.send(Outgoing::Answer { id, result }).ok();
            }
            Err(error) => self.send(Response {
                id,
                response_result: Err(error),
            }),
        }
    }

    // 要求。

    fn request(&mut self, request: Request) {
        let id = request.id;
        if self.shut_down {
            let message = localized!(
                self.client.locale,
                "The server is shutting down",
                "shutdown の後の要求"
            );
            let error = error(ErrorCode::InvalidRequest, &message);
            return self.respond(id, Err(error));
        }
        let method = request.method.as_str();
        let asked = match method {
            Initialize::METHOD => {
                let message = localized!(
                    self.client.locale,
                    "`initialize` can be sent only once",
                    "initialize は 1 度だけ送れる"
                );
                Err(error(ErrorCode::InvalidRequest, &message))
            }
            Shutdown::METHOD => {
                self.shut_down = true;
                Ok(Asked::Known(Value::Null))
            }
            _ => query::read(method, request.params, &self.snapshot, self.client.encoding)
                .unwrap_or_else(|| {
                    let message = localized!(
                        self.client.locale,
                        "Unsupported request: {method}",
                        "扱わない要求: {method}"
                    );
                    Err(error(ErrorCode::MethodNotFound, &message))
                }),
        };
        match asked {
            Ok(Asked::Query(query)) => self.start(id, query),
            Ok(Asked::Known(value)) => self.respond(id, Ok(value.to_string())),
            Err(error) => self.respond(id, Err(error)),
        }
    }

    fn start(&mut self, id: RequestId, query: Query) {
        let ticket = self.next_ticket;
        self.next_ticket += 1;
        self.requests.insert(
            ticket,
            Pending {
                id,
                query,
                needs: self.received,
                revision: None,
                cancelled: Arc::default(),
            },
        );
        self.start_ready();
    }

    /// 待っていた変更が索引に入った要求の、答えを作り始める。
    fn start_ready(&mut self) {
        if self.settings_deadline.is_some() {
            return;
        }
        for (ticket, request) in &mut self.requests {
            if request.revision.is_some() || request.needs > self.applied {
                continue;
            }
            request.revision = Some(self.revision);
            let ticket = *ticket;
            let query = request.query.clone();
            let cancelled = request.cancelled.clone();
            let snapshot = self.snapshot.clone();
            let client = self.client;
            let events = self.events.clone();
            let pool = if query.is_slow() {
                &self.searchers
            } else {
                &self.responders
            };
            pool.spawn(move || {
                let answer = guarded(client.locale, || {
                    query.answer(&snapshot, client, &cancelled)
                });
                // 写しを先に手放し、メインループが索引を複製せずに書き換えられるようにする。
                drop(snapshot);
                // 取り消された要求なら、メインループが捨てる。
                let answer = answer.flatten();
                events.send(Event::Answered { ticket, answer }).ok();
            });
        }
    }

    fn answered(&mut self, ticket: u64, answer: Result<Answer, ResponseError>) {
        // 取り消したか、内容が変わったもの。応え終えている。
        let Some(request) = self.requests.get_mut(&ticket) else {
            return;
        };
        if request.revision != Some(self.revision) {
            // ほかのファイルが変わった。尋ねられた位置は変わらないので、作り直す。
            request.revision = None;
            request.cancelled = Arc::default();
            return self.start_ready();
        }
        if let Some(request) = self.requests.remove(&ticket) {
            let answer = answer.map(|Answer { result, notice }| {
                if let Some(message) = notice {
                    self.send(Notification::new(
                        ShowMessage::METHOD.into(),
                        ShowMessageParams {
                            typ: MessageType::WARNING,
                            message,
                        },
                    ));
                }
                result
            });
            self.respond(request.id, answer);
        }
    }

    /// `snapshot` が変わった。作りかけの答えは、もう使えないので、やめさせる（[`Self::answered`] で作り直す）。
    fn snapshot_changed(&mut self) {
        self.revision += 1;
        let requests = self.requests.values();
        for request in requests.filter(|request| request.revision.is_some()) {
            request.cancelled.store(true, Ordering::Relaxed);
        }
    }

    /// `matches` に当たる要求をやめ、`code` で応える。
    fn abandon(&mut self, code: ErrorCode, message: &str, matches: impl Fn(&Pending) -> bool) {
        let abandoned: Vec<Pending> = self
            .requests
            .extract_if(.., |_, request| matches(request))
            .map(|(_, request)| request)
            .collect();
        for request in abandoned {
            request.cancelled.store(true, Ordering::Relaxed);
            self.respond(request.id, Err(error(code, message)));
        }
    }

    // 知らせ。

    fn notified(&mut self, sent: Notification, marked: &Marked) {
        let method = sent.method.clone();
        if let Err(error) = self.notification(sent, marked) {
            eprintln!("cannot read {method}: {error}");
        }
    }

    /// `marked` は、`sent` と一緒に読んだもの。
    fn notification(&mut self, sent: Notification, marked: &Marked) -> serde_json::Result<()> {
        fn params<N: lsp_types::notification::Notification>(
            sent: Notification,
        ) -> serde_json::Result<N::Params> {
            serde_json::from_value(sent.params)
        }

        match sent.method.as_str() {
            Initialized::METHOD => {
                self.ask_settings();
                self.ask_to_tell_settings();
                self.ask_to_watch();
                self.ask_to_report();
            }
            Cancel::METHOD => {
                let id = match params::<Cancel>(sent)?.id {
                    NumberOrString::Number(id) => id.into(),
                    NumberOrString::String(id) => id.into(),
                };
                let message = localized!(self.client.locale, "Cancelled", "取り消された");
                self.abandon(ErrorCode::RequestCanceled, &message, |request| {
                    request.id == id
                });
            }
            DidOpenTextDocument::METHOD => {
                let document = params::<DidOpenTextDocument>(sent)?.text_document;
                let path = uri::opened(&document.uri, &document.language_id);
                let edit = |_: Option<&Text>| Some(Text::open(document.text, marked));
                self.edit(path, &document.uri, document.version, edit);
            }
            DidChangeTextDocument::METHOD => {
                let params = params::<DidChangeTextDocument>(sent)?;
                let encoding = self.client.encoding;
                let VersionedTextDocumentIdentifier { uri, version } = &params.text_document;
                self.edit(self.snapshot.path(uri), uri, *version, |before| {
                    let mut text = before?.clone();
                    encoding.apply(&mut text, &params.content_changes, marked);
                    Some(text)
                });
            }
            DidCloseTextDocument::METHOD => {
                let uri = params::<DidCloseTextDocument>(sent)?.text_document.uri;
                if let Some(path) = self.snapshot.path(&uri)
                    && Arc::make_mut(&mut self.snapshot.documents)
                        .remove(&path)
                        .is_some()
                {
                    self.content_changed(&path);
                    self.reload([path]);
                }
            }
            DidChangeWatchedFiles::METHOD => {
                let changes = params::<DidChangeWatchedFiles>(sent)?.changes;
                let paths = changes
                    .iter()
                    .filter_map(|change| uri::to_path(&change.uri));
                let index = self.snapshot.index.clone();
                // 読んでいる途中なら、設定も変わるかもしれないので、まだ決められない。
                let is_settled = self.reading.is_none();
                self.reload(paths.filter(|path| !(is_settled && is_ignored(index.layout(), path))));
            }
            // 届いた値は使わず、尋ね直す。何を書いて知らせるかは、相手によって違う。
            DidChangeConfiguration::METHOD => self.ask_settings(),
            DidChangeWorkspaceFolders::METHOD => {
                let event = params::<DidChangeWorkspaceFolders>(sent)?.event;
                self.change_folders(
                    &folders::paths(&event.removed),
                    &folders::paths(&event.added),
                );
            }
            _ => {}
        }
        Ok(())
    }

    /// 開いている文書 `path` の内容を、`edit` の返すものにする。`path` がなければ、扱わない文書。
    fn edit(
        &mut self,
        path: Option<PathBuf>,
        uri: &Uri,
        version: i32,
        edit: impl FnOnce(Option<&Text>) -> Option<Text>,
    ) {
        let Some(path) = path else {
            return;
        };
        let before = self.snapshot.documents.get(&path);
        let had_graphql = before.is_none_or(|document| document.tree.has_graphql());
        let before = before.map(|document| &document.text);
        let Some(text) = edit(before) else {
            return;
        };
        // Taso Code は、索引ができると全体を送り直してくる。答えを作っている要求を捨てない。
        // 文字列でなく [`Text`] で比べる。片側だけの文字の値は、文字列には表れない。
        if before == Some(&text) {
            if let Some(document) = Arc::make_mut(&mut self.snapshot.documents).get_mut(&path) {
                document.version = version;
            }
            return;
        }
        let Some((tree, summary)) = parse(&path, text.as_str().to_owned()) else {
            return;
        };
        let has_graphql = had_graphql || summary.is_some();
        // 答えを作っている間は、書き換えるときに索引が複製される。GraphQL のないファイルでは触れない。
        if summary.is_some() || self.snapshot.index.file(&path).is_some() {
            Arc::make_mut(&mut self.snapshot.index).apply([(path.clone(), summary)]);
        }
        let document = Document {
            uri: uri.clone(),
            version,
            text,
            tree: Arc::new(tree),
        };
        Arc::make_mut(&mut self.snapshot.documents).insert(path.clone(), document);
        // TypeScript だけの編集で、ほかの答えを作り直さない。
        if has_graphql {
            self.content_changed(&path);
        }
    }

    /// 開いているファイルの内容が変わった。前の内容の位置を尋ねた要求には、もう答えられない。
    ///
    /// 位置を尋ねない要求（[`Query::survives_edits`]）は、いまの内容で作り直す。
    fn content_changed(&mut self, path: &Path) {
        self.snapshot_changed();
        let message = localized!(self.client.locale, "Content modified", "内容が変わった");
        self.abandon(ErrorCode::ContentModified, &message, |request| {
            request.query.path == path && !request.query.survives_edits()
        });
    }

    // ディスクの内容。

    fn start_indexing(&mut self) {
        let folders = self.snapshot.folders.clone();
        self.received += 1;
        self.reading = Some(self.received);
        let events = self.events.clone();
        self.background.spawn(move || {
            let index = load(folders, |done, total| {
                // 1 割ごとに知らせる。
                let tenths = done * 10 / total;
                if tenths > (done - 1) * 10 / total
                    && let Ok(tenths) = u32::try_from(tenths)
                {
                    events.send(Event::Indexing(tenths * 10)).ok();
                }
            });
            let index = Box::new(index);
            events.send(Event::Indexed(index)).ok();
        });
    }

    fn indexed(&mut self, mut index: Index) {
        index.set_folders(self.snapshot.folders.clone());
        index.set_given(self.snapshot.index.layout().given().to_vec());
        let documents = self.snapshot.documents.iter();
        index.apply(documents.map(|(path, document)| (path.clone(), indexed(&document.tree))));
        self.snapshot.index = Arc::new(index);
        self.watch_named();
        if self.reporting == Reporting::Begun {
            self.end_report();
        }
        self.finish_reading();
        self.refresh();
    }

    /// 開いたファイルの編集のほかで索引が変わったので、[`REFRESHED`] を尋ね直すように頼む。
    fn refresh(&mut self) {
        (0..REFRESHED.len()).for_each(|at| self.ask_again(at));
    }

    /// `REFRESHED[at]` を尋ね直すように頼む。
    ///
    /// 相手が答えるまでに続けて変わったら、答えの後に 1 度だけ頼む。
    fn ask_again(&mut self, at: usize) {
        match self.refreshing[at] {
            Refreshing::Idle if !self.shut_down => {
                self.refreshing[at] = Refreshing::Asked;
                let (_, method) = REFRESHED[at];
                self.send(Request::new(refresh_id(method), method.into(), ()));
            }
            Refreshing::Asked => self.refreshing[at] = Refreshing::Outdated,
            Refreshing::Off | Refreshing::Idle | Refreshing::Outdated => {}
        }
    }

    /// 索引に関わるファイルの変更を、知らせるように頼む。断られても、開いたファイルの変更は分かる。
    fn ask_to_watch(&self) {
        if !self.registers_watchers {
            return;
        }
        let watcher = |glob: &str, kind| FileSystemWatcher {
            glob_pattern: GlobPattern::String(glob.into()),
            kind,
        };
        self.register_watchers(
            WATCHING.into(),
            vec![
                watcher("**/*.{graphql,graphqls,gql}", None),
                watcher(&format!("**/*.{{{CODE}}}"), None),
                watcher(config::GLOB, None),
                watcher(
                    "**/{schema,introspection,*.schema,*.introspection}.json",
                    None,
                ),
                // ディレクトリごと消えると、中のファイルは知らされないことがある。
                watcher("**", Some(WatchKind::Delete)),
            ],
        );
    }

    /// 設定の指す、作業フォルダーの外や `node_modules` の中のファイルと、ほかの名前の JSON の変更も、知らせる
    /// ように頼む。[`Self::ask_to_watch`] の見張りには当たらない。
    fn watch_named(&mut self) {
        if !self.registers_watchers || !self.has_relative_patterns || self.shut_down {
            return;
        }
        let watched = self.snapshot.index.layout().watched();
        if watched == self.watched {
            return;
        }
        if !self.watched.is_empty() {
            let id = format!("{WATCHING_NAMED}/{}", self.watched_times);
            self.send(Request::new(
                format!("{id}/end").into(),
                UnregisterCapability::METHOD.into(),
                UnregistrationParams {
                    unregisterations: vec![Unregistration {
                        id,
                        method: DidChangeWatchedFiles::METHOD.into(),
                    }],
                },
            ));
        }
        self.watched_times += 1;
        let watchers = watched.iter().filter_map(|watched| {
            let glob = if watched.is_deep { "**/" } else { "" };
            Some(FileSystemWatcher {
                glob_pattern: GlobPattern::Relative(RelativePattern {
                    base_uri: OneOf::Right(uri::from_path(&watched.directory)?),
                    pattern: format!("{glob}*.{{graphql,graphqls,gql,json,{CODE}}}"),
                }),
                kind: None,
            })
        });
        let watchers: Vec<_> = watchers.collect();
        if !watchers.is_empty() {
            let id = format!("{WATCHING_NAMED}/{}", self.watched_times);
            self.register_watchers(id, watchers);
        }
        self.watched = watched;
    }

    fn register_watchers(&self, id: String, watchers: Vec<FileSystemWatcher>) {
        let options = DidChangeWatchedFilesRegistrationOptions { watchers };
        self.register(id, DidChangeWatchedFiles::METHOD, json!(options));
    }

    /// 知らせ `method` を送るように頼む。
    fn register(&self, id: String, method: &str, options: Value) {
        self.send(Request::new(
            id.clone().into(),
            RegisterCapability::METHOD.into(),
            RegistrationParams {
                registrations: vec![Registration {
                    id,
                    method: method.into(),
                    register_options: Some(options),
                }],
            },
        ));
    }

    /// 作業フォルダーを足し引きし、除いたものと加えたものの下を読み直す。
    fn change_folders(&mut self, removed: &[PathBuf], added: &[PathBuf]) {
        let folders = self.snapshot.folders.changed(removed, added);
        if folders == self.snapshot.folders {
            return;
        }
        Arc::make_mut(&mut self.snapshot.index).set_folders(folders.clone());
        self.snapshot.folders = folders;
        self.snapshot_changed();
        self.reload(removed.iter().chain(added).cloned());
        // 索引が変わらなくても、どのファイルを調べるかは変わる。
        self.refresh();
    }

    // 相手の設定。

    fn ask_settings(&mut self) {
        if !self.has_settings || self.shut_down {
            return;
        }
        self.settings_times += 1;
        // 続けて変わっても、待つ時間を延ばさない。
        self.settings_deadline
            .get_or_insert_with(|| Instant::now() + SETTINGS_WAIT);
        self.send(Request::new(
            settings_id(self.settings_times),
            WorkspaceConfiguration::METHOD.into(),
            json!({ "items": [{ "section": settings::SECTION }] }),
        ));
    }

    /// 設定が変わったら、知らせるように頼む。
    fn ask_to_tell_settings(&self) {
        if self.has_settings && self.registers_settings {
            self.register(
                CONFIGURING.into(),
                DidChangeConfiguration::METHOD,
                json!({ "section": settings::SECTION }),
            );
        }
    }

    /// 最後に尋ねた設定の答えが届いた。断られたら、前の設定のままにする。
    fn settings_answered(&mut self, response: &Response) {
        self.settings_deadline = None;
        match &response.response_result {
            Ok(result) => self.change_given(settings::schemas(&result[0])),
            Err(error) => eprintln!("cannot get the settings: {}", error.message),
        }
        self.start_ready();
    }

    /// 相手が設定を答えないので、いまの索引で答え始める。後から届けば、そのときに使う。
    fn stop_waiting_for_settings(&mut self) {
        eprintln!("the client has not answered `workspace/configuration` yet");
        self.settings_deadline = None;
        self.start_ready();
    }

    /// 相手が渡したスキーマのファイルを変え、足したものと除いたものを読み直す。
    fn change_given(&mut self, given: Vec<PathBuf>) {
        if given.is_empty() && self.snapshot.index.layout().given().is_empty() {
            return;
        }
        let changed = Arc::make_mut(&mut self.snapshot.index).set_given(given);
        if changed.is_empty() {
            return;
        }
        self.snapshot_changed();
        self.reload(changed);
        // 待たせていた要求にも、読み終えてから答える。
        for request in self.requests.values_mut() {
            request.needs = self.received;
        }
        // ファイルがなくて索引が変わらなくても、スキーマが揃っているかは変わる。
        self.refresh();
    }

    /// `paths` をディスクから読み直す。
    fn reload(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        let before = self.changed.len();
        self.changed.extend(paths);
        if self.changed.len() > before {
            self.received += 1;
            self.start_reading();
        }
    }

    fn start_reading(&mut self) {
        if self.reading.is_some() || self.changed.is_empty() {
            return;
        }
        self.reading = Some(self.received);
        let changed: HashSet<PathBuf> = self.changed.drain(..).collect();
        let index = self.snapshot.index.clone();
        let events = self.events.clone();
        self.background.spawn(move || {
            let reloaded = reload(&index, &changed);
            // 写しを先に手放し、メインループが索引を複製せずに書き換えられるようにする。
            drop(index);
            events.send(Event::Reloaded(reloaded)).ok();
        });
    }

    fn reloaded(&mut self, reloaded: Reloaded) {
        let Reloaded {
            configs,
            mut files,
            skipped,
        } = reloaded;
        // 開いている文書は、ディスクより優先する。
        files.retain(|(path, _)| !self.snapshot.documents.contains_key(path));
        let index = Arc::make_mut(&mut self.snapshot.index);
        let is_changed = match configs {
            Some(configs) => {
                index.set_configs(configs, files);
                true
            }
            None => index.apply(files),
        };
        index.skip(&skipped);
        self.watch_named();
        self.finish_reading();
        if is_changed {
            self.refresh();
        }
    }

    fn finish_reading(&mut self) {
        self.snapshot_changed();
        if let Some(read) = self.reading.take() {
            self.applied = read;
        }
        self.start_reading();
        self.start_ready();
    }

    // 索引作りの進み具合。

    fn ask_to_report(&mut self) {
        if !self.shows_progress {
            return;
        }
        self.reporting = Reporting::Asked;
        self.send(Request::new(
            INDEXING.to_owned().into(),
            WorkDoneProgressCreate::METHOD.into(),
            WorkDoneProgressCreateParams {
                token: NumberOrString::String(INDEXING.into()),
            },
        ));
    }

    fn answered_by_client(&mut self, response: &Response) {
        let mut refreshed = REFRESHED.iter();
        if let Some(at) = refreshed.position(|(_, method)| response.id == refresh_id(method)) {
            let before = self.refreshing[at];
            if matches!(before, Refreshing::Asked | Refreshing::Outdated) {
                self.refreshing[at] = Refreshing::Idle;
            }
            if before == Refreshing::Outdated {
                self.ask_again(at);
            }
            return;
        }
        if response.id == settings_id(self.settings_times) {
            return self.settings_answered(response);
        }
        if self.reporting != Reporting::Asked || response.id != INDEXING.to_owned().into() {
            return;
        }
        if response.response_result.is_err() {
            self.reporting = Reporting::Off;
            return;
        }
        self.reporting = Reporting::Begun;
        self.report(WorkDoneProgress::Begin(WorkDoneProgressBegin {
            title: localized!(
                self.client.locale,
                "Indexing workspace",
                "ワークスペースの索引を作成中"
            ),
            percentage: Some(0),
            ..WorkDoneProgressBegin::default()
        }));
        // 了承より先に、索引ができていた。
        if self.applied > 0 {
            self.end_report();
        }
    }

    fn end_report(&mut self) {
        self.report(WorkDoneProgress::End(WorkDoneProgressEnd::default()));
        self.reporting = Reporting::Off;
    }

    fn report(&self, progress: WorkDoneProgress) {
        self.send(Notification::new(
            Progress::METHOD.into(),
            ProgressParams {
                token: NumberOrString::String(INDEXING.into()),
                value: ProgressParamsValue::WorkDone(progress),
            },
        ));
    }
}

/// 尋ね直すように頼む要求 `method` の番号。
fn refresh_id(method: &str) -> RequestId {
    format!("gql-taso-lsp/{method}").into()
}

/// `times` 回目に設定を尋ねる要求の番号。
fn settings_id(times: u32) -> RequestId {
    format!("gql-taso-lsp/settings/{times}").into()
}

fn pool(name: &'static str, threads: usize) -> io::Result<ThreadPool> {
    ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(move |number| format!("{name} {number}"))
        .stack_size(STACK)
        .build()
        .map_err(io::Error::other)
}

/// 開いた文書の構文木と要約。扱わない種類か、解析が落ちたら `None`。
fn parse(path: &Path, text: String) -> Option<(Tree, Option<FileSummary>)> {
    let language = Language::of(path)?;
    let parse = || {
        let tree = Tree::parse(text, language);
        let summary = indexed(&tree);
        (tree, summary)
    };
    catch_unwind(AssertUnwindSafe(parse)).ok()
}

/// `work` が落ちても、サーバーを続ける。落ちた場所は標準エラーに出る。
fn guarded<T>(locale: Locale, work: impl FnOnce() -> T) -> Result<T, ResponseError> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|_| {
        let message = localized!(
            locale,
            "The server crashed while preparing the answer",
            "答えを作る途中で落ちた"
        );
        error(ErrorCode::InternalError, &message)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 読もうとすると落ちる入力。
    struct Panicking;

    impl io::Read for Panicking {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("わざと落とす");
        }
    }

    impl BufRead for Panicking {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            panic!("わざと落とす");
        }

        fn consume(&mut self, _: usize) {}
    }

    #[test]
    fn a_panic_while_reading_disconnects() {
        let (events, incoming) = channel();
        read(&mut Panicking, &events);
        assert!(matches!(incoming.try_recv(), Ok(Event::Disconnected)));
        assert!(incoming.try_recv().is_err());
    }

    #[test]
    fn a_panic_becomes_an_error_and_the_thread_survives() {
        let (sender, results) = channel();
        let pool = pool("test", 1).unwrap();
        for panics in [true, false] {
            let sender = sender.clone();
            pool.spawn(move || {
                let result = guarded(Locale::default(), || {
                    assert!(!panics, "わざと落とす");
                    1
                });
                sender.send(result.map_err(|error| error.code)).unwrap();
            });
        }
        assert_eq!(
            results.recv().unwrap(),
            Err(ErrorCode::InternalError as i32)
        );
        assert_eq!(results.recv().unwrap(), Ok(1));
    }
}
