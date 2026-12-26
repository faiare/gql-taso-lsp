//! LSP 3.18 への準拠。仕様の metaModel から作った入力を実行ファイルに送り、答えを仕様と照合する。
//!
//! 届いたメッセージの照合は `Client` がすべて行うので、ここではおもに、送る側の網羅と、型で表せない
//! 決まりを確かめる。照合は `tests/server.rs` のすべてのやり取りにも働く。
//!
//! 確かめていないもの:
//! - 単独の `\r` を行の終わりとすること。わざと従っていない（`src/server/position.rs`）。
//! - 読めないメッセージへの、番号が `null` の応答。`lsp-server` の型では送れない。
//! - 知らせに書かれた文字コードが UTF-8 でないときの誤り。`lsp-server` は `Content-Type` を読まない。

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::PathBuf;

use serde_json::{Value, json};

use client::{Client, project, spec, uri};

#[allow(dead_code, reason = "一部の項目だけを使う")]
#[path = "../client/mod.rs"]
mod client;
mod samples;

const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const NOT_INITIALIZED: i64 = -32002;
const REQUEST_CANCELLED: i64 = -32800;

/// 宣言できる機能をすべて宣言する相手。
fn everything() -> Value {
    let mut capabilities = samples::of("ClientCapabilities", "file:///").swap_remove(0);
    // 名前は仕様で決まっていて、型からは作れない。
    capabilities["textDocument"]["completion"]["completionItem"]["resolveSupport"] =
        json!({"properties": ["documentation", "detail"]});
    let names = |list| {
        let names = spec::named("enumerations", "name", list).unwrap()["values"].as_array();
        let names = names.unwrap().iter().map(|value| value["value"].clone());
        Value::Array(names.collect())
    };
    let tokens = &mut capabilities["textDocument"]["semanticTokens"];
    tokens["tokenTypes"] = names("SemanticTokenTypes");
    tokens["tokenModifiers"] = names("SemanticTokenModifiers");
    capabilities
}

const CODE: &str = "type Query {
  post(id: ID!): Post
}

type Post {
  id: ID!
  title: String
}

query Show($id: ID!) {
  post(id: $id) { id title }
}
";

/// 誤りと、書きかけのコードを持つプロジェクト。
fn sample(name: &str) -> (PathBuf, PathBuf) {
    let root = project(&format!("conformance_{name}"), &[("post.graphql", CODE)]);
    let path = root.join("post.graphql");
    (root, path)
}

fn asks(client: &mut Client, method: &str, params: &Value) -> Value {
    let id = client.send(method, params);
    client.response(id)
}

fn params_of(message: &Value, uri: &str) -> Vec<Value> {
    match message["params"]["name"].as_str() {
        Some(name) => samples::of(name, uri),
        None => vec![Value::Null],
    }
}

