//! 埋め込んだ GraphQL での、各機能。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use client::{Client, place, project, uri};
use gql_taso_lsp::embedded::Host;
use gql_taso_lsp::folding::folds;
use gql_taso_lsp::formatting::{Options, Unformatted, apply, format};
use gql_taso_lsp::selection::ranges;
use gql_taso_lsp::syntax::{Language, Tree};
use gql_taso_lsp::text::TextRange;
use serde_json::{Value, json};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;

const SCHEMA: &str = include_str!("fixtures/typescript/schema.graphql");

/// 見本のファイル。
const FILES: [(&str, &str); 6] = [
    (
        "src/UserCard.tsx",
        include_str!("fixtures/typescript/src/UserCard.tsx"),
    ),
    (
        "src/client.ts",
        include_str!("fixtures/typescript/src/client.ts"),
    ),
    (
        "src/fragments.ts",
        include_str!("fixtures/typescript/src/fragments.ts"),
    ),
    (
        "src/typeDefs.js",
        include_str!("fixtures/typescript/src/typeDefs.js"),
    ),
    (
        "src/PostList.vue",
        include_str!("fixtures/typescript/src/PostList.vue"),
    ),
    ("src/nested.ts", NESTED),
];

/// 書きかけ、`${…}` の中の文書、同じ行に並ぶ文書、GraphQL の外の同じ名前。
const NESTED: &str = r#"// user name UserFields 😀
const name = "user";
const a = gql`query Nested($id: ID!) { user(id: $id) { ${on(gql`
  fragment Inner on User { id name }
`)} name ${F} ...Inner } ${F} } # name`, b = gql`{ user(id: 1) { na } }`;
const c = gql`{ posts(first: ${name}, after: "é") { nodes { title ${gql`{ user(id: "1") { name } }`} } } }`;
const d = gql`query { user( ${F}`, e = gql``, f = gql` `, g = gql`${F}`;
const h = gql`
  # name
  # user
  type Extra { user${name}: User posts: [${name}] "name" name(status: Status = DRAFT): String }
  union Any = User | ${name}
`; user({ id, name });
"#;

const POSITIONED: [&str; 12] = [
    "definition",
    "typeDefinition",
    "implementation",
    "hover",
    "completion",
    "signatureHelp",
    "documentHighlight",
    "references",
    "prepareRename",
    "rename",
    "selectionRange",
    "rangeFormatting",
];

fn capabilities() -> Value {
    json!({
        "general": {"positionEncodings": ["utf-8"]},
        "workspace": {"workspaceEdit": {"documentChanges": true}},
        "textDocument": {
            "rename": {"prepareSupport": true},
            "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
            "completion": {"completionItem": {"snippetSupport": true}},
            "semanticTokens": {
                "requests": {"full": true, "range": true},
                "formats": ["relative"],
                "tokenTypes": [
                    "type", "interface", "enum", "enumMember", "property", "parameter",
                    "variable", "function", "decorator",
                ],
                "tokenModifiers": [],
            },
        },
    })
}

fn embedded(name: &str, source: &str) -> Tree {
    Tree::parse(source, Language::of(Path::new(name)).unwrap())
}

/// ファイル 1 つの、位置とバイトの対応。
struct Document {
    tree: Tree,
    lines: Vec<usize>,
}

impl Document {
    fn new(name: &str, source: &str) -> Self {
        let breaks = source.match_indices('\n').map(|(at, _)| at + 1);
        Self {
            tree: embedded(name, source),
            lines: [0].into_iter().chain(breaks).collect(),
        }
    }

    fn position(&self, offset: usize) -> Value {
        let line = self.lines.partition_point(|start| *start <= offset) - 1;
        json!({"line": line, "character": offset - self.lines[line]})
    }

    fn offset(&self, line: &Value, character: &Value) -> usize {
        let line = usize::try_from(line.as_u64().unwrap()).unwrap();
        self.lines[line] + usize::try_from(character.as_u64().unwrap()).unwrap()
    }

    fn range(&self, range: &Value) -> TextRange {
        let offset = |end: &str| self.offset(&range[end]["line"], &range[end]["character"]);
        TextRange::new(offset("start") as u32, offset("end") as u32)
    }

    /// `range` が 1 つの文書の中にあるか。`is_edit` なら、`${…}` にもかからないか。
    fn holds(&self, range: TextRange, is_edit: bool) -> bool {
        self.tree.sections.iter().any(|section| {
            let mut holes = section.holes.iter();
            section.range.contains_range(range)
                && holes.all(|hole| {
                    let is_apart = range.end <= hole.start || hole.end <= range.start;
                    is_apart || (!is_edit && range.contains_range(*hole))
                })
        })
    }
}

