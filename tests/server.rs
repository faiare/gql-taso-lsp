//! 実行ファイルを起動し、LSP で話す。機能ごとの答えの中身は、それぞれのテストで確かめる。

use std::fs;
use std::io::Write as _;

use serde_json::{Value, json};

use client::{Client, at, project, uri, write_file};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;

/// 閉じていない定義。誤りが、名前の長さで見分けられる。
const BROKEN: &str = "type A {\n  a: Int\n";

/// 索引ができるまで待つ。診断は、届いている変更が索引に入ってから答える。
fn ready(client: &mut Client, path: &std::path::Path) {
    client.diagnostics(path);
}

#[test]
fn only_what_is_used_is_announced() {
    let root = project("announced", &[]);
    let mut client = Client::start();
    let result = client.initialize(&root, &json!({}));
    assert_eq!(result["serverInfo"]["name"], "gql-taso-lsp");
    let announced = &result["capabilities"];
    assert_eq!(announced["positionEncoding"], "utf-16");
    assert!(announced["workspace"].get("workspaceFolders").is_none());

    let mut client = Client::start();
    let declared = json!({
        "general": {"positionEncodings": ["utf-16", "utf-8"]},
        "workspace": {"workspaceFolders": true},
    });
    let result = client.initialize(&root, &declared);
    let announced = &result["capabilities"];
    assert_eq!(announced["positionEncoding"], "utf-8");
    assert_eq!(
        announced["workspace"]["workspaceFolders"]["supported"],
        true
    );
}

#[test]
fn edits_are_applied_in_order() {
    let root = project("edits", &[("a.graphql", "")]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({}));
    client.did_open(&path, "# あ😀\ntype A { a: Int }\n");
    assert_eq!(client.diagnostics(&path), []);
    let range = |line: u32, start: u32, end: u32| {
        json!({
            "start": {"line": line, "character": start}, "end": {"line": line, "character": end},
        })
    };
    client.did_change(
        &path,
        &json!([
            {"range": range(1, 16, 17), "text": ""},
            {"range": range(0, 2, 5), "text": "b\n\n"},
        ]),
    );
    let expected = (3, "`{` が閉じていない".to_owned());
    assert_eq!(client.diagnostics(&path), [expected]);
}

#[test]
fn open_files_win_over_the_disk() {
    let root = project("open", &[("a.graphql", BROKEN)]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({}));
    assert_eq!(client.diagnostics(&path).len(), 1);
    client.did_open(&path, "type A { a: Int }");
    assert_eq!(client.diagnostics(&path).len(), 0);
    client.did_close(&path);
    assert_eq!(client.diagnostics(&path).len(), 1);
}

#[test]
fn messages_follow_the_locale() {
    let root = project("locale", &[("a.graphql", BROKEN)]);
    let path = root.join("a.graphql");
    for (locale, expected) in [
        (Some("ja-JP"), "`{` が閉じていない"),
        (Some("fr"), "Unclosed `{`"),
        (None, "Unclosed `{`"),
    ] {
        let mut client = Client::start();
        client.initialize_in(locale, &root, &json!({}));
        assert_eq!(client.diagnostics(&path)[0].1, expected);
    }
}

#[test]
fn changes_of_files_are_asked_for_when_the_client_registers_them() {
    let root = project("watch", &[("a.graphql", "")]);
    let path = root.join("a.graphql");
    let declared = json!({"workspace": {"didChangeWatchedFiles": {"dynamicRegistration": true}}});
    let mut client = Client::open(&root, &declared);
    ready(&mut client, &path);
    let registered = client.others.iter();
    let mut registered = registered.filter(|sent| sent["method"] == "client/registerCapability");
    let sent = registered.next().unwrap();
    let registration = &sent["params"]["registrations"][0];
    assert_eq!(registration["method"], "workspace/didChangeWatchedFiles");
    assert!(registered.next().is_none());

    let mut client = Client::open(&root, &json!({}));
    ready(&mut client, &path);
    assert!(client.others.is_empty(), "{:?}", client.others);
}