/// 照合する側が、誤りを見つけられること。
#[test]
fn the_checker_accepts_samples_and_rejects_mistakes() {
    for list in ["requests", "notifications"] {
        for message in spec::sent_by_clients(list) {
            let Some(name) = message["params"]["name"].as_str() else {
                continue;
            };
            let samples = samples::of(name, "file:///a.graphql");
            assert!(!samples.is_empty(), "{name}");
            for sample in samples {
                spec::check(name, &sample).unwrap();
            }
        }
    }

    let range = |start: u32, end: u32| {
        json!({
            "start": {"line": 0, "character": start}, "end": {"line": 0, "character": end},
        })
    };
    for (name, value) in [
        ("Position", json!({"line": 0})),
        ("Position", json!({"line": -1, "character": 0})),
        ("Position", json!({"line": 0, "character": 1_u64 << 31})),
        ("Position", json!({"line": 0, "character": 0, "colum": 0})),
        ("Range", range(2, 1)),
        ("MarkupContent", json!({"kind": "html", "value": ""})),
        (
            "Location",
            json!({"uri": "/a.graphql", "range": range(0, 1)}),
        ),
        (
            "Location",
            json!({"uri": "file:///a b.graphql", "range": range(0, 1)}),
        ),
        ("CompletionItem", json!({"label": "a", "detail": null})),
        ("CompletionItem", json!({"label": "a", "kind": 26})),
    ] {
        assert!(spec::check(name, &value).is_err(), "{name}: {value}");
    }

    let edit = |start, end| json!({"range": range(start, end), "newText": ""});
    let nothing = json!({});
    for (method, params, result) in [
        (
            "textDocument/hover",
            json!({}),
            json!({"contents": {"kind": "markdown", "value": ""}}),
        ),
        (
            "textDocument/definition",
            json!({}),
            json!([{
                "targetUri": "file:///a", "targetRange": range(0, 1),
                "targetSelectionRange": range(0, 1),
            }]),
        ),
        (
            "textDocument/implementation",
            json!({}),
            json!([{
                "targetUri": "file:///a", "targetRange": range(0, 1),
                "targetSelectionRange": range(0, 1),
            }]),
        ),
        (
            "textDocument/completion",
            json!({"position": {"line": 0, "character": 3}}),
            json!([{"label": "a", "textEdit": edit(0, 2)}]),
        ),
        (
            "textDocument/completion",
            json!({"position": {"line": 0, "character": 1}}),
            json!([{
                "label": "a", "textEdit": edit(0, 2), "additionalTextEdits": [edit(1, 3)],
            }]),
        ),
        (
            "completionItem/resolve",
            json!({"label": "a"}),
            json!({"label": "b"}),
        ),
        (
            "textDocument/rename",
            json!({}),
            json!({"documentChanges": []}),
        ),
        (
            "textDocument/rename",
            json!({}),
            json!({"changes": {"file:///a": [edit(0, 2), edit(1, 3)]}}),
        ),
        (
            "textDocument/codeAction",
            json!({"context": {"diagnostics": []}}),
            json!([{"title": "a", "kind": "quickfix"}]),
        ),
        (
            "textDocument/diagnostic",
            json!({}),
            json!({"kind": "full", "items": [{"range": range(0, 1), "message": "", "tags": [1]}]}),
        ),
        // 相手は、どの種類も知らない。
        (
            "textDocument/semanticTokens/full",
            json!({}),
            json!({"data": [0, 0, 1, 0, 0]}),
        ),
        (
            "textDocument/inlayHint",
            json!({"range": range(0, 1)}),
            json!([{"position": {"line": 0, "character": 2}, "label": "a"}]),
        ),
        (
            "textDocument/inlayHint",
            json!({"range": range(0, 1)}),
            json!([{"position": {"line": 0, "character": 1}, "label": ""}]),
        ),
        (
            "textDocument/documentSymbol",
            json!({}),
            json!([{
                "name": "a", "kind": 5, "range": range(0, 1), "selectionRange": range(0, 1),
            }]),
        ),
        (
            "textDocument/documentSymbol",
            json!({}),
            json!([{
                "name": "a", "kind": 22, "location": {"uri": "file:///a", "range": range(0, 1)},
            }]),
        ),
        (
            "workspace/symbol",
            json!({}),
            json!([{
                "name": " ", "kind": 5, "location": {"uri": "file:///a", "range": range(0, 1)},
            }]),
        ),
        (
            "workspace/symbol",
            json!({}),
            json!([{"name": "a", "kind": 5, "location": {"uri": "file:///a"}}]),
        ),
        (
            "textDocument/formatting",
            json!({}),
            json!([
                {"range": range(0, 2), "newText": ""},
                {"range": range(1, 3), "newText": ""},
            ]),
        ),
        (
            "textDocument/rangeFormatting",
            json!({"range": range(1, 2)}),
            json!([{"range": range(0, 2), "newText": ""}]),
        ),
        (
            "textDocument/foldingRange",
            json!({}),
            json!([{"startLine": 2, "endLine": 1}]),
        ),
        (
            "textDocument/foldingRange",
            json!({}),
            json!([{"startLine": 1, "endLine": 2, "collapsedText": "a"}]),
        ),
        (
            "textDocument/selectionRange",
            json!({"positions": [{"line": 0, "character": 1}]}),
            json!([]),
        ),
        (
            "textDocument/selectionRange",
            json!({"positions": [{"line": 0, "character": 1}]}),
            json!([{"range": range(0, 2), "parent": {"range": range(1, 3)}}]),
        ),
    ] {
        let response = json!({"id": 1, "result": result});
        let checked = spec::check_response(method, &params, &response, &nothing);
        assert!(checked.is_err(), "{method}: {result}");
    }
    let nests = json!({"textDocument": {
        "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
    }});
    let symbol = |name: Value| {
        json!({"id": 1, "result": [{
            "name": "a", "kind": 5, "range": range(1, 2), "selectionRange": name,
        }]})
    };
    for (name, holds) in [(range(1, 2), true), (range(0, 2), false)] {
        let method = "textDocument/documentSymbol";
        let checked = spec::check_response(method, &nothing, &symbol(name), &nests);
        assert_eq!(checked.is_ok(), holds, "{checked:?}");
    }
    for response in [
        json!({}),
        json!({"result": null, "error": {"code": 1, "message": ""}}),
    ] {
        assert!(spec::check_response("shutdown", &nothing, &response, &nothing).is_err());
    }
    for (message, expected) in [
        (
            json!({"id": 1, "method": "workspace/diagnostic/refresh"}),
            "宣言していない",
        ),
        (
            json!({"method": "textDocument/didOpen", "params": {}}),
            "送れない",
        ),
        (json!({"method": "window/none"}), "仕様にない"),
    ] {
        let error = spec::check_sent(&message, &nothing).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

/// 3.18 のどの項目を書いた `initialize` も受け取れること。
#[test]
fn every_form_of_initialize_is_accepted() {
    let (root, _) = sample("initialize");
    let all = samples::of("InitializeParams", &uri(&root));
    assert!(all.len() > 2);
    std::thread::scope(|scope| {
        for params in all {
            scope.spawn(move || {
                let mut client = Client::start();
                let answer = asks(&mut client, "initialize", &params);
                assert!(answer.get("error").is_none(), "{answer}: {params}");
                client.notify("initialized", &json!({}));
                client.finish();
            });
        }
    });
}

/// 宣言した要求には必ず答え、ほかは `MethodNotFound` で断る。
#[test]
fn announced_requests_are_answered_and_others_are_refused() {
    let (root, path) = sample("requests");
    let mut client = Client::start();
    let announced = client.initialize(&root, &everything())["capabilities"].clone();
    client.did_open(&path, CODE);
    let mut answered = BTreeSet::new();
    for request in spec::sent_by_clients("requests") {
        let method = request["method"].as_str().unwrap();
        if ["initialize", "shutdown"].contains(&method) {
            continue;
        }
        let provider = request["serverCapability"].as_str();
        let is_announced = provider.is_some_and(|path| spec::is_supported(&announced, path));
        for params in params_of(request, &uri(&path)) {
            let answer = asks(&mut client, method, &params);
            let code = &answer["error"]["code"];
            if is_announced {
                assert_ne!(*code, METHOD_NOT_FOUND, "{method}");
                assert_ne!(*code, INVALID_PARAMS, "{answer}: {params}");
                answered.insert(method);
            } else {
                assert_eq!(*code, METHOD_NOT_FOUND, "{method}: {answer}");
            }
        }
    }
    let expected = [
        "completionItem/resolve",
        "textDocument/codeAction",
        "textDocument/completion",
        "textDocument/definition",
        "textDocument/diagnostic",
        "textDocument/documentHighlight",
        "textDocument/documentSymbol",
        "textDocument/foldingRange",
        "textDocument/formatting",
        "textDocument/hover",
        "textDocument/implementation",
        "textDocument/prepareRename",
        "textDocument/rangeFormatting",
        "textDocument/references",
        "textDocument/rename",
        "textDocument/selectionRange",
        "textDocument/semanticTokens/full",
        "textDocument/semanticTokens/range",
        "textDocument/signatureHelp",
        "textDocument/typeDefinition",
        "workspace/symbol",
    ];
    assert!(answered.iter().eq(&expected), "{answered:?}");

    let answer = asks(&mut client, "$/unknown", &json!({}));
    assert_eq!(answer["error"]["code"], METHOD_NOT_FOUND);
}

/// どの知らせも、読めないことがなく、応答も返さない。
#[test]
fn every_notification_is_read() {
    let (root, path) = sample("notifications");
    let mut client = Client::open(&root, &everything());
    let mut sent = 0;
    for notification in spec::sent_by_clients("notifications") {
        let method = notification["method"].as_str().unwrap();
        if method == "exit" {
            continue;
        }
        for params in params_of(notification, &uri(&path)) {
            client.notify(method, &params);
            sent += 1;
        }
    }
    assert!(sent > 100, "{sent}");
    client.notify("$/unknown", &json!({"a": 1}));
    // 応答が返れば、`Client` が待っていないものとして失敗する。
    let last = json!([{"text": "type A {\n"}]);
    client.did_open(&path, "");
    client.did_change(&path, &last);
    assert_eq!(client.diagnostics(&path).len(), 1);
    let errors = client.finish();
    assert!(!errors.contains("cannot read"), "{errors}");
    assert!(!errors.contains("unreadable"), "{errors}");
}

/// 仕様の「Server lifecycle」。
#[test]
fn the_session_follows_the_lifecycle() {
    let (root, path) = sample("lifecycle");
    let mut client = Client::start();
    for request in spec::sent_by_clients("requests") {
        let method = request["method"].as_str().unwrap();
        if method != "initialize" {
            let params = params_of(request, &uri(&path)).swap_remove(0);
            let answer = asks(&mut client, method, &params);
            assert_eq!(answer["error"]["code"], NOT_INITIALIZED, "{method}");
        }
    }
    // `initialize` の前の知らせは捨てる。
    client.did_open(&path, "type Dropped {");
    client.initialize(&root, &json!({}));
    let document = json!({"textDocument": {"uri": uri(&path)}});
    assert_eq!(client.diagnostics(&path), []);

    // `initialize` は 1 度だけ。断っても、話は続けられる。
    let again = json!({"processId": null, "rootUri": null, "capabilities": {}});
    let id = client.send("textDocument/diagnostic", &document);
    client.send_as(&json!("again"), "initialize", &again);
    assert!(client.response(id).get("result").is_some());
    let refused = client.response_to(&json!("again"));
    assert_eq!(refused["error"]["code"], INVALID_REQUEST);
    assert_eq!(client.diagnostics(&path), []);

    client.request("shutdown", &Value::Null);
    let answer = asks(&mut client, "textDocument/diagnostic", &document);
    assert_eq!(answer["error"]["code"], INVALID_REQUEST);
    client.notify("exit", &Value::Null);
    assert_eq!(client.exit_code(), Some(0));

    // `initialize` がなくても `exit` で終わる。`shutdown` がなければ 1。
    let mut client = Client::start();
    client.notify("exit", &Value::Null);
    assert_eq!(client.exit_code(), Some(1));
}

/// 番号は整数でも文字列でもよく、`1` と `"1"` は別のもの。
#[test]
fn ids_are_returned_as_they_were_sent() {
    let (root, path) = sample("ids");
    let mut client = Client::open(&root, &json!({}));
    let document = json!({"textDocument": {"uri": uri(&path)}});
    let ids = [
        json!(1000),
        json!("1000"),
        json!(-1),
        json!(""),
        json!("あ"),
    ];
    for id in &ids {
        client.send_as(id, "textDocument/diagnostic", &document);
    }
    let mut left = ids.to_vec();
    while !left.is_empty() {
        let answer = client.receive();
        assert!(answer.get("result").is_some(), "{answer}");
        let at = left.iter().position(|id| *id == answer["id"]).unwrap();
        left.remove(at);
    }

    // 取り消しは、文字列の番号でもできる。取り消されても、必ず応える。
    let mut client = Client::start();
    client.initialize(&root, &json!({}));
    client.send_as(&json!("7"), "textDocument/diagnostic", &document);
    client.notify("$/cancelRequest", &json!({"id": 7}));
    client.notify("$/cancelRequest", &json!({"id": "7"}));
    let answer = client.receive();
    assert_eq!(answer["id"], "7");
    let is_answered = answer.get("result").is_some();
    assert!(
        is_answered || answer["error"]["code"] == REQUEST_CANCELLED,
        "{answer}"
    );
}

/// 仕様の「Header Part」。
#[test]
fn headers_are_read_as_specified() {
    let (root, path) = sample("headers");
    let mut client = Client::open(&root, &json!({}));
    for (n, header) in [
        "Content-Length: {}\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n",
        // 前の版の書き方。
        "Content-Type: application/vscode-jsonrpc; charset=utf8\r\nContent-Length: {}\r\n\r\n",
        // HTTP と同じく、名前の大文字と小文字は区別しない。
        "content-length: {}\r\n\r\n",
    ]
    .into_iter()
    .enumerate()
    {
        // 長さは、文字でなくバイトで数える。
        let text = format!("# あ😀\ntype C{n} {{");
        let opened = json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
            "textDocument": {"uri": uri(&path), "languageId": "graphql", "version": n, "text": text},
        }})
        .to_string();
        let header = header.replace("{}", &opened.len().to_string());
        let message = [header.as_bytes(), opened.as_bytes()].concat();
        // 途中で切れて届いても読める。
        for part in message.chunks(7) {
            client.input.write_all(part).unwrap();
            client.input.flush().unwrap();
        }
        assert_eq!(client.diagnostics(&path)[0].0, 1, "{n}");
    }
}
