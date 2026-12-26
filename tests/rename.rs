//! 名前の変更。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gql_taso_lsp::declarations::{Origin, Place, declarations};
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{Index, summarize};
use gql_taso_lsp::locale::Locale;
use gql_taso_lsp::rename::{Refusal, Rename, prepare, rename};
use gql_taso_lsp::resolve::{ArgumentOwner, Occurrence, Symbol, walk};
use gql_taso_lsp::sources::Sources;
use gql_taso_lsp::syntax::Tree;
use serde_json::{Value, json};

use client::{Client, at, project, uri};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;
use support::Project;

fn renamed(project: &Project, new: &str) -> Result<Rename, Refusal> {
    let origin = project.origin();
    let occurrence = origin.at(project.offset).expect("カーソルに名前がない");
    rename(&origin, occurrence, new, &AtomicBool::new(false))
}

/// `«…»` のすべてを、ちょうど変える。
#[test]
fn every_reference_is_changed() {
    for files in [
        vec![
            (
                "s.graphql",
                "interface I { «$0a»: Int } type A implements I { «a»: Int } type Query { i: I a: A }",
            ),
            ("q.graphql", "{ i { «a» a: __typename } a { b: «a» } }"),
        ],
        vec![
            (
                "a.graphql",
                "query A($«v»: Int) { ...F } query B($v: Int) { a(x: $v) }",
            ),
            ("b.graphql", "fragment F on Query { a(x: $«$0v») }"),
        ],
    ] {
        let project = Project::new(&files);
        let found = renamed(&project, "fresh").unwrap();
        assert_eq!(found.edits, project.places, "{files:?}");
        assert!(found.maybe.is_empty() && found.unreadable.is_empty());
    }
}