/// 索引が変わったときだけ、診断を尋ね直すように頼む。
#[test]
fn diagnostics_are_refreshed_when_the_index_changes() {
    let root = project("refresh", &[("a.graphql", "type A { a: Int }")]);
    let path = root.join("a.graphql");
    let declared = json!({"workspace": {"diagnostics": {"refreshSupport": true}}});
    let mut client = Client::open(&root, &declared);
    let refreshed = |client: &mut Client| {
        ready(client, &path);
        let others = std::mem::take(&mut client.others);
        for asked in &others {
            assert_eq!(asked["method"], "workspace/diagnostic/refresh");
            let answer = json!({"jsonrpc": "2.0", "id": asked["id"], "result": null});
            client.write(&answer.to_string());
        }
        others.len()
    };
    assert_eq!(refreshed(&mut client), 1);
    client.file_changed(&path, 2);
    assert_eq!(refreshed(&mut client), 0);
    write_file(&root.join("sub/b.graphql"), "type B { b: Int }");
    client.file_changed(&root.join("sub/b.graphql"), 1);
    assert_eq!(refreshed(&mut client), 1);
    // ディレクトリごと消えたとき。
    fs::remove_dir_all(root.join("sub")).unwrap();
    client.file_changed(&root.join("sub"), 3);
    assert_eq!(refreshed(&mut client), 1);
    // 見ないディレクトリ。
    write_file(&root.join("node_modules/c.graphql"), "type C { c: Int }");
    client.file_changed(&root.join("node_modules/c.graphql"), 1);
    assert_eq!(refreshed(&mut client), 0);
}

#[test]
fn indexing_is_reported_only_when_it_can_be_shown() {
    let root = project("progress", &[("a.graphql", "")]);
    let path = root.join("a.graphql");
    let declared = json!({"window": {"workDoneProgress": true}});
    let mut client = Client::open(&root, &declared);
    ready(&mut client, &path);
    let asked = client.others.remove(0);
    assert_eq!(asked["method"], "window/workDoneProgress/create");
    let answer = json!({"jsonrpc": "2.0", "id": asked["id"], "result": null});
    client.write(&answer.to_string());
    ready(&mut client, &path);
    let kinds = client.others.iter();
    let kinds: Vec<_> = kinds.map(|sent| &sent["params"]["value"]["kind"]).collect();
    assert_eq!(kinds, ["begin", "end"]);
}

#[test]
fn abandoned_requests_are_answered_once_with_an_error() {
    let root = project("cancel", &[("a.graphql", BROKEN)]);
    let document = json!({"textDocument": {"uri": uri(&root.join("a.graphql"))}});
    let mut client = Client::open(&root, &json!({}));
    for _ in 0..50 {
        let id = client.send("textDocument/diagnostic", &document);
        client.notify("$/cancelRequest", &json!({"id": id}));
        let answer = client.response(id);
        let is_answered = answer.get("result").is_some();
        assert!(is_answered || answer["error"]["code"] == -32800, "{answer}");
    }
}

#[test]
fn broken_input_does_not_stop_the_server() {
    let root = project("broken", &[("a.graphql", BROKEN)]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({}));
    client.write("{");
    client.write("{\"jsonrpc\": \"2.0\"}");
    client.notify("textDocument/didOpen", &json!({"textDocument": 1}));
    let id = client.send("textDocument/diagnostic", &json!({"textDocument": 1}));
    assert_eq!(client.response(id)["error"]["code"], -32602);
    assert_eq!(client.diagnostics(&path).len(), 1);
    // 開いていない文書の変更と、扱わない種類のファイル。
    client.did_change(&root.join("none.graphql"), &json!([{"text": "type"}]));
    let other = root.join("a.txt");
    client.did_open_as("plaintext", &other, "type");
    assert_eq!(client.diagnostics(&other), []);
    let deep = "{a".repeat(200_000);
    client.did_open(&path, &deep);
    assert!(!client.diagnostics(&path).is_empty());
    let errors = client.finish();
    assert!(errors.contains("unreadable") && errors.contains("cannot read"));
}

/// 届かない長さを知らされても、落ちずに、入力が閉じたら終わる。
#[test]
fn a_message_that_never_ends_does_not_hold_the_server() {
    let root = project("endless", &[]);
    for length in ["18446744073709551615", "9999999999999999"] {
        let mut client = Client::open(&root, &json!({}));
        write!(client.input, "Content-Length: {length}\r\n\r\n{{}}").unwrap();
        client.close_input();
        assert_eq!(client.exit_code(), Some(1), "{length}");
    }
}

