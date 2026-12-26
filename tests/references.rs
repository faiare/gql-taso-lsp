//! 参照と、同じ名前の強調。

use std::sync::atomic::AtomicBool;

use gql_taso_lsp::declarations::Place;
use gql_taso_lsp::references::{References, find, find_in_file};
use serde_json::{Value, json};

use client::{Client, at, project};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;
use support::Project;

fn searched(project: &Project) -> References {
    let origin = project.origin();
    let occurrence = origin.at(project.offset).expect("カーソルに名前がない");
    find(&origin, occurrence, &AtomicBool::new(false)).unwrap()
}

fn all(found: &References) -> Vec<Place> {
    let mut places = [&*found.declarations, &found.references].concat();
    places.sort_unstable();
    places
}

/// `«…»` のすべてが、ちょうど見つかる。どの所から尋ねても同じ。
fn check(files: &[(&str, &str)]) {
    let project = Project::new(files);
    let found = searched(&project);
    let (shown, expected) = (project.shown(&all(&found)), project.shown(&project.places));
    assert_eq!(shown, expected);
    assert_eq!(all(&found), project.places);
    assert!(found.maybe.is_empty(), "{:?}", project.shown(&found.maybe));
    for place in &project.places {
        let moved = files.iter().map(|(name, source)| {
            let mut text = source.replace("$0", "");
            if support::path(name) == *place.path {
                // `«` の後ろの位置に、印を置き直す。
                let ranges = support::marked(source).ranges;
                let nth = ranges
                    .iter()
                    .position(|range| *range == place.range)
                    .unwrap();
                let (at, mark) = text.match_indices('«').nth(nth).unwrap();
                text.insert_str(at + mark.len(), "$0");
            }
            (*name, text)
        });
        let moved: Vec<(&str, String)> = moved.collect();
        let moved: Vec<_> = moved.iter().map(|(name, text)| (*name, &**text)).collect();
        let again = Project::new(&moved);
        assert_eq!(all(&searched(&again)), project.places);
    }
}

#[test]
fn types_are_found_everywhere() {
    check(&[
        (
            "s.graphql",
            "schema { query: Query }
type Query { user: «User» users: [«User»!]! node: Node }
type «$0User» implements Node { id: ID! user: Int }
extend type «User» { name: String }
interface Node { id: ID! }
union Found = «User» | Post
type Post { id: ID! }",
        ),
        (
            "q.graphql",
            "query User($user: Int) { node { ... on «User» { id } ...User } }
fragment User on «User» { user }
# User",
        ),
    ]);
}

/// interface のフィールドと、それを実装する型の同じ名前のフィールドは、1 つのもの。
#[test]
fn fields_are_found_as_a_family() {
    check(&[
        (
            "s.graphql",
            "interface Node { «$0id»: ID! }
interface Named implements Node { «id»: ID! name(id: Int): String }
type User implements Named & Node { «id»: ID! name(id: Int): String }
type Post implements Other & Node { «id»: ID! }
interface Other { «id»: ID! }
type Alone { id: ID! }
union Found = User | Alone
type Query { id: ID node: Node found: Found alone: Alone other: Other }",
        ),
        (
            "q.graphql",
            "{ id node { «id» me: «id» id: __typename } alone { id } other { «id» }
  found { ... on User { «id» name(id: 1) } ... on Alone { id } } }",
        ),
    ]);
}

#[test]
fn arguments_are_found_as_a_family() {
    check(&[
        (
            "s.graphql",
            "interface A { f(«$0x»: Int): Int g(x: Int): Int }
type B implements A { f(«x»: Int, y: Int): Int g(x: Int): Int }
type Query { a: A b: B }
directive @d(x: Int) on FIELD",
        ),
        (
            "q.graphql",
            "{ a { f(«x»: 1) g(x: 1) } b { f(y: 2, «x»: 1) @d(x: 1) } }",
        ),
    ]);
    check(&[(
        "s.graphql",
        "directive @d(«$0x»: Int) on FIELD type Query { a(x: Int): Int } { a(x: 1) @d(«x»: 1) }",
    )]);
}

#[test]
fn inputs_values_directives_and_fragments_are_found() {
    check(&[(
        "s.graphql",
        "input F { «$0a»: E b: G not: F } input G { a: E }
type Query { q(f: F = {«a»: X}): Int }
query ($f: F = {b: {a: X}, not: {«a»: X}}) { q(f: {«a»: X}) }",
    )]);
    check(&[(
        "s.graphql",
        "enum E { «$0X» Y } enum G { X } type Query { q(e: E = «X», g: G = X, l: [E!]): Int }
query ($e: E = «X») { q(e: «X», g: X, l: [Y, «X»]) }",
    )]);
    check(&[(
        "s.graphql",
        "directive @«$0d» on FIELD | OBJECT extend directive @«d» @x
type Query @«d» { d: Int } { d @«d» }",
    )]);
    check(&[
        (
            "a.graphql",
            "fragment «$0F» on Query { a } query F { ...«F» }",
        ),
        ("b.graphql", "{ ...«F» ... on F { a } }"),
    ]);
}