/// 答えの中の範囲。URI と、編集か。
fn collect(value: &Value, uri: &str, found: &mut Vec<(String, Value, bool)>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect(item, uri, found)),
        Value::Object(fields) => {
            let own = fields.get("uri").or_else(|| fields.get("targetUri"));
            let own = own.or_else(|| fields.get("textDocument").map(|it| &it["uri"]));
            let uri = own.and_then(Value::as_str).unwrap_or(uri);
            for (name, value) in fields {
                if value.get("start").is_some() && value.get("end").is_some() {
                    let is_edit = fields.contains_key("newText");
                    found.push((uri.to_owned(), value.clone(), is_edit));
                } else {
                    collect(value, uri, found);
                }
                assert_ne!(name, "changes", "documentChanges で返す");
            }
        }
        _ => {}
    }
}

struct Everywhere {
    documents: HashMap<String, Document>,
    /// 範囲を答えた回数。
    answered: Mutex<HashMap<&'static str, usize>>,
}

impl Everywhere {
    /// 答えの範囲が、文書の外に出ないか。`renamed` があれば、変えるのはその名前だけか。
    fn check(&self, method: &'static str, uri: &str, answer: &Value, renamed: Option<&str>) {
        let mut found = Vec::new();
        collect(answer, uri, &mut found);
        *self.answered.lock().unwrap().entry(method).or_default() += found.len();
        for (uri, range, is_edit) in found {
            let document = &self.documents[&uri];
            let range = document.range(&range);
            let shown = range.of(&document.tree.source);
            assert!(document.holds(range, is_edit), "{method}: {uri}: {shown:?}");
            if let Some(name) = renamed {
                assert_eq!(shown, name, "{method}: {uri}");
            }
        }
    }

    /// 位置によらない機能と、文書ごとの整形。
    fn ask_whole(&self, client: &mut Client, uri: &str, options: &Value) {
        let document = &self.documents[uri];
        for method in [
            "documentSymbol",
            "foldingRange",
            "semanticTokens/full",
            "formatting",
        ] {
            let mut params = json!({"textDocument": {"uri": uri}});
            if method == "formatting" {
                params["options"] = options.clone();
            }
            let answer = client.request(&format!("textDocument/{method}"), &params);
            match method {
                "formatting" => assert_eq!(answer, Value::Null, "{uri}"),
                "documentSymbol" => self.check(method, uri, &answer, None),
                "foldingRange" => {
                    for fold in answer.as_array().unwrap() {
                        let start = document.offset(&fold["startLine"], &fold["startCharacter"]);
                        let end = document.offset(&fold["endLine"], &fold["endCharacter"]);
                        let range = TextRange::new(start as u32, end as u32);
                        assert!(document.holds(range, false), "{uri}: {fold}");
                    }
                }
                _ => {
                    let (mut line, mut column) = (0, 0);
                    for token in answer["data"].as_array().unwrap().chunks(5) {
                        let [lines, columns, length] =
                            [0, 1, 2].map(|at| token[at].as_u64().unwrap());
                        column = if lines == 0 { column } else { 0 } + columns;
                        line += lines;
                        let start = document.offset(&json!(line), &json!(column));
                        let range = TextRange::at(start, usize::try_from(length).unwrap());
                        assert!(document.holds(range, true), "{uri}: {token:?}");
                    }
                }
            }
        }

        for section in &document.tree.sections {
            let ends = [section.range.start, section.range.end];
            let [start, end] = ends.map(|end| document.position(end as usize));
            let params = json!({
                "textDocument": {"uri": uri},
                "range": {"start": start, "end": end},
                "options": options,
            });
            let answer = client.request("textDocument/rangeFormatting", &params);
            self.check("rangeFormatting", uri, &answer, None);
        }
    }