/// 索引を待っていた要求には、届いた順に答える。
#[test]
fn waiting_requests_are_answered_in_order() {
    const COUNT: i64 = 200;
    let names: Vec<String> = (0..300).map(|at| format!("{at}.graphql")).collect();
    let files: Vec<_> = names.iter().map(|name| (&**name, BROKEN)).collect();
    let root = project("order", &files);
    let mut client = Client::start();
    let params = json!({"processId": null, "rootUri": uri(&root), "capabilities": {}});
    let first = client.send("initialize", &params);
    client.notify("initialized", &json!({}));
    let document = json!({"textDocument": {"uri": uri(&root.join("0.graphql"))}});
    for _ in 0..COUNT {
        client.send("textDocument/diagnostic", &document);
    }
    client.response(first);
    // 2 つのスレッドで答えるので、少しは前後する。
    let distance: i64 = (0..COUNT)
        .map(|at| (client.receive()["id"].as_i64().unwrap() - first - 1 - at).abs())
        .sum();
    assert!(distance < COUNT * 10, "{distance}");
}

#[test]
fn a_closed_input_ends_the_server() {
    let root = project("closed", &[]);
    for (shuts_down, code) in [(true, 0), (false, 1)] {
        let mut client = Client::open(&root, &json!({}));
        if shuts_down {
            client.request("shutdown", &Value::Null);
        }
        client.close_input();
        assert_eq!(client.exit_code(), Some(code));
    }
}

/// 保存していない文書と、作業フォルダーの足し引き。
#[test]
fn documents_and_folders_come_and_go() {
    let root = project(
        "folders",
        &[("a/a.graphql", BROKEN), ("b/b.graphql", BROKEN)],
    );
    let declared = json!({"workspace": {"workspaceFolders": true}});
    let mut client = Client::open(&root.join("a"), &declared);
    let unsaved = std::path::Path::new("untitled:Untitled-1");
    client.did_open(unsaved, BROKEN);
    assert_eq!(client.diagnostics(unsaved).len(), 1);
    let folder = |name: &str| json!({"uri": uri(&root.join(name)), "name": name});
    client.notify(
        "workspace/didChangeWorkspaceFolders",
        &json!({"event": {"added": [folder("b")], "removed": [folder("a")]}}),
    );
    assert_eq!(client.diagnostics(&root.join("b/b.graphql")).len(), 1);
    assert_eq!(client.diagnostics(unsaved).len(), 1);
}

const SCHEMA: &str = "type Query { user(id: ID!): User }
type User { id: ID! name: String old: Int @deprecated }
";

/// 印と関連する場所は、受け取れると宣言した相手にだけ送る。
#[test]
fn diagnostics_carry_what_the_client_declared() {
    let query = "query A { user(id: 1) { old } }\nquery A { user(id: 1) { id } }\n";
    let root = project("tags", &[("schema.graphql", SCHEMA), ("a.graphql", query)]);
    let path = root.join("a.graphql");
    let document = json!({"textDocument": {"uri": uri(&path)}});
    let own = json!({"relatedInformation": true, "tagSupport": {"valueSet": [1, 2]}});
    for (declared, is_accepted) in [
        (json!({}), false),
        (json!({"textDocument": {"diagnostic": own}}), true),
        // 3.17 の相手は、こちらに宣言する。
        (json!({"textDocument": {"publishDiagnostics": own}}), true),
    ] {
        let mut client = Client::open(&root, &declared);
        let report = client.request("textDocument/diagnostic", &document);
        let items = report["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{items:?}");
        let (deprecated, duplicate) = (&items[0], &items[1]);
        assert_eq!(deprecated["code"], "deprecated");
        assert_eq!(deprecated["severity"], 4);
        assert_eq!(duplicate["code"], "duplicate-operation");
        assert_eq!(duplicate["severity"], 1);
        if is_accepted {
            assert_eq!(deprecated["tags"], json!([2]));
            let related = &duplicate["relatedInformation"][0]["location"];
            assert_eq!(related["uri"], uri(&path));
            assert_eq!(
                related["range"]["start"],
                json!({"line": 0, "character": 6})
            );
        } else {
            assert!(deprecated.get("tags").is_none());
            assert!(duplicate.get("relatedInformation").is_none());
        }
    }
}