/// フラグメントでつながる操作の変数は 1 つのもの。使わないフラグメントでは、つながらない。
#[test]
fn variables_are_found_through_fragments() {
    check(&[
        (
            "f.graphql",
            "fragment F on Query { a(x: $«$0v») ...G }
fragment G on Query { b(x: {y: [$«v»]}) }
fragment Apart on Query { c }",
        ),
        (
            "q.graphql",
            "query A($«v»: Int = 1) { ...F @include(if: $«v») }
query B($«v»: Int) { ...G ...Apart }
query C($v: Int) { ...Apart a(x: $v) }",
        ),
        ("other.graphql", "fragment H on Query { a(x: $v) }"),
    ]);
}

/// 結果の同じ所に入る別名だけ。
#[test]
fn aliases_are_found_in_one_place_of_the_result() {
    check(&[(
        "q.graphql",
        "{ «$0x»: a { x: b } ... { «x»: a { c } } x } query Q { x: a }",
    )]);
    check(&[("q.graphql", "query «$0Q» { a } query Q { b }")]);
}

/// 持ち主の分からない名前は、確かなものに混ぜない。
#[test]
fn unclear_names_are_kept_apart() {
    let project = Project::new(&[
        (
            "s.graphql",
            "type Query { user: User } type User { $0id: ID! } type Post { id: ID! }",
        ),
        (
            "q.graphql",
            "{ user { id } nope { «id» } }
fragment F on Unknown { «id» }
fragment G on Post { id }",
        ),
        // 誤りで読み飛ばした所。
        ("z.graphql", "{ user { id } } ) «id» # id"),
    ]);
    let found = searched(&project);
    assert_eq!(project.shown(&found.maybe), project.shown(&project.places));
    assert_eq!(found.maybe, project.places);
    assert_eq!(found.references.len(), 2);
    // 尋ねた名前の指すものが分からない。
    let unknown = Project::new(&[("q.graphql", "{ nope { $0id } }")]);
    assert_eq!(searched(&unknown), References::default());
}

/// Apollo Federation の、選択を書く文字列。
#[test]
fn selections_in_strings_are_reported() {
    let project = Project::new(&[(
        "s.graphql",
        r#"type User @key(fields: «"id org { id }"») @log(name: "org") {
  id: ID! $0org: Org
  posts: [Post] @provides(fields: "org { id }")
  total: Int @requires(fields: «"{ org { id } }"») @other(fields: [«"org"», "id"])
}
type Org @key(fields: "id") @key(fields: "org") { id: ID! org: Int }
type Post { org: Org }
directive @select(from: FieldSet) on OBJECT
type A @select(from: «"... on User { org }"») { a: Int }
scalar FieldSet"#,
    )]);
    let found = searched(&project);
    assert_eq!(
        project.shown(&found.strings),
        project.shown(&project.places)
    );
    assert!(found.maybe.is_empty());
}

#[test]
fn a_cancelled_search_has_no_answer() {
    let project = Project::new(&[("q.graphql", "type $0A { a: Int } query ($a: Int) { a }")]);
    let origin = project.origin();
    let occurrence = origin.at(project.offset).unwrap();
    assert!(find(&origin, occurrence, &AtomicBool::new(true)).is_none());
}

#[test]
fn only_the_same_file_is_highlighted() {
    let project = Project::new(&[
        (
            "a.graphql",
            "fragment F on Query { a(x: $«$0v») } query A($«v»: Int) { ...F }
fragment G on Query { a(x: $«v») }",
        ),
        ("b.graphql", "query B($v: Int) { ...F ...G }"),
    ]);
    let origin = project.origin();
    let found = find_in_file(&origin, origin.at(project.offset).unwrap());
    assert_eq!(all(&found), project.places);
    assert_eq!(found.declarations.len(), 1);
}

#[test]
fn places_are_answered_over_lsp() {
    let schema = "type Query { user: User }\n\"あ\" type User { user: User }\n";
    let query = "# あ\n{ user { user { user } } }";
    let root = project("references", &[("s.graphql", schema), ("q.graphql", query)]);
    let path = root.join("s.graphql");
    let mut client = Client::open(&root, &json!({}));
    let asked = |line, column, declaration: bool| {
        let mut params = at(&path, line, column);
        params["context"] = json!({"includeDeclaration": declaration});
        params
    };
    let places = |found: &Value| {
        let places = found.as_array().unwrap().iter();
        let places = places.map(|place| {
            let (uri, start) = (place["uri"].as_str().unwrap(), &place["range"]["start"]);
            let name = uri.rsplit('/').next().unwrap();
            format!("{name}:{}:{}", start["line"], start["character"])
        });
        places.collect::<Vec<_>>()
    };
    let found = client.request("textDocument/references", &asked(1, 17, false));
    assert_eq!(places(&found), ["q.graphql:1:9", "q.graphql:1:16"]);
    let found = client.request("textDocument/references", &asked(1, 17, true));
    assert_eq!(
        places(&found),
        ["q.graphql:1:9", "q.graphql:1:16", "s.graphql:1:16"]
    );
    let found = client.request("textDocument/references", &asked(0, 11, true));
    assert_eq!(found, Value::Null);

    let found = client.request("textDocument/documentHighlight", &at(&path, 1, 10));
    let found = found.as_array().unwrap().iter();
    let found: Vec<_> = found
        .map(|it| (it["range"]["start"]["line"].clone(), it["kind"].clone()))
        .collect();
    let expected = [(0, 2), (1, 3), (1, 2)];
    assert_eq!(
        found,
        expected.map(|(line, kind)| (json!(line), json!(kind)))
    );
}