    /// 位置を尋ねる機能を、すべての位置で。
    fn ask_everywhere(&self, client: &mut Client, uri: &str, options: &Value) {
        let document = &self.documents[uri];
        let text = &*document.tree.source;
        let offsets = text.char_indices().map(|(at, _)| at).chain([text.len()]);
        for offset in offsets {
            let position = document.position(offset);
            let is_outside = document.tree.section_at(offset as u32).is_none();
            let mut placeholder = None;
            for method in POSITIONED {
                let mut params = json!({"textDocument": {"uri": uri}});
                match method {
                    "selectionRange" => params["positions"] = json!([position]),
                    "rangeFormatting" => {
                        params["range"] = json!({"start": position, "end": position});
                        params["options"] = options.clone();
                    }
                    _ => params["position"] = position.clone(),
                }
                match method {
                    "references" => params["context"] = json!({"includeDeclaration": true}),
                    "rename" => params["newName"] = json!("renamed_by_test"),
                    _ => {}
                }
                let id = client.send(&format!("textDocument/{method}"), &params);
                let response = client.response(id);
                let answer = &response["result"];
                let at = format!("{method}: {uri}: {position}: {response}");
                if is_outside {
                    assert!(response.get("error").is_none() && answer.is_null(), "{at}");
                    continue;
                }
                if response.get("error").is_some() {
                    assert!(matches!(method, "rename" | "prepareRename"), "{at}");
                    continue;
                }
                if method == "prepareRename" {
                    placeholder = answer["placeholder"].as_str().map(str::to_owned);
                }
                let renamed = placeholder.as_deref().filter(|_| method == "rename");
                self.check(method, uri, answer, renamed);
            }
        }
    }
}

/// すべての機能を、見本のすべての位置で尋ねる。GraphQL の外では何も答えず、答えの範囲は文書の外に出ない。
#[test]
fn every_answer_stays_in_the_documents() {
    let files = [&[("schema.graphql", SCHEMA)], &FILES[..]].concat();
    let root = project("embedded_everywhere", &files);
    let documents = files.iter();
    let documents =
        documents.map(|(name, text)| (uri(&root.join(name)), Document::new(name, text)));
    let everywhere = Everywhere {
        documents: documents.collect(),
        answered: Mutex::default(),
    };
    // 尋ねる数が多いので、ファイルごとに別のサーバーで並行させる。
    std::thread::scope(|scope| {
        for (name, text) in FILES {
            let (everywhere, path) = (&everywhere, root.join(name));
            scope.spawn(move || {
                let mut client =
                    Client::open(path.parent().unwrap().parent().unwrap(), &capabilities());
                let language = path.extension().unwrap().to_str().unwrap();
                client.did_open_as(language, &path, text);
                let options = json!({"tabSize": 2, "insertSpaces": true});
                everywhere.ask_whole(&mut client, &uri(&path), &options);
                everywhere.ask_everywhere(&mut client, &uri(&path), &options);
            });
        }
    });
    let found =
        Client::open(&root, &capabilities()).request("workspace/symbol", &json!({"query": ""}));
    everywhere.check("symbol", "", &found, None);
    let answered = everywhere.answered.into_inner().unwrap();
    for method in POSITIONED.into_iter().chain(["documentSymbol", "symbol"]) {
        // 引数の案内に、範囲はない。`implementation` の答えになる interface は、見本にない。
        if !matches!(method, "signatureHelp" | "implementation") {
            assert!(answered[method] > 0, "{method} が何も答えない");
        }
    }
}

fn edited(
    client: &mut Client,
    root: &Path,
    asked: (&Path, usize, usize),
    new: &str,
) -> Vec<String> {
    let mut params = client::at(asked.0, asked.1, asked.2);
    params["newName"] = json!(new);
    let answer = client.request("textDocument/rename", &params);
    let mut texts = Vec::new();
    for change in answer["documentChanges"].as_array().unwrap() {
        let uri_of = change["textDocument"]["uri"].as_str().unwrap();
        let files = ["s.graphql", "q.graphql", "f.ts", "a.vue"];
        let name = files
            .into_iter()
            .find(|name| uri(&root.join(name)) == uri_of);
        let name = name.unwrap();
        let text = std::fs::read_to_string(root.join(name)).unwrap();
        let document = Document::new(name, &text);
        let edits = change["edits"].as_array().unwrap().iter();
        let mut edits: Vec<_> = edits
            .map(|edit| gql_taso_lsp::formatting::Edit {
                range: document.range(&edit["range"]),
                text: edit["newText"].as_str().unwrap().to_owned(),
            })
            .collect();
        edits.sort_by_key(|edit| edit.range.start);
        texts.push(format!("{name}: {}", apply(&text, &edits)));
    }
    texts.sort();
    texts
}