#[test]
fn quick_fixes_are_offered_to_clients_that_accept_them() {
    let text = "{ user(id: 1) { nam } }";
    let root = project("fixes", &[("schema.graphql", SCHEMA), ("a.graphql", text)]);
    let path = root.join("a.graphql");
    let document = json!({"uri": uri(&path)});
    let kinds = json!({"codeActionKind": {"valueSet": ["quickfix"]}});
    let declared = json!({"textDocument": {
        "codeAction": {"codeActionLiteralSupport": kinds, "isPreferredSupport": true},
    }});
    let mut client = Client::start();
    let result = client.initialize(&root, &declared);
    let announced = &result["capabilities"]["codeActionProvider"];
    assert_eq!(announced["codeActionKinds"], json!(["quickfix"]));
    let report = client.request(
        "textDocument/diagnostic",
        &json!({"textDocument": document}),
    );
    let known = &report["items"];
    let range = &known[0]["range"];
    let mut ask = |only: Value| {
        let mut context = json!({"diagnostics": known});
        if !only.is_null() {
            context["only"] = only;
        }
        client.request(
            "textDocument/codeAction",
            &json!({"textDocument": document, "range": range, "context": context}),
        )
    };
    let found = ask(Value::Null);
    let action = &found[0];
    assert_eq!(action["title"], "`name` に置き換える");
    assert_eq!(action["isPreferred"], true);
    assert_eq!(action["diagnostics"], *known);
    let edits = &action["edit"]["changes"][uri(&path)];
    assert_eq!(*edits, json!([{"range": range, "newText": "name"}]));
    assert_eq!(ask(json!(["quickfix"])), found);
    assert_eq!(ask(json!(["refactor", "quickfix.other"])), json!([]));

    let mut client = Client::start();
    let result = client.initialize(&root, &json!({}));
    let announced = &result["capabilities"];
    assert!(announced.get("codeActionProvider").is_none());
}

const SHOP: &str = "type Query { me: User }\ntype User { cart: Int }\n";
const ADMIN: &str = "type Query { me: User }\n\ntype User { role: Int }\n";

/// 設定を書き換えると、答えが変わる。
#[test]
fn changes_of_the_config_change_the_answers() {
    let root = project(
        "config",
        &[
            ("app/.graphqlrc.yml", "schema: ../shop.graphql"),
            ("app/q.graphql", "{ me { cart role } }"),
            ("shop.graphql", SHOP),
            ("admin.graphql", ADMIN),
        ],
    );
    let query = root.join("app/q.graphql");
    let config = root.join("app/.graphqlrc.yml");
    let mut client = Client::open(&root, &json!({}));
    let user = |client: &mut Client| client.defined(&query, (0, 3));
    let shop = [("shop.graphql".to_owned(), 0)];
    assert_eq!(user(&mut client), shop);
    write_file(&config, "schema: ../admin.graphql");
    client.file_changed(&config, 2);
    assert_eq!(user(&mut client), [("admin.graphql".to_owned(), 0)]);
    // 開いている文書は、割り当てが変わっても、ディスクより優先する。
    client.did_open(&root.join("shop.graphql"), &format!("\n{SHOP}"));
    write_file(&config, "schema: [../shop.graphql");
    client.file_changed(&config, 2);
    assert_eq!(user(&mut client).len(), 2);
    write_file(&config, "schema: ../shop.graphql");
    client.file_changed(&config, 2);
    assert_eq!(user(&mut client), [("shop.graphql".to_owned(), 1)]);
    let errors = client.finish();
    assert!(errors.contains("cannot read the configuration"), "{errors}");
}

/// 定義へ移動すると、JSON の中の名前が開く。
#[test]
fn definitions_are_found_in_introspection_results() {
    let ty = |name: &str, field: &str, ty: &str| {
        format!(
            r#"{{"kind": "OBJECT", "name": "{name}", "fields": [
  {{"name": "{field}", "args": [], "type": {{"kind": "OBJECT", "name": "{ty}"}}}}]}}"#
        )
    };
    let types = [ty("Query", "me", "User"), ty("User", "friend", "User")].join(",\n");
    let json = format!(
        r#"{{"data": {{"__schema": {{"queryType": {{"name": "Query"}}, "types": [
{types}]}}}}}}"#
    );
    let files = [("schema.json", &*json), ("q.graphql", "{ me { friend } }")];
    let root = project("introspection", &files);
    let mut client = Client::open(&root, &json!({}));
    let found = client.definition(&root.join("q.graphql"), (0, 8));
    let expected = json!([{
        "uri": uri(&root.join("schema.json")),
        "range": {"start": {"line": 4, "character": 12}, "end": {"line": 4, "character": 18}},
    }]);
    assert_eq!(found, expected);
    write_file(&root.join("schema.json"), "{}");
    client.file_changed(&root.join("schema.json"), 2);
    assert_eq!(
        client.definition(&root.join("q.graphql"), (0, 8)),
        json!([])
    );
}

