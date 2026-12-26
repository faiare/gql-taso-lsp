//! いくつものプロジェクトと introspection の JSON にまたがる、参照・改名・検索・ホバー。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gql_taso_lsp::declarations::{Origin, Place, declarations};
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::hover::hover;
use gql_taso_lsp::index::Index;
use gql_taso_lsp::locale::Locale;
use gql_taso_lsp::project::load;
use gql_taso_lsp::references::{References, find, find_in_file};
use gql_taso_lsp::rename::{Refusal, Rename, prepare, rename};
use gql_taso_lsp::resolve::Occurrence;
use gql_taso_lsp::sources::Sources;
use gql_taso_lsp::symbols::search::search;
use serde_json::{Value, json};

use client::{Client, at, place, project, uri};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;
use support::Disk;

struct Opened {
    root: PathBuf,
    index: Index,
}

impl Opened {
    fn new(root: PathBuf) -> Self {
        let index = load(Folders::new([&root]), |_, _| {});
        Self { root, index }
    }

    /// `path` の、`needle` の始まりにある名前について尋ねる。
    fn ask<T>(&self, path: &str, needle: &str, ask: impl Fn(&Origin, Occurrence) -> T) -> T {
        let path = self.root.join(path);
        let tree = Disk.tree(&path).unwrap();
        let origin = Origin {
            index: &self.index,
            sources: &Disk,
            path: &path,
            tree: &tree,
        };
        let offset = tree
            .source
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}"));
        let occurrence = origin.at(u32::try_from(offset).unwrap());
        ask(&origin, occurrence.unwrap_or_else(|| panic!("{needle}")))
    }

    fn find(&self, path: &str, needle: &str) -> References {
        self.ask(path, needle, |origin, occurrence| {
            find(origin, occurrence, &AtomicBool::new(false)).unwrap()
        })
    }

    fn rename(&self, path: &str, needle: &str, new: &str) -> Result<Rename, Refusal> {
        self.ask(path, needle, |origin, occurrence| {
            rename(origin, occurrence, new, &AtomicBool::new(false))
        })
    }

    /// `ファイル:行（1 から）`。
    fn shown(&self, places: &[Place]) -> Vec<String> {
        let places = places.iter().map(|place| {
            let source = Disk.text(&place.path).unwrap();
            let line = source[..place.range.start as usize].matches('\n').count() + 1;
            let path = place.path.strip_prefix(&self.root).unwrap();
            format!("{}:{line}", path.display())
        });
        places.collect()
    }

    /// 宣言と参照。
    fn all(&self, found: &References) -> Vec<String> {
        let mut places = [&*found.declarations, &found.references].concat();
        places.sort_unstable();
        self.shown(&places)
    }

    fn searched(&self, query: &str) -> Vec<String> {
        let found = search(&self.index, query, &AtomicBool::new(false)).unwrap();
        let places = found.into_iter().map(|found| Place {
            path: Arc::clone(found.path),
            range: found.range,
        });
        self.shown(&places.collect::<Vec<_>>())
    }
}

fn monorepo() -> Opened {
    Opened::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/monorepo"))
}

const SHARED: &str = "packages/shared/scalars.graphql";
const SHOP: &str = "apps/shop/schema/schema.graphql";
const ADMIN: &str = "apps/admin/schema.graphql";
const CART: &str = "apps/shop/src/cart.graphql";
const USERS: &str = "apps/admin/src/users.graphql";