#[test]
fn what_cannot_be_renamed_is_refused() {
    use Refusal::*;
    let schema = "type Query { user: User a(x: Int, y: Int): Int }
interface Node { id: ID! } type User implements Node { id: ID! name: String role: Role }
type Post implements Node { id: ID! title: String }
enum Role { A B } input In { a: Int b: Int } type Plain { a: Int } scalar Date
directive @d(x: Int, y: Int) on FIELD union Un = User
extend type Elsewhere { a: Int }
";
    let name = |text: &str| text.to_owned();
    type Case = (
        &'static str,
        &'static str,
        fn(String) -> Refusal,
        &'static str,
    );
    let cases: Vec<Case> = vec![
        ("query ($a: I$0nt) { a }", "Num", Builtin, "Int"),
        ("{ __type$0name }", "x", Builtin, "__typename"),
        ("{ __schema { ty$0pes { name } } }", "x", Builtin, "types"),
        ("{ __type(na$0me: \"\") { name } }", "x", Builtin, "name"),
        ("{ user @sk$0ip(if: true) { id } }", "x", Builtin, "skip"),
        ("{ user @skip(i$0f: true) { id } }", "x", Builtin, "if"),
        ("{ nope { x$0 } }", "y", Unclear, "x"),
        ("{ no$0pe }", "y", Undeclared, "nope"),
        ("{ ...N$0ope }", "y", Undeclared, "Nope"),
        ("{ a(x: $$0v) }", "y", Undeclared, "v"),
        (
            "fragment F on Else$0where { a }",
            "y",
            Undeclared,
            "Elsewhere",
        ),
        ("fragment F on Que$0ry { a }", "Root", DefaultRoot, "Query"),
        (
            "fragment F on Pla$0in { a }",
            "Mutation",
            DefaultRoot,
            "Mutation",
        ),
        // object でなければ、ルートの型の誤りになる。
        (
            "query ($r: Ro$0le) { a }",
            "Mutation",
            DefaultRoot,
            "Mutation",
        ),
        ("fragment F on Us$0er { id }", "a-b", InvalidName, "a-b"),
        ("fragment F on Us$0er { id }", "", InvalidName, ""),
        ("fragment F on Us$0er { id }", "1a", InvalidName, "1a"),
        ("fragment F on Us$0er { id }", "あ", InvalidName, "あ"),
        (
            "fragment F on Us$0er { id }",
            "__User",
            ReservedName,
            "__User",
        ),
        ("{ user { i$0d } }", "__id", ReservedName, "__id"),
        ("query ($r: Role = $0A) { a }", "true", ValueName, "true"),
        ("query ($r: Role = $0A) { a }", "null", ValueName, "null"),
        ("fragment $0F on User { id }", "on", FragmentName, "on"),
        (
            "fragment F on Us$0er { id }",
            "String",
            |name| Taken(name, None),
            "String",
        ),
        ("{ a @$0d }", "skip", |name| Taken(name, None), "skip"),
    ];
    for (source, new, refusal, subject) in cases {
        let project = Project::new(&[("s.graphql", schema), ("q.graphql", source)]);
        assert_eq!(
            renamed(&project, new),
            Err(refusal(name(subject))),
            "{source}"
        );
    }
    // もうある名前。どこにあるかも知らせる。
    for (source, new) in [
        ("fragment F on Us$0er { id }", "Post"),
        ("{ us$0er { id } }", "a"),
        // 片方の型にだけある名前。
        ("fragment F on Node { i$0d }", "title"),
        ("{ a($0x: 1) }", "y"),
        ("{ a @d($0x: 1) }", "y"),
        ("query ($r: Role = $0A) { a }", "B"),
        ("query ($r: In = {$0a: 1}) { a }", "b"),
        ("fragment $0F on User { id } fragment G on User { id }", "G"),
        ("query $0Q { a } query R { a }", "R"),
        ("query ($$0a: Int, $b: Int) { a }", "b"),
        // つながった操作の、この変数を使わないフラグメント。
        (
            "query ($$0a: Int) { ...F } fragment F on Query { a(x: $b) }",
            "b",
        ),
    ] {
        let project = Project::new(&[("s.graphql", schema), ("q.graphql", source)]);
        let refusal = renamed(&project, new).unwrap_err();
        assert!(
            matches!(&refusal, Taken(name, Some(_)) if name == new),
            "{source}: {refusal:?}"
        );
        assert!(refusal.place().is_some());
        assert_ne!(
            refusal.text(Locale::English),
            refusal.text(Locale::Japanese)
        );
    }
    // スキーマの名前でなければ、`__` で始めてもよい。
    for source in ["{ $0x: a }", "query ($$0x: Int) { a }", "query $0Q { a }"] {
        let project = Project::new(&[("s.graphql", schema), ("q.graphql", source)]);
        assert_eq!(renamed(&project, "__y").unwrap().edits.len(), 1);
    }
}

/// `schema` に書かれたルートの型は、一緒に変えられる。
#[test]
fn written_root_types_can_be_renamed() {
    let schema = "schema { query: «Query» } type «$0Query» { a: Int } type Mutation { a: Int }";
    let project = Project::new(&[("s.graphql", schema)]);
    assert_eq!(renamed(&project, "Root").unwrap().edits, project.places);
    assert!(renamed(&project, "Subscription").is_ok());
    // 宣言のないルートの型を、別の型が引き受けてしまう。
    let schema = "schema { query: «Query» } type $0A { a: Int }";
    let project = Project::new(&[("s.graphql", schema)]);
    let place = project.places[0].clone();
    let refusal = Refusal::Taken("Query".into(), Some(place));
    assert_eq!(renamed(&project, "Query"), Err(refusal));
    // ルートの型ではない。
    let schema = "schema { query: Q } type Q { a: Int } type $0Mutation { a: Int }";
    assert!(renamed(&Project::new(&[("s.graphql", schema)]), "M").is_ok());
}