/// 設定の指す、いつもの見張りに当たらないファイルも、知らせてもらう。
#[test]
fn files_named_by_the_config_are_watched() {
    let root = project(
        "watch_named",
        &[
            ("shop.graphql", SHOP),
            ("app/q.graphql", "{ me }"),
            ("app/codegen.ts", "export default { generates: {} }"),
        ],
    );
    let (query, config) = (root.join("app/q.graphql"), root.join("app/.graphqlrc"));
    let watching = |supports: bool| {
        json!({"workspace": {"didChangeWatchedFiles": {
            "dynamicRegistration": true, "relativePatternSupport": supports,
        }}})
    };
    let mut client = Client::open(&root.join("app"), &watching(true));
    // 設定のない索引ができてから書く。索引作りの途中に書くと、初めから設定を読むことがある。
    ready(&mut client, &query);
    let started = std::mem::take(&mut client.others);
    assert_eq!(started.len(), 1);
    let mut change = |schema: &str| {
        write_file(&config, &format!("schema: {schema}"));
        client.file_changed(&config, 2);
        ready(&mut client, &query);
        let sent = std::mem::take(&mut client.others);
        let sent = sent.iter().map(|sent| {
            let params = &sent["params"];
            let options = &params["registrations"][0]["registerOptions"];
            let id = &params["registrations"][0]["id"];
            let removed = &params["unregisterations"][0]["id"];
            json!([
                id,
                removed,
                options["watchers"][0]["globPattern"]["baseUri"]
            ])
        });
        sent.collect::<Vec<_>>()
    };
    let id = |times: u32| json!(format!("gql-taso-lsp/watching-named/{times}"));
    let outside = uri(&root);
    assert_eq!(change("../shop.graphql"), [json!([id(1), null, outside])]);
    assert!(change("../shop.graphql # x").is_empty());
    let modules = uri(&root.join("app/node_modules/a"));
    let expected = [json!([null, id(1), null]), json!([id(2), null, modules])];
    assert_eq!(change("node_modules/a/*.graphql"), expected);
    assert_eq!(change("a.graphql"), [json!([null, id(2), null])]);
    let errors = client.finish();
    assert!(errors.contains("only JSON and YAML"), "{errors}");

    write_file(&config, "schema: ../shop.graphql");
    let mut client = Client::open(&root.join("app"), &watching(false));
    ready(&mut client, &query);
    assert_eq!(client.others.len(), 1);
}

/// 埋め込んだクエリも、設定の指すスキーマで答える。設定が指すものは、`node_modules` の中でも追う。
#[test]
fn embedded_documents_follow_the_config() {
    let source = "const me = gql`{ me { id } }`;\n";
    let schema = "type Query { me: User }\ntype User { id: ID }\n";
    let root = project(
        "config_embedded",
        &[
            ("other.graphql", ADMIN),
            (
                "app/.graphqlrc.yml",
                "schema: src/**/*.ts\ndocuments: src/**/*.tsx",
            ),
            (
                "app/src/schema.ts",
                &format!("export const typeDefs = gql`\n{schema}`;\n"),
            ),
            ("app/src/Me.tsx", source),
        ],
    );
    let query = root.join("app/src/Me.tsx");
    let mut client = Client::open(&root, &json!({}));
    let field = source.find("me {").unwrap();
    let found = [("schema.ts".to_owned(), 1)];
    assert_eq!(client.defined(&query, (0, field)), found);
    client.did_open_as("typescriptreact", &query, source);
    assert_eq!(client.defined(&query, (0, field)), found);

    let named = root.join("app/node_modules/api/schema.graphql");
    write_file(&named, schema);
    let config = root.join("app/.graphqlrc.yml");
    write_file(
        &config,
        "schema: node_modules/api/schema.graphql\ndocuments: src/**/*.tsx",
    );
    client.file_changed(&config, 2);
    assert_eq!(
        client.defined(&query, (0, field)),
        [("schema.graphql".to_owned(), 0)]
    );
    write_file(&named, &format!("\n{schema}"));
    client.file_changed(&named, 2);
    assert_eq!(
        client.defined(&query, (0, field)),
        [("schema.graphql".to_owned(), 1)]
    );
    client.finish();
}