/// 改名は、`.graphql` と、開いていない `.ts` と `.vue` にまたがり、GraphQL の外の同じ名前は変えない。
#[test]
fn renames_across_hosts() {
    let ts = "// 😀 name F\nexport const F = gql`fragment F on User { name ${name} }`;\n";
    let vue = "<template>{{ name }} F</template>\n<script>\ngql(`{ user { ...F name } } ${F}`)\n</script>\n";
    let schema = "type Query { user: User }\ntype User { name: Int }\n";
    let query = "{ user { ...F n: name } }\n";
    let root = project(
        "embedded_rename",
        &[
            ("s.graphql", schema),
            ("q.graphql", query),
            ("f.ts", ts),
            ("a.vue", vue),
        ],
    );
    let mut client = Client::open(&root, &capabilities());
    let (line, column) = place(ts, "F on");
    let from_fragment = edited(&mut client, &root, (&root.join("f.ts"), line, column), "G");
    assert_eq!(
        from_fragment,
        [
            format!("a.vue: {}", vue.replace("...F", "...G")),
            format!("f.ts: {}", ts.replace("fragment F", "fragment G")),
            format!("q.graphql: {}", query.replace("...F", "...G")),
        ]
    );
    let from_schema = edited(
        &mut client,
        &root,
        (&root.join("s.graphql"), 1, 12),
        "label",
    );
    assert_eq!(
        from_schema,
        [
            format!("a.vue: {}", vue.replace("...F name", "...F label")),
            format!("f.ts: {}", ts.replace("{ name $", "{ label $")),
            format!("q.graphql: {}", query.replace("n: name", "n: label")),
            format!("s.graphql: {}", schema.replace("name", "label")),
        ]
    );
}

#[test]
fn completes_in_templates() {
    let text =
        "const q = gql`\n  query A { user { ${gql`{ user { a } }`} na } }\n  ${G}\n`; user();\n";
    let schema = "type Query { user: User }\ntype User { name: Int }";
    let root = project(
        "embedded_completion",
        &[("s.graphql", schema), ("a.tsx", text)],
    );
    let mut client = Client::open(&root, &capabilities());
    let path = root.join("a.tsx");
    client.did_open_as("typescriptreact", &path, text);
    let mut ask = |(line, column): (usize, usize)| {
        let answer = client.request("textDocument/completion", &client::at(&path, line, column));
        let items = answer["items"].as_array().cloned();
        let items = items.unwrap_or_default().into_iter();
        let labels = items.map(|item| item["label"].as_str().unwrap().to_owned());
        labels.collect::<Vec<_>>()
    };
    // `${…}` の後ろでも、中の文書でも、それぞれの型のフィールドが出る。
    let (line, column) = place(text, "na }");
    assert_eq!(ask((line, column + 2)), ["name", "__typename"]);
    let (line, column) = place(text, "a } }`");
    assert_eq!(ask((line, column + 1)), ["name", "__typename"]);
    let (line, column) = place(text, "user()");
    assert!(ask((line, column + 2)).is_empty());
}

#[test]
fn ranges_grow_up_to_the_document() {
    let source = "f(gql`{ a ${gql`{ b }`} c }`, 1)";
    let tree = embedded("a.ts", source);
    let shown = |needle: &str| {
        let offset = source.find(needle).unwrap() as u32;
        let found = ranges(&tree, &[offset]).remove(0).into_iter();
        found.map(|range| range.of(source)).collect::<Vec<_>>()
    };
    assert_eq!(shown("b }"), ["b", "{ b }"]);
    let outer = "{ a ${gql`{ b }`} c }";
    assert_eq!(shown("c }"), ["c", &outer[2..outer.len() - 2], outer]);
    assert!(shown("f(").is_empty());
    assert!(shown("gql`{ b").is_empty());
}

#[test]
fn a_hole_does_not_close_a_group() {
    let tree = embedded("a.ts", "gql`{\n  a {\n    b\n  ${F}`");
    assert_eq!(folds(&tree), []);
}

const SPACES: Options = Options {
    tab_width: 2,
    uses_tabs: false,
};

/// 1 つ目の文書の整形。整形しなければ `None`。
fn formatted(source: &str, options: Options) -> Option<String> {
    let tree = Tree::parse(source, Language::Embedded(Host::ScriptWithJsx));
    let whole = format(&tree, None, options);
    assert_eq!(whole, Err(Unformatted::Unsure), "全体は整形しない");
    let edits = format(&tree, Some(tree.sections[0].range), options).ok()?;
    let output = apply(source, &edits);
    let again = Tree::parse(&*output, Language::Embedded(Host::ScriptWithJsx));
    let twice = format(&again, Some(again.sections[0].range), options);
    assert_eq!(twice, Ok(Vec::new()), "2 度目で変わる:\n{output}");
    Some(output)
}