/// 共通のスキーマの宣言は、どこから尋ねても、すべてのプロジェクトで見つかる。
#[test]
fn shared_declarations_are_found_in_every_project() {
    let opened = monorepo();
    for (path, needle) in [
        (SHARED, "DateTime"),
        (SHOP, "DateTime"),
        (ADMIN, "DateTime"),
    ] {
        let found = opened.find(path, needle);
        assert_eq!(
            opened.all(&found),
            [
                "apps/admin/schema.graphql:10",
                "apps/shop/schema/schema.graphql:15",
                "packages/shared/scalars.graphql:2",
            ],
            "{path}"
        );
        assert_eq!(
            opened.shown(&found.declarations),
            ["packages/shared/scalars.graphql:2"]
        );
        assert!(found.maybe.is_empty() && found.shared.is_empty());
        let renamed = opened.rename(path, needle, "Moment").unwrap();
        assert_eq!(renamed.edits.len(), 3);
        assert!(renamed.maybe.is_empty() && renamed.unreadable.is_empty());
    }
    // interface のフィールドを通して、両方のアプリの型とクエリにつながる。
    let expected = [
        "apps/admin/schema.graphql:8",
        "apps/admin/src/users.graphql:3",
        "apps/shop/schema/schema.graphql:8",
        "apps/shop/schema/schema.graphql:13",
        "apps/shop/src/cart.graphql:3",
        "apps/shop/src/cart.graphql:11",
        "packages/shared/scalars.graphql:5",
    ];
    for (path, needle) in [
        (SHARED, "id: ID"),
        (USERS, "id\n"),
        (CART, "id\n"),
        (SHOP, "id: ID"),
    ] {
        assert_eq!(opened.all(&opened.find(path, needle)), expected, "{path}");
        assert_eq!(
            opened.shown(&opened.rename(path, needle, "key").unwrap().edits),
            expected
        );
    }
    // 新しい名前は、つながるどのプロジェクトでも空いていなければならない。
    for (path, needle, new, at) in [
        (USERS, "id\n", "cart", "apps/shop/schema/schema.graphql:9"),
        (CART, "id\n", "role", "apps/admin/schema.graphql:9"),
        (SHOP, "DateTime", "Role", "apps/admin/schema.graphql:13"),
    ] {
        let Err(Refusal::Taken(_, Some(place))) = opened.rename(path, needle, new) else {
            panic!("{new}");
        };
        assert_eq!(opened.shown(&[place]), [at]);
    }
}

/// 別のプロジェクトの、同じ名前のものは巻き込まない。
#[test]
fn namesakes_of_other_projects_are_left_alone() {
    let opened = monorepo();
    for (path, needle, expected) in [
        (
            SHOP,
            "User",
            &[
                "apps/shop/schema/schema.graphql:2",
                "apps/shop/schema/schema.graphql:7",
            ][..],
        ),
        (
            ADMIN,
            "User",
            &[
                "apps/admin/schema.graphql:2",
                "apps/admin/schema.graphql:3",
                "apps/admin/schema.graphql:7",
            ],
        ),
        (
            CART,
            "me ",
            &[
                "apps/shop/schema/schema.graphql:2",
                "apps/shop/src/cart.graphql:2",
            ],
        ),
    ] {
        let found = opened.find(path, needle);
        assert_eq!(opened.all(&found), expected);
        assert!(found.maybe.is_empty());
        assert_eq!(
            opened.shown(&opened.rename(path, needle, "fresh").unwrap().edits),
            expected
        );
    }
}

/// 2 つのアプリが、別々のスキーマで同じフラグメントを使う。
fn fragments(name: &str) -> Opened {
    let config = "schema: s.graphql\ndocuments: [q.graphql, ../common/*.graphql]";
    let schema = "type Query { user(id: ID): User }\ntype User { name: String }\n";
    let query = "query Q($id: ID) { ...Common }\n";
    Opened::new(project(
        name,
        &[
            ("a/.graphqlrc", config),
            ("a/s.graphql", schema),
            ("a/q.graphql", query),
            ("b/.graphqlrc", config),
            ("b/s.graphql", schema),
            ("b/q.graphql", query),
            (
                "common/f.graphql",
                "fragment Common on Query {\n  user(id: $id) { name }\n}\n",
            ),
            // どちらのアプリとも関わりのないもの。
            (
                "c/q.graphql",
                "query Q($id: ID) { a(id: $id) }\nfragment Common on Query { a }\n",
            ),
        ],
    ))
}