/// 絵文字の片側だけを消した途中などで、JavaScript のエディターは、対のないサロゲートを送る。
#[test]
fn unpaired_surrogates_do_not_lose_an_edit() {
    let root = project("surrogates", &[]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({}));
    client.did_open(&path, "# 😀\ntype A { a: Int }\n");
    let uri = uri(&path);
    client.write(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{uri}","version":2}},"contentChanges":[{{"range":{{"start":{{"line":0,"character":2}},"end":{{"line":0,"character":4}}}},"text":"\ud83d"}},{{"range":{{"start":{{"line":0,"character":3}},"end":{{"line":1,"character":0}}}},"text":" "}}]}}}}"#
    ));
    let symbols = client.request(
        "textDocument/documentSymbol",
        &json!({"textDocument": {"uri": uri}}),
    );
    assert_eq!(symbols, json!([]));
}

/// 対のないサロゲートを含む `didChange`。`changes` は、始まりと終わりの列と、JSON の文字列の中身。
fn change_first_line(client: &mut Client, path: &std::path::Path, changes: &[(u32, u32, &str)]) {
    let changes: Vec<_> = changes
        .iter()
        .map(|(start, end, text)| {
            format!(
                r#"{{"range":{{"start":{{"line":0,"character":{start}}},"end":{{"line":0,"character":{end}}}}},"text":"{text}"}}"#
            )
        })
        .collect();
    client.write(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{}","version":2}},"contentChanges":[{}]}}}}"#,
        uri(path),
        changes.join(",")
    ));
}

/// 絵文字の片側だけを差し替える編集は、1 度に届いても、分かれて届いても、別の絵文字になる。
#[test]
fn halves_of_surrogate_pairs_are_joined() {
    let root = project("halves", &[]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({}));
    // 絵文字は、列 19 と 20。
    client.did_open(&path, "type A{a(x:String=\"😀\"):Int}");
    assert!(client.hover(&path, (0, 7)).contains('😀'));

    change_first_line(&mut client, &path, &[(20, 21, r"\ude01")]);
    assert!(client.hover(&path, (0, 7)).contains('😁'));

    change_first_line(&mut client, &path, &[(20, 21, "")]);
    assert!(client.hover(&path, (0, 7)).contains("\"\u{fffd}\""));
    // 見た目が同じでも、残っている片側は別のもの。
    change_first_line(&mut client, &path, &[(19, 20, r"\ud83c")]);
    assert!(client.hover(&path, (0, 7)).contains("\"\u{fffd}\""));
    change_first_line(&mut client, &path, &[(20, 20, r"\udf00")]);
    assert!(client.hover(&path, (0, 7)).contains('🌀'));
    client.finish();
}

/// 片側だけの文字は、書き写さない編集なら妨げない。写すと、相手の文書を壊す。
#[test]
fn formatting_does_not_write_half_a_character() {
    let root = project("half-formatting", &[]);
    let path = root.join("a.graphql");
    let mut client = Client::open(&root, &json!({}));
    let asked = json!({
        "textDocument": {"uri": uri(&path)},
        "options": {"tabSize": 2, "insertSpaces": true},
    });
    let format = |client: &mut Client| {
        let edits = client.request("textDocument/formatting", &asked);
        edits.as_array().map(|edits| {
            let texts = edits.iter().map(|edit| edit["newText"].as_str().unwrap());
            texts.collect::<String>()
        })
    };
    // 絵文字は、列 19 と 20。まわりの空白だけが変わる。
    client.did_open(&path, "type A{a(x:String=\"😀\"):Int}");
    change_first_line(&mut client, &path, &[(20, 21, "")]);
    let written = format(&mut client).unwrap();
    assert!(!written.is_empty() && !written.contains('\u{fffd}'));

    // 1 行のブロック文字列は、行を分けて書き直す。絵文字は、列 3 と 4。
    let description = r#""""😀"""type A{a:Int}"#;
    client.did_open(&path, description);
    let whole = format(&mut client).unwrap();
    assert!(whole.contains('😀'), "{whole}");
    change_first_line(&mut client, &path, &[(4, 5, "")]);
    assert_eq!(format(&mut client), None);

    // ほかの文書の片側は、この文書の本物の `U+FFFD` を妨げない。
    let other = root.join("b.graphql");
    client.did_open(&other, "# 😀");
    change_first_line(&mut client, &other, &[(3, 4, "")]);
    client.did_open(&path, &description.replace('😀', "\u{fffd}"));
    assert!(format(&mut client).unwrap().contains('\u{fffd}'));
    client.finish();
}