/// 結果の中の名前がぶつかると、選択を合わせられない。
#[test]
fn clashes_in_results_are_refused() {
    let schema = "type Query { user: User found: Found } union Found = User | Post
type User { name: String age: Int post: Post } type Post { title: String count: Int! }";
    for (source, new, is_refused) in [
        ("{ user { na$0me title: age } }", "title", true),
        ("{ user { na$0me ... { title: age } } }", "title", true),
        ("{ user { x: na$0me title: age } }", "title", false),
        ("{ user { na$0me post { title } } }", "title", false),
        ("{ user { $0x: name age } }", "age", true),
        ("{ user { $0x: name age } }", "y", false),
        // 別の type のフィールドは、形が同じならよい。
        (
            "{ found { ... on User { na$0me } ... on Post { title } } }",
            "title",
            false,
        ),
        (
            "{ found { ... on User { na$0me } ... on Post { count } } }",
            "count",
            true,
        ),
    ] {
        let project = Project::new(&[("s.graphql", schema), ("q.graphql", source)]);
        let result = renamed(&project, new);
        assert_eq!(
            matches!(result, Err(Refusal::Clash(..))),
            is_refused,
            "{source}: {result:?}"
        );
        assert_eq!(result.is_err(), is_refused, "{source}");
    }
}

/// 選択は、フラグメントの先や、同じ結果になる別の選択とも合わさる。
#[test]
fn clashes_across_selections_are_refused() {
    let schema =
        "type Query { user: User } type User { name: String age: Int post: Post user: User }
type Post { title: String count: Int }";
    for (files, new, is_refused) in [
        // 同じファイルのフラグメント。
        (
            [
                "{ user { na$0me ...F } } fragment F on User { title: age }",
                "",
            ],
            "title",
            true,
        ),
        // 変える名前が、ほかのファイルのフラグメントの中にある。
        (
            [
                "fragment F on User { na$0me }",
                "{ user { ...F title: age } }",
            ],
            "title",
            true,
        ),
        (
            [
                "fragment F on User { na$0me } fragment G on User { ...F }",
                "{ user { ...G title: age } }",
            ],
            "title",
            true,
        ),
        // 変えないフラグメントの中と、ぶつかる。
        (
            [
                "{ user { ...F $0x: name } }",
                "fragment F on User { y: age }",
            ],
            "y",
            true,
        ),
        // 別々に書いた、同じ名前の結果の中。
        (
            ["{ user { na$0me } user { title: age } }", ""],
            "title",
            true,
        ),
        // 名前を変えると合わさるものの中で、ぶつかる。
        (
            ["{ user { $0x: user { a: name } y: user { a: age } } }", ""],
            "y",
            true,
        ),
        // 前からぶつかっているものは、改名のせいではない。
        (
            [
                "{ user { na$0me b: age b: name } }",
                "fragment F on Post { title }",
            ],
            "title",
            false,
        ),
        // 結果の同じ所には入らない。
        (
            [
                "{ user { na$0me post { ...F } } }",
                "fragment F on Post { title }",
            ],
            "title",
            false,
        ),
    ] {
        let project = Project::new(&[
            ("s.graphql", schema),
            ("a.graphql", files[0]),
            ("b.graphql", files[1]),
        ]);
        let result = renamed(&project, new);
        assert_eq!(
            matches!(result, Err(Refusal::Clash(..))),
            is_refused,
            "{files:?}: {result:?}"
        );
        assert_eq!(result.is_err(), is_refused, "{files:?}");
    }
}

#[test]
fn a_cancelled_rename_is_refused() {
    let project = Project::new(&[("s.graphql", "type $0A { a: Int }")]);
    let origin = project.origin();
    let occurrence = origin.at(project.offset).unwrap();
    let result = rename(&origin, occurrence, "B", &AtomicBool::new(true));
    assert_eq!(result, Err(Refusal::Cancelled));
}

/// 1 つの時点のプロジェクト。
struct Version {
    index: Index,
    trees: Vec<(PathBuf, Arc<Tree>)>,
}

impl Sources for Version {
    fn text(&self, path: &std::path::Path) -> Option<Arc<str>> {
        Some(self.tree(path)?.source.clone())
    }

    fn tree(&self, path: &std::path::Path) -> Option<Arc<Tree>> {
        let known = self.trees.iter().find(|(known, _)| known == path)?;
        Some(known.1.clone())
    }
}