#[test]
fn shared_fragments_link_the_projects() {
    let opened = fragments("projects_fragments");
    // フラグメントと、それを通る変数は、両方のアプリで 1 つのもの。
    for path in ["common/f.graphql", "a/q.graphql", "b/q.graphql"] {
        let found = opened.find(path, "Common");
        let expected = ["a/q.graphql:1", "b/q.graphql:1", "common/f.graphql:1"];
        assert_eq!(opened.all(&found), expected);
        assert!(found.maybe.is_empty());
        // 共通のフラグメントでは、使う所から尋ねる。
        let needle = if path == "common/f.graphql" {
            "id)"
        } else {
            "id: ID"
        };
        let variable = opened.rename(path, needle, "key");
        let expected = ["a/q.graphql:1", "b/q.graphql:1", "common/f.graphql:2"];
        assert_eq!(opened.shown(&variable.unwrap().edits), expected);
    }
    let declared = opened.ask("common/f.graphql", "id)", |origin, occurrence| {
        declarations(occurrence, origin)
    });
    assert_eq!(opened.shown(&declared), ["a/q.graphql:1", "b/q.graphql:1"]);

    // スキーマの側は別のもの。共通のフラグメントは、それを読む側のスキーマのものとして変え、片方だけになる
    // ことを知らせる。
    let renamed = opened.rename("a/s.graphql", "name", "title").unwrap();
    assert_eq!(
        opened.shown(&renamed.edits),
        ["a/s.graphql:2", "common/f.graphql:2"]
    );
    assert_eq!(opened.shown(&renamed.shared), ["common/f.graphql:2"]);
    assert!(renamed.maybe.is_empty());
    let renamed = opened.rename("b/s.graphql", "name", "title").unwrap();
    assert_eq!(opened.shown(&renamed.edits), ["b/s.graphql:2"]);
    assert_eq!(opened.shown(&renamed.maybe), ["common/f.graphql:2"]);
    assert!(renamed.shared.is_empty());
}

/// 共通のファイルが、片方のアプリにだけある型を使う。
#[test]
fn names_missing_in_the_reading_project_belong_to_the_other() {
    let opened = Opened::new(project(
        "projects_missing",
        &[
            ("a/.graphqlrc", "schema: [s.graphql, ../common.graphql]"),
            ("a/s.graphql", "type Query { a: Int }\n"),
            ("b/.graphqlrc", "schema: [s.graphql, ../common.graphql]"),
            ("b/s.graphql", "type Only { b: Int }\n"),
            ("common.graphql", "type Common { only: Only }\n"),
        ],
    ));
    let found = opened.find("b/s.graphql", "Only");
    assert_eq!(opened.all(&found), ["b/s.graphql:1", "common.graphql:1"]);
    assert!(found.maybe.is_empty() && found.shared.is_empty());
}

/// 設定がスキーマとして指していないファイルの型は、同じ名前でも変えない。
#[test]
fn types_outside_the_schema_are_not_renamed() {
    let opened = Opened::new(project(
        "projects_apart",
        &[
            (".graphqlrc", "schema: s.graphql"),
            (
                "s.graphql",
                "type Query { user: User }\ntype User { a: Int }\n",
            ),
            ("old.graphql", "type User { a: Int b: User }\n"),
            ("q.graphql", "fragment F on User { a }\n"),
        ],
    ));
    let renamed = opened.rename("q.graphql", "User", "Person").unwrap();
    let expected = ["q.graphql:1", "s.graphql:1", "s.graphql:2"];
    assert_eq!(opened.shown(&renamed.edits), expected);
    assert_eq!(
        opened.shown(&renamed.maybe),
        ["old.graphql:1", "old.graphql:1"]
    );
    assert_eq!(
        opened.rename("old.graphql", "User", "Person"),
        Err(Refusal::Unclear("User".into()))
    );
    assert_eq!(opened.all(&opened.find("old.graphql", "User")).len(), 2);
    let near = opened.ask("old.graphql", "User", find_in_file);
    assert_eq!(near.declarations.len() + near.references.len(), 2);
}