/// interface のフィールドは、既定の値ごと書き写す。別の文書の片側も、写さない。
#[test]
fn declarations_with_half_a_character_are_not_copied() {
    let root = project("half-declarations", &[]);
    let (interface, path) = (root.join("i.graphql"), root.join("a.graphql"));
    let literals = json!({"codeActionKind": {"valueSet": ["quickfix"]}});
    let capabilities =
        json!({"textDocument": {"codeAction": {"codeActionLiteralSupport": literals}}});
    let mut client = Client::open(&root, &capabilities);
    // 絵文字は、列 29 と 30。
    client.did_open(
        &interface,
        "interface I { a(x: String = \"😀\"): Int c: Int }",
    );
    client.did_open(
        &path,
        "type A implements I { b: Int }\ntype B implements I {  b: Int }\ntype Query { a: A }",
    );
    let copied = |client: &mut Client| {
        let completed = client.request("textDocument/completion", &at(&path, 1, 22));
        let items = completed["items"].as_array().unwrap().iter();
        let items = items.map(|item| item["textEdit"]["newText"].as_str().unwrap().to_owned());
        let range =
            json!({"start": {"line": 0, "character": 18}, "end": {"line": 0, "character": 19}});
        let actions = client.request(
            "textDocument/codeAction",
            &json!({
                "textDocument": {"uri": uri(&path)},
                "range": range,
                "context": {"diagnostics": []},
            }),
        );
        (items.collect::<Vec<_>>(), actions.to_string())
    };
    let (items, actions) = copied(&mut client);
    assert_eq!(items, ["a(x: String = \"😀\"): Int", "c: Int"]);
    assert!(actions.contains('😀'), "{actions}");

    change_first_line(&mut client, &interface, &[(30, 31, "")]);
    let (items, actions) = copied(&mut client);
    assert_eq!(items, ["c: Int"]);
    assert_eq!(actions, "[]");

    change_first_line(&mut client, &interface, &[(30, 30, r"\ude01")]);
    let (items, actions) = copied(&mut client);
    assert_eq!(items, ["a(x: String = \"😁\"): Int", "c: Int"]);
    assert!(actions.contains('😁'), "{actions}");
    client.finish();
}

/// 長さの読めないメッセージに本文が付いていても、その後ろを読む。
#[test]
fn messages_after_a_body_of_unknown_length_are_read() {
    let root = project("unknown-length", &[("a.graphql", BROKEN)]);
    let mut client = Client::open(&root, &json!({}));
    write!(
        client.input,
        "Content-Length: a\r\n\r\n{{\"method\":\"b\"}}"
    )
    .unwrap();
    assert_eq!(client.diagnostics(&root.join("a.graphql")).len(), 1);
    assert!(client.finish().contains("unreadable"));
}

/// 届いている、設定の要求の番号。なければ、届くまで待つ。
fn asked_for_settings(client: &mut Client) -> Value {
    let is_asked = |sent: &Value| sent["method"] == "workspace/configuration";
    loop {
        if let Some(at) = client.others.iter().position(is_asked) {
            let sent = client.others.remove(at);
            let expected = json!({"items": [{"section": "gql-taso-lsp"}]});
            assert_eq!(sent["params"], expected);
            return sent["id"].clone();
        }
        let sent = client.receive();
        client.others.push(sent);
    }
}

fn answer_settings(client: &mut Client, id: &Value, schemas: &[&std::path::Path]) {
    let result = json!([{ "schemas": schemas }]);
    let answer = json!({"jsonrpc": "2.0", "id": id, "result": result});
    client.write(&answer.to_string());
}