impl Version {
    fn new(files: &[(PathBuf, String)]) -> Self {
        let trees = files.iter();
        let trees = trees.map(|(path, text)| (path.clone(), Arc::new(support::parse(text))));
        let trees: Vec<_> = trees.collect();
        for (path, tree) in &trees {
            assert!(
                tree.errors.is_empty(),
                "{}: {:?}",
                path.display(),
                tree.errors
            );
        }
        let folder = env!("CARGO_MANIFEST_DIR");
        let summaries = trees.iter();
        let summaries = summaries.map(|(path, tree)| (path.clone(), summarize(tree)));
        Self {
            index: Index::new(Folders::new([folder]), summaries.collect()),
            trees,
        }
    }

    fn origin(&self, file: usize) -> Origin<'_> {
        let (path, tree) = &self.trees[file];
        Origin {
            index: &self.index,
            sources: self,
            path,
            tree,
        }
    }

    fn names(&self, file: usize) -> Vec<Occurrence<'_>> {
        let origin = self.origin(file);
        let mut found = Vec::new();
        walk(origin.tree, origin.schema(), |occurrence| {
            found.push(occurrence)
        });
        found
    }

    /// すべての名前の、指すものと、宣言の数。書かれた順。
    fn meanings(&self) -> Vec<Meaning> {
        let files = 0..self.trees.len();
        let all = files.flat_map(|file| {
            let origin = self.origin(file);
            let names = self.names(file).into_iter();
            names.map(move |occurrence| Meaning {
                symbol: parts(occurrence.symbol),
                is_definition: occurrence.is_definition,
                declarations: declarations(occurrence, &origin).len(),
            })
        });
        all.collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Meaning {
    /// 種類と、持ち主と、名前。
    symbol: Vec<String>,
    is_definition: bool,
    declarations: usize,
}

fn parts(symbol: Symbol) -> Vec<String> {
    let owner = |owner: Option<&str>| owner.unwrap_or("?").to_owned();
    let (kind, owners) = match symbol {
        Symbol::Type(_) => ("type", vec![]),
        Symbol::Field { owner: o, .. } => ("field", vec![owner(o)]),
        Symbol::Argument { owner: o, .. } => match o {
            ArgumentOwner::Field { owner: o, field } => {
                ("argument", vec![owner(o), field.to_owned()])
            }
            ArgumentOwner::Directive(name) => ("directive argument", vec![name.to_owned()]),
        },
        Symbol::InputField { owner: o, .. } => ("input field", vec![owner(o)]),
        Symbol::EnumValue { owner: o, .. } => ("value", vec![owner(o)]),
        Symbol::Directive(_) => ("directive", vec![]),
        Symbol::Fragment(_) => ("fragment", vec![]),
        Symbol::Operation(_) => ("operation", vec![]),
        // 位置は、編集で変わる。
        Symbol::Variable { .. } => ("variable", vec![]),
        Symbol::Alias(_) => ("alias", vec![]),
    };
    let mut parts = vec![kind.to_owned()];
    parts.extend(owners);
    parts.push(symbol.name().to_owned());
    parts
}

/// フィクスチャのすべての名前を 1 つずつ変え、作り直した索引で、どの名前も前と同じものを指すことを確かめる。
#[test]
fn every_name_can_be_renamed_without_changing_meanings() {
    const NEW: &str = "Fresh_name";
    for (name, least) in [("blog", 100), ("lighthouse", 30)] {
        let index = support::fixture(name);
        let files = index.files().map(|(path, _)| {
            let text = std::fs::read_to_string(path).unwrap();
            (path.to_path_buf(), text)
        });
        let files: Vec<(PathBuf, String)> = files.collect();
        let before = Version::new(&files);
        let meanings = before.meanings();
        let mut done: BTreeMap<Place, Vec<Place>> = BTreeMap::new();
        let mut count = 0;
        for file in 0..files.len() {
            let origin = before.origin(file);
            for occurrence in before.names(file) {
                let place = Place {
                    path: files[file].0.as_path().into(),
                    range: occurrence.range,
                };
                if prepare(&origin, occurrence).is_err() {
                    let symbol = occurrence.symbol;
                    let result = rename(&origin, occurrence, NEW, &AtomicBool::new(false));
                    let is_expected = match result {
                        Err(Refusal::Builtin(_) | Refusal::DefaultRoot(_)) => true,
                        // Lighthouse がプログラムで足す型。
                        Err(Refusal::Undeclared(ref name)) => name == "_",
                        _ => false,
                    };
                    assert!(is_expected, "{symbol:?}: {result:?}");
                    continue;
                }
                let found = rename(&origin, occurrence, NEW, &AtomicBool::new(false)).unwrap();
                assert!(found.edits.contains(&place), "{:?}", occurrence.symbol);
                assert!(found.maybe.is_empty() && found.unreadable.is_empty());
                assert!(found.strings.is_empty());
                // どの所から変えても、変わる所は同じ。
                if let Some(known) = done.get(&place) {
                    assert_eq!(*known, found.edits);
                    continue;
                }
                count += 1;
                let edits = found.edits.iter();
                done.extend(edits.map(|place| (place.clone(), found.edits.clone())));
                check(
                    &files,
                    &before,
                    &meanings,
                    occurrence.symbol,
                    &found.edits,
                    NEW,
                );
            }
        }
        assert!(count >= least, "{name}: {count}");
    }
}

fn check(
    files: &[(PathBuf, String)],
    before: &Version,
    meanings: &[Meaning],
    symbol: Symbol,
    edits: &[Place],
    new: &str,
) {
    let changed = files.iter().map(|(path, text)| {
        let mut text = text.clone();
        for place in edits.iter().rev().filter(|place| *place.path == **path) {
            let range = place.range.start as usize..place.range.end as usize;
            text.replace_range(range, new);
        }
        (path.clone(), text)
    });
    let after = Version::new(&changed.collect::<Vec<_>>());
    let after_meanings = after.meanings();
    assert_eq!(after_meanings.len(), meanings.len());
    let old = symbol.name();
    // 書かれた順は変わらないので、1 つずつ比べられる。
    let places = (0..files.len()).flat_map(|file| {
        let path: Arc<std::path::Path> = files[file].0.as_path().into();
        let names = before.names(file).into_iter();
        names.map(move |name| Place {
            path: path.clone(),
            range: name.range,
        })
    });
    for ((place, was), is) in places.zip(meanings).zip(&after_meanings) {
        let name = was.symbol.last().unwrap();
        let expected = if edits.contains(&place) { new } else { name };
        assert_eq!(is.symbol.last().unwrap(), expected, "{symbol:?}: {place:?}");
        // 持ち主は、前の名前と同じか、変えた名前。
        let mut restored = is.clone();
        for part in &mut restored.symbol {
            if part == new {
                *part = old.to_owned();
            }
        }
        assert_eq!(restored, *was, "{symbol:?}: {place:?}");
    }
    // interface の約束も、保たれている。
    let schema = after.origin(0).schema();
    for entry in schema.types() {
        for (_, interface) in entry.interfaces() {
            for (_, field) in schema.ty(&interface.name).unwrap().fields() {
                let (_, own) = schema.field(entry.name(), &field.name).unwrap();
                for argument in &field.arguments {
                    assert!(own.arguments.iter().any(|own| own.name == argument.name));
                }
            }
        }
    }
}

// LSP で。

const SCHEMA: &str = "type Query { user: User }\ntype User { id: ID! name: String }\n";
const QUERY: &str = "# あ\n{ user { id me: name } nope { name } }\n";

fn asked(path: &std::path::Path, (line, column): (usize, usize), new: &str) -> Value {
    let mut params = at(path, line, column);
    params["newName"] = json!(new);
    params
}

fn notices(client: &Client) -> Vec<String> {
    let sent = client.others.iter();
    let sent = sent.filter(|sent| sent["method"] == "window/showMessage");
    sent.map(|sent| sent["params"]["message"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn edits_are_sent_in_the_form_the_client_accepts() {
    let root = project("rename", &[("s.graphql", SCHEMA), ("q.graphql", QUERY)]);
    let (schema, query) = (root.join("s.graphql"), root.join("q.graphql"));
    let mut client = Client::open(&root, &json!({}));
    let edit = client.request("textDocument/rename", &asked(&query, (1, 17), "title"));
    let changes = edit["changes"].as_object().unwrap();
    assert_eq!(changes.len(), 2);
    let range = &changes[&uri(&query)][0]["range"];
    assert_eq!(range["start"], json!({"line": 1, "character": 16}));
    assert_eq!(
        notices(&client),
        ["同じ名前で、指すものが分からない 1 か所は変えていません: q.graphql:2"]
    );

    let declared = json!({
        "workspace": {"workspaceEdit": {"documentChanges": true}},
        "textDocument": {"rename": {"prepareSupport": true}},
    });
    let mut client = Client::start();
    let result = client.initialize(&root, &declared);
    assert_eq!(
        result["capabilities"]["renameProvider"]["prepareProvider"],
        true
    );
    client.did_open(&query, QUERY);
    // 内容が同じでも、版は新しくなる。
    client.did_change(&query, &json!([{"text": QUERY}]));
    let edit = client.request("textDocument/rename", &asked(&schema, (1, 12), "key"));
    let documents = edit["documentChanges"].as_array().unwrap().iter();
    let versions: Vec<_> = documents.map(|it| it["textDocument"].clone()).collect();
    assert_eq!(
        versions,
        [
            json!({"uri": uri(&query), "version": 2}),
            json!({"uri": uri(&schema), "version": null}),
        ]
    );
    assert!(notices(&client).is_empty());

    let prepared = client.request("textDocument/prepareRename", &at(&query, 1, 10));
    assert_eq!(prepared["placeholder"], "id");
    let prepared = client.request("textDocument/prepareRename", &at(&query, 0, 0));
    assert_eq!(prepared, Value::Null);
    let id = client.send("textDocument/prepareRename", &at(&schema, 0, 6));
    let error = client.response(id)["error"].clone();
    assert_eq!(error["code"], -32803);
    assert_eq!(
        error["message"],
        "`schema` の定義がないので、`Query` は名前で操作のルートの型と決まる"
    );
    for (place, new, expected) in [
        ((1, 10), "name", "`name` はもうある（s.graphql:2）"),
        (
            (1, 10),
            "me",
            "結果の同じ所に、`me` という別のフィールドがある（q.graphql:2）",
        ),
        ((0, 0), "a", "ここには、名前を変えられるものがない"),
    ] {
        let id = client.send("textDocument/rename", &asked(&query, place, new));
        assert_eq!(client.response(id)["error"]["message"], expected);
    }
}

/// 確かめられなかった所は、変えずに知らせる。
#[test]
fn what_was_not_checked_is_told() {
    let schema = "type User @key(fields: \"id\") { id: ID! }\n";
    let files = [("s.graphql", schema), ("gone.graphql", "{ a }")];
    let root = project("notice", &files);
    let path = root.join("s.graphql");
    let mut client = Client::open(&root, &json!({}));
    client.diagnostics(&path);
    std::fs::remove_file(root.join("gone.graphql")).unwrap();
    client.request("textDocument/rename", &asked(&path, (0, 31), "key"));
    let expected = "フィールドを選ぶ文字列に残る前の名前 1 か所は変えていません: s.graphql:1
読めないか大きすぎるので、確かめきれなかったファイルがあります: gone.graphql";
    assert_eq!(notices(&client), [expected]);
}

/// `$` と `@` は、新しい名前に付けてもよい。
#[test]
fn marks_before_names_are_accepted() {
    let root = project(
        "marks",
        &[(
            "q.graphql",
            "query ($a: Int) { x }\ndirective @d on FIELD\n",
        )],
    );
    let path = root.join("q.graphql");
    let mut client = Client::open(&root, &json!({}));
    for (place, new) in [
        ((0, 8), "$b"),
        ((0, 8), "b"),
        ((1, 11), "@b"),
        ((1, 11), "b"),
    ] {
        let edit = client.request("textDocument/rename", &asked(&path, place, new));
        assert_eq!(edit["changes"][uri(&path)][0]["newText"], "b", "{new}");
    }
    let id = client.send("textDocument/rename", &asked(&path, (0, 8), "@b"));
    assert!(client.response(id).get("error").is_some());
}

/// 作業フォルダーの外と `node_modules` の中は、開いていなければ書き換えない。
#[cfg(unix)]
#[test]
fn files_of_others_are_not_changed() {
    let config = "schema: [schema.graphql, node_modules/p/schema.graphql, ../other/schema.graphql]
documents: ['*.graphql', ../other/**/q.graphql, link/linked.graphql, inner/own.graphql, node_modules/p/q.graphql]
";
    let schema = "type Query { name: String package: Package other: Other }\n";
    let root = project(
        "outside",
        &[
            ("repo/.graphqlrc.yml", config),
            ("repo/schema.graphql", schema),
            (
                "repo/a.graphql",
                "query A { name package { id } other { id } }\n",
            ),
            ("repo/v.graphql", "query V($v: Int) { ...F }\n"),
            ("repo/own/own.graphql", "query Own { name }\n"),
            ("repo/node_modules/p/q.graphql", "query P { name }\n"),
            (
                "repo/node_modules/p/schema.graphql",
                "type Package { id: ID }\n",
            ),
            (
                "other/q.graphql",
                "query Other { name }\nfragment F on Query { name @skip(if: $v) }\n",
            ),
            ("other/schema.graphql", "type Other { id: ID }\n"),
            ("other/linked.graphql", "query Linked { name }\n"),
        ],
    );
    let repo = root.join("repo");
    std::os::unix::fs::symlink(root.join("other"), repo.join("link")).unwrap();
    // 作業フォルダーの中を指すリンクは、中とみなす。
    std::os::unix::fs::symlink(repo.join("own"), repo.join("inner")).unwrap();
    let schema = repo.join("schema.graphql");
    let changed = |edit: &Value| {
        let files = edit["changes"].as_object().unwrap().keys();
        let files = files.map(|file| file.strip_prefix(&format!("{}/", uri(&root))).unwrap());
        files.map(str::to_owned).collect::<Vec<_>>()
    };
    let mut client = Client::open(&repo, &json!({}));
    let edit = client.request("textDocument/rename", &asked(&schema, (0, 13), "title"));
    let own = [
        "repo/a.graphql",
        "repo/inner/own.graphql",
        "repo/own/own.graphql",
        "repo/schema.graphql",
    ];
    assert_eq!(changed(&edit), own);
    let other = root.join("other");
    let expected = format!(
        "作業フォルダーの外か node_modules の中にある 4 か所は変えていません: {}:1、{}:2、link/linked.graphql:1、node_modules/p/q.graphql:1",
        other.join("q.graphql").display(),
        other.join("q.graphql").display(),
    );
    assert_eq!(notices(&client), [expected]);

    // ほかのファイルのフラグメントの中の変数。
    let variables = repo.join("v.graphql");
    client.others.clear();
    let edit = client.request("textDocument/rename", &asked(&variables, (0, 9), "w"));
    assert_eq!(changed(&edit), ["repo/v.graphql"]);
    assert_eq!(notices(&client).len(), 1);

    // 宣言がそこにあれば、断る。
    let query = repo.join("a.graphql");
    let shown = other.join("schema.graphql");
    for (place, file) in [
        ((0, 25), "node_modules/p/schema.graphql:1".to_owned()),
        ((0, 38), format!("{}:1", shown.display())),
    ] {
        for method in ["textDocument/prepareRename", "textDocument/rename"] {
            let id = client.send(method, &asked(&query, place, "key"));
            let expected = format!(
                "`id` は作業フォルダーの外か node_modules の中で宣言されているので変えられない（{file}）"
            );
            assert_eq!(client.response(id)["error"]["message"], expected);
        }
    }

    // 利用者が開いているファイルは、変えてよい。
    let opened = repo.join("node_modules/p/q.graphql");
    client.did_open(&opened, "query P { name }\n");
    client.did_open(&shown, "type Other { id: ID }\n");
    let edit = client.request("textDocument/rename", &asked(&schema, (0, 13), "title"));
    assert!(changed(&edit).contains(&"repo/node_modules/p/q.graphql".to_owned()));
    let edit = client.request("textDocument/rename", &asked(&query, (0, 38), "key"));
    assert_eq!(changed(&edit), ["other/schema.graphql", "repo/a.graphql"]);
}

/// 結果の名前のぶつかりを、大きすぎて確かめきれなければ、黙って変えずに知らせる。
#[test]
fn files_too_large_to_check_are_told() {
    for (size, is_checked) in [(1 << 10, true), (5 << 20, false)] {
        let padding = "#".repeat(size);
        let large = |name: &str| format!("fragment {name} on Query {{ a }} {padding}");
        let (first, second) = (large("P0"), large("P1"));
        let project = Project::new(&[
            ("s.graphql", "type Query { a: Int b: Int }"),
            ("q.graphql", "{ ...Last ...P0 ...P1 x$0: b }"),
            ("last.graphql", "fragment Last on Query { zz: a }"),
            ("p0.graphql", &first),
            ("p1.graphql", &second),
        ]);
        match renamed(&project, "zz") {
            Err(Refusal::Clash(..)) => assert!(is_checked),
            Ok(found) => {
                assert!(!is_checked);
                let names = found.unreadable.iter();
                let names: Vec<_> = names.map(|path| path.file_name().unwrap()).collect();
                assert_eq!(names, ["last.graphql"]);
            }
            other => panic!("{other:?}"),
        }
    }
}

/// 1 つのファイルの選択が多すぎるか、元からの誤りが多すぎて、最後まで調べられないときも、同じ。
#[test]
fn files_with_too_much_to_check_are_told() {
    let conflicts = |count| -> String {
        let one = |at| format!("c{at}: a c{at}: b ");
        (0..count).map(one).collect()
    };
    for (before, is_checked) in [
        ("a ".repeat(1000), true),
        ("a ".repeat(600_000), false),
        (conflicts(10), true),
        (conflicts(1100), false),
    ] {
        let query = format!("{{ {before} x$0: b zz: a }}");
        let schema = ("s.graphql", "type Query { a: Int b: Int }");
        let project = Project::new(&[schema, ("q.graphql", &query)]);
        match renamed(&project, "zz") {
            Err(Refusal::Clash(..)) => assert!(is_checked),
            Ok(found) => assert!(!is_checked && found.unreadable.len() == 1),
            other => panic!("{other:?}"),
        }
    }
}

/// 変える所のないファイルが、ぶつかりを調べるときに読めなくても、同じ。
#[test]
fn unreadable_files_that_use_the_fragment_are_told() {
    struct Without<'a>(&'a dyn Sources, PathBuf);

    impl Sources for Without<'_> {
        fn text(&self, path: &Path) -> Option<Arc<str>> {
            (path != self.1).then(|| self.0.text(path)).flatten()
        }

        fn tree(&self, path: &Path) -> Option<Arc<Tree>> {
            (path != self.1).then(|| self.0.tree(path)).flatten()
        }
    }

    let project = Project::new(&[
        ("s.graphql", "type Query { a: Int b: Int }"),
        (
            "f.graphql",
            "fragment F on Query { x$0: b } fragment G on Query { zz: a }",
        ),
        ("q.graphql", "{ ...F zz: a }"),
    ]);
    let origin = project.origin();
    let sources = Without(origin.sources, support::path("q.graphql"));
    let origin = Origin {
        sources: &sources,
        ..origin
    };
    let occurrence = origin.at(project.offset).unwrap();
    let found = rename(&origin, occurrence, "zz", &AtomicBool::new(false)).unwrap();
    assert_eq!(found.unreadable, [Arc::from(support::path("q.graphql"))]);
}