fn json(types: &[(&str, &[(&str, &str)])]) -> String {
    let types = types.iter().map(|(name, fields)| {
        let fields = fields.iter().map(|(name, ty)| {
            json!({"name": name, "description": "JSON", "args": [], "type": {"kind": "OBJECT", "name": ty}})
        });
        json!({"kind": "OBJECT", "name": name, "fields": fields.collect::<Vec<_>>(), "interfaces": []})
    });
    let types: Vec<Value> = types.collect();
    // 1 行に 1 つの項目を書く。
    serde_json::to_string_pretty(
        &json!({"__schema": {"queryType": {"name": "Query"}, "types": types}}),
    )
    .unwrap()
}

/// SDL と、それを書き出した JSON の両方があるもの。
#[test]
fn exported_results_do_not_double_the_answers() {
    let exported = json(&[
        ("Query", &[("user", "User")]),
        ("User", &[("name", "String"), ("only", "String")]),
    ]);
    let files = [
        (
            "schema.graphql",
            "type Query { user: User }\ntype User { \"SDL\" name: String }\n",
        ),
        ("client.graphql", "extend type User { local: Int }\n"),
        ("schema.json", &*exported),
        ("q.graphql", "{ user { name only local } }\n"),
    ];
    let opened = Opened::new(project("projects_exported", &files));
    assert_eq!(
        opened.searched("User"),
        ["schema.graphql:2", "schema.graphql:1"]
    );
    assert_eq!(opened.searched("name"), ["schema.graphql:2"]);
    // JSON にしかないものは、JSON の中を見せる。
    let only = opened.searched("only");
    assert!(
        only.len() == 1 && only[0].starts_with("schema.json:"),
        "{only:?}"
    );

    let found = opened.find("q.graphql", "name");
    assert_eq!(opened.all(&found), ["q.graphql:1", "schema.graphql:2"]);
    assert!(found.unreadable.is_empty());
    assert_eq!(
        opened.shown(&opened.find("q.graphql", "only").declarations),
        only
    );

    let shown = opened.ask("q.graphql", "name", |origin, occurrence| {
        hover(origin, occurrence.range.start, Locale::Japanese).unwrap()
    });
    assert_eq!(shown.code, "User.name: String");
    assert_eq!(shown.description.as_deref(), Some("SDL"));
    assert!(shown.files.is_empty());

    // JSON にも書かれたものは、SDL からでも変えない。
    for (path, needle) in [
        ("q.graphql", "name"),
        ("q.graphql", "only"),
        ("schema.graphql", "name"),
        ("client.graphql", "User"),
    ] {
        let refused = opened.rename(path, needle, "fresh");
        let Err(Refusal::Exported(_, place)) = &refused else {
            panic!("{path} {needle}: {refused:?}");
        };
        assert!(place.path.ends_with("schema.json"));
        let prepared = opened.ask(path, needle, prepare);
        assert_eq!(prepared.err(), refused.err());
    }
    // JSON にないものは変えられる。
    let renamed = opened.rename("q.graphql", "local", "mine").unwrap();
    assert_eq!(
        opened.shown(&renamed.edits),
        ["client.graphql:1", "q.graphql:1"]
    );
}

/// 設定が SDL を指していれば、書き出しただけの JSON は、答えにも改名にも関わらない。
#[test]
fn unused_results_are_ignored() {
    let exported = json(&[("Query", &[("a", "Query")]), ("Old", &[("a", "Query")])]);
    let opened = Opened::new(project(
        "projects_unused",
        &[
            (".graphqlrc", "schema: s.graphql"),
            (
                "s.graphql",
                "schema { query: Query }\ntype Query { a: Query }\n",
            ),
            ("schema.json", &exported),
        ],
    ));
    assert_eq!(opened.searched("Old"), [""; 0]);
    assert_eq!(opened.searched("Query").len(), 1);
    let renamed = opened.rename("s.graphql", "a:", "b").unwrap();
    assert_eq!(opened.shown(&renamed.edits), ["s.graphql:2"]);
}