/// 作業フォルダーの外のスキーマを、相手の設定から使う。
#[test]
fn schemas_are_given_by_the_settings() {
    let root = project(
        "settings",
        &[
            ("files/shop.graphql", SHOP),
            ("files/admin.graphql", ADMIN),
            ("app/q.graphql", "{ me { role } }"),
        ],
    );
    let (shop, admin) = (
        root.join("files/shop.graphql"),
        root.join("files/admin.graphql"),
    );
    let query = root.join("app/q.graphql");
    let declared = json!({"workspace": {
        "configuration": true,
        "didChangeConfiguration": {"dynamicRegistration": true},
        "didChangeWatchedFiles": {"dynamicRegistration": true, "relativePatternSupport": true},
    }});
    let mut client = Client::open(&root.join("app"), &declared);
    let document = json!({"textDocument": {"uri": uri(&query)}});
    // 設定より先に尋ねても、設定のスキーマで答える。
    let early = client.send("textDocument/diagnostic", &document);
    let id = asked_for_settings(&mut client);
    answer_settings(&mut client, &id, &[&shop]);
    let report = client.response(early);
    let items = report["result"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{report}");
    assert!(items[0]["message"].as_str().unwrap().contains("role"));
    assert_eq!(
        client.defined(&query, (0, 3)),
        [("shop.graphql".to_owned(), 0)]
    );
    let registered = client.others.iter();
    let registered = registered.map(|sent| &sent["params"]["registrations"][0]);
    let registered: Vec<_> = registered.collect();
    let is_for = |method: &str| registered.iter().any(|one| one["method"] == method);
    assert!(is_for("workspace/didChangeConfiguration"));
    let watchers = registered
        .iter()
        .filter_map(|one| one["registerOptions"]["watchers"][0]["globPattern"]["baseUri"].as_str());
    assert_eq!(watchers.collect::<Vec<_>>(), [uri(&root.join("files"))]);

    // ディスクで変われば読み直す。
    write_file(&shop, &format!("{SHOP}extend type User {{ role: Int }}"));
    client.file_changed(&shop, 2);
    assert_eq!(client.diagnostics(&query), []);

    // 続けて変われば、最後に尋ねたものの答えを使う。
    let change = json!({"settings": null});
    client.notify("workspace/didChangeConfiguration", &change);
    let old = asked_for_settings(&mut client);
    client.notify("workspace/didChangeConfiguration", &change);
    let new = asked_for_settings(&mut client);
    answer_settings(&mut client, &old, &[]);
    answer_settings(&mut client, &new, &[&admin]);
    assert_eq!(
        client.defined(&query, (0, 3)),
        [("admin.graphql".to_owned(), 0)]
    );

    // 断られたら、前のまま。
    client.notify("workspace/didChangeConfiguration", &change);
    let id = asked_for_settings(&mut client);
    let refused = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "no"}});
    client.write(&refused.to_string());
    assert_eq!(
        client.defined(&query, (0, 3)),
        [("admin.graphql".to_owned(), 0)]
    );

    client.notify("workspace/didChangeConfiguration", &change);
    let id = asked_for_settings(&mut client);
    let nothing = json!({"jsonrpc": "2.0", "id": id, "result": [null]});
    client.write(&nothing.to_string());
    assert_eq!(client.definition(&query, (0, 3)), json!([]));
    assert!(client.finish().contains("cannot get the settings: no"));
}

/// 尋ねられない相手には、変更を知らされても尋ねない。
#[test]
fn settings_are_asked_for_only_when_the_client_answers() {
    let root = project("no_settings", &[("a.graphql", BROKEN)]);
    let mut client = Client::open(&root, &json!({}));
    client.notify("workspace/didChangeConfiguration", &json!({"settings": {}}));
    ready(&mut client, &root.join("a.graphql"));
    assert!(client.others.is_empty(), "{:?}", client.others);
}

/// 設定を答えない相手にも答え、後から届いた設定も使う。
#[test]
fn settings_that_come_late_do_not_stop_the_answers() {
    let root = project(
        "late_settings",
        &[("files/shop.graphql", SHOP), ("app/q.graphql", "{ me }")],
    );
    let query = root.join("app/q.graphql");
    let declared = json!({"workspace": {"configuration": true}});
    let mut client = Client::open(&root.join("app"), &declared);
    assert_eq!(client.definition(&query, (0, 3)), json!([]));
    let id = asked_for_settings(&mut client);
    answer_settings(&mut client, &id, &[&root.join("files/shop.graphql")]);
    let found = [("shop.graphql".to_owned(), 0)];
    assert_eq!(client.defined(&query, (0, 3)), found);
    assert!(client.finish().contains("has not answered"));
}