/// 期待は、Prettier 3.10.3 の結果。
#[test]
fn documents_are_indented_like_prettier() {
    let check = |source: &str, expected: &str| {
        assert_eq!(
            formatted(source, SPACES).as_deref(),
            Some(expected),
            "{source}"
        );
    };
    check(
        "const a = gql`{a,b}`;\n",
        "const a = gql`\n  {\n    a\n    b\n  }\n`;\n",
    );
    check(
        "f(\n  1,\n  /* GraphQL */ `query  Q{a}\n\n\n# c\nfragment F on A{b}`,\n);",
        "f(\n  1,\n  /* GraphQL */ `\n    query Q {\n      a\n    }\n\n    # c\n    fragment F on A {\n      b\n    }\n  `,\n);",
    );
    // `"""` の中も字下げし、空の行に空白を残さない。
    check(
        "const a = {\n  b: graphql(`\"\"\"x\n\n  y\"\"\"type A{b:Int}`),\n};",
        "const a = {\n  b: graphql(`\n    \"\"\"\n    x\n\n    y\n    \"\"\"\n    type A {\n      b: Int\n    }\n  `),\n};",
    );
    check("gql`{a}`;\r\n", "gql`\r\n  {\r\n    a\r\n  }\r\n`;\r\n");
    let tabs = Options {
        tab_width: 4,
        uses_tabs: true,
    };
    let output = formatted("{\n\tgql`{a}`;\n}", tabs);
    assert_eq!(output.unwrap(), "{\n\tgql`\n\t\t{\n\t\t\ta\n\t\t}\n\t`;\n}");
}

/// 幅は、字下げも含めて 80 まで。
#[test]
fn widths_include_the_indentation() {
    for (length, is_broken) in [(63, false), (64, true)] {
        let query = format!("query Q($a: {}) {{\n    a\n  }}", "A".repeat(length));
        let output = formatted(&format!("gql`{query}`"), SPACES).unwrap();
        assert_eq!(output.contains("(\n"), is_broken, "{output}");
    }
}

/// Prettier が整形しないか、同じ形にできないもの。
#[test]
fn unsure_documents_are_left_alone() {
    for source in [
        "gql(`{a}`)",
        "gql(\"{a}\")",
        "`#graphql\n{a}`",
        "gql.name`{a}`",
        "apollo.gql`{a}`",
        "a.graphql(/* c */ gql.x`{a}`)",
        "gql`{a ${F}}`",
        "gql`{a} ${F}`",
        "gql`\"\\`\" type A{a:Int}`",
        "gql`{a`",
        "gql`# a`",
        "gql` `",
        "a\n  ? gql`{a}`\n  : 1",
    ] {
        assert_eq!(formatted(source, SPACES), None, "{source}");
    }
    let nested = embedded("a.ts", "gql`{a} ${gql`{b}`}`");
    assert_eq!(
        format(&nested, Some(nested.sections[1].range), SPACES),
        Err(Unformatted::Unsure)
    );
}

#[test]
fn only_the_asked_document_is_formatted() {
    let source = "const a = gql`{a}`;\nconst b = gql`{b}`;\n";
    let tree = embedded("a.ts", source);
    let second = tree.sections[1].range;
    let output = apply(source, &format(&tree, Some(second), SPACES).unwrap());
    assert_eq!(
        output,
        "const a = gql`{a}`;\nconst b = gql`\n  {\n    b\n  }\n`;\n"
    );
    // 文書の外にかかれば、TypeScript の整形に任せる。
    for (start, end) in [
        (second.start - 1, second.end),
        (second.start, second.end + 1),
    ] {
        assert_eq!(
            format(&tree, Some(TextRange::new(start, end)), SPACES),
            Err(Unformatted::Unsure)
        );
    }
    let both = tree.sections[0].range.cover(second);
    assert_eq!(format(&tree, Some(both), SPACES), Err(Unformatted::Unsure));
}

#[test]
fn ranges_are_formatted_over_lsp() {
    let text = "const a = 1;\nconst b = gql`{b}`;\n";
    let root: PathBuf = project("embedded_format", &[("a.ts", text)]);
    let mut client = Client::open(&root, &json!({}));
    let path = root.join("a.ts");
    client.did_open_as("typescript", &path, text);
    let mut ask = |start: u32, end: u32| {
        let params = json!({
            "textDocument": {"uri": uri(&path)},
            "range": {
                "start": {"line": 1, "character": start},
                "end": {"line": 1, "character": end},
            },
            "options": {"tabSize": 2, "insertSpaces": true},
        });
        client.request("textDocument/rangeFormatting", &params)
    };
    assert_eq!(ask(0, 19), Value::Null);
    let edits = ask(14, 17);
    let texts = edits.as_array().unwrap().iter();
    let texts: String = texts
        .map(|edit| edit["newText"].as_str().unwrap())
        .collect();
    assert_eq!(texts, "\n  \n    \n  \n", "{edits}");
}