/// サーバーでも、JSON の中を指して答える。
#[test]
fn the_server_answers_from_introspection_results() {
    let exported = json(&[
        ("Query", &[("me", "User")]),
        ("User", &[("friend", "User")]),
    ]);
    let query = "{ me { friend } }";
    let root = project(
        "projects_server",
        &[("schema.json", &*exported), ("q.graphql", query)],
    );
    let path = root.join("q.graphql");
    let capabilities = json!({
        "textDocument": {"rename": {"prepareSupport": true}},
        "workspace": {"symbol": {}},
    });
    let mut client = Client::open(&root, &capabilities);
    let (line, column) = place(&exported, "friend");
    let range = json!({
        "start": {"line": line, "character": column},
        "end": {"line": line, "character": column + "friend".len()},
    });
    let location = json!({"uri": uri(&root.join("schema.json")), "range": range});
    assert_eq!(client.definition(&path, (0, 8)), json!([location]));
    let hover = client.hover(&path, (0, 8));
    assert!(
        hover.contains("User.friend: User") && hover.contains("JSON"),
        "{hover}"
    );
    let found = client.request("workspace/symbol", &json!({"query": "friend"}));
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["location"], location);
    let found = client.request("textDocument/completion", &at(&path, 0, 7));
    let mut labels = found["items"].as_array().unwrap().iter();
    assert!(labels.any(|item| item["label"] == "friend"), "{found}");
    let mut asked = at(&path, 0, 8);
    asked["context"] = json!({"includeDeclaration": true});
    let found = client.request("textDocument/references", &asked);
    assert_eq!(found.as_array().unwrap().len(), 2);

    let mut asked = at(&path, 0, 8);
    asked["newName"] = json!("other");
    for method in ["textDocument/rename", "textDocument/prepareRename"] {
        let id = client.send(method, &asked);
        let response = client.response(id);
        let message = response["error"]["message"].as_str().unwrap();
        let expected = format!("schema.json:{}", line + 1);
        assert!(
            message.contains("introspection") && message.contains(&expected),
            "{message}"
        );
    }
    client.finish();
}

/// 埋め込んだクエリも、宣言を共通に使うプロジェクトにまたがって変える。
#[test]
fn embedded_documents_are_renamed_across_projects() {
    let config = "schema: [s.graphql, ../common.ts]\ndocuments: '*.tsx'";
    let opened = Opened::new(project(
        "projects_embedded",
        &[
            (
                "common.ts",
                "const typeDefs = gql`\n  interface Node { id: ID }\n`;\n",
            ),
            ("a/.graphqlrc", config),
            (
                "a/s.graphql",
                "type Query { me: User }\ntype User implements Node { id: ID a: Int }\n",
            ),
            ("a/q.tsx", "const id = 1;\ngql`{ me { id a } }`;\n"),
            ("b/.graphqlrc", config),
            (
                "b/s.graphql",
                "type Query { me: User }\ntype User implements Node { id: ID b: Int }\n",
            ),
            ("b/q.tsx", "gql`{ me { id b } }`;\n"),
        ],
    ));
    let expected = [
        "a/q.tsx:2",
        "a/s.graphql:2",
        "b/q.tsx:1",
        "b/s.graphql:2",
        "common.ts:2",
    ];
    for (path, needle) in [
        ("a/q.tsx", "id a"),
        ("common.ts", "id:"),
        ("b/s.graphql", "id:"),
    ] {
        let renamed = opened.rename(path, needle, "key").unwrap();
        assert_eq!(opened.shown(&renamed.edits), expected);
        assert!(renamed.maybe.is_empty() && renamed.shared.is_empty());
    }
    let renamed = opened.rename("a/q.tsx", "me ", "viewer").unwrap();
    assert_eq!(opened.shown(&renamed.edits), ["a/q.tsx:2", "a/s.graphql:1"]);
}
