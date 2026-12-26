//! 定義へ移動。

use gql_taso_lsp::declarations::{declarations, implementations, type_declarations};
use serde_json::json;

use client::{Client, project};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;
use support::Project;

const SCHEMA: &str = "type Query { user(id: ID!): User }
type User { id: ID! role: Role }
extend type User { age: Int }
enum Role { ADMIN }
input Filter { role: Role }
directive @log(level: Int) on FIELD
";

/// カーソルの名前の宣言。`ファイル:行:名前` の形。
fn defined(source: &str) -> Vec<String> {
    let project = Project::new(&[("schema.graphql", SCHEMA), ("q.graphql", source)]);
    let origin = project.origin();
    let found = declarations(origin.at(project.offset).unwrap(), &origin);
    project.shown(&found)
}

#[test]
fn every_kind_of_name_leads_to_its_declaration() {
    for (source, expected) in [
        ("{ us$0er { id } }", "schema.graphql:0:user"),
        ("{ user(i$0d: 1) { id } }", "schema.graphql:0:id"),
        ("{ user { a$0ge } }", "schema.graphql:2:age"),
        ("fragment F on Us$0er { id }", "schema.graphql:1:User"),
        ("{ user @l$0og { id } }", "schema.graphql:5:log"),
        ("{ user @log(le$0vel: 1) { id } }", "schema.graphql:5:level"),
        (
            "query ($r: Role = AD$0MIN) { user { id } }",
            "schema.graphql:3:ADMIN",
        ),
        (
            "query ($f: Filter = {ro$0le: ADMIN}) { user { id } }",
            "schema.graphql:4:role",
        ),
        ("{ ...$0F }\nfragment F on User { id }", "q.graphql:1:F"),
        (
            "query A($a: ID) { a }\nquery B(\n$a: ID) { user(id: $$0a) { id } }",
            "q.graphql:2:a",
        ),
    ] {
        assert_eq!(defined(source), [expected], "{source}");
    }
    for source in ["{ no$0ne }", "{ user { __type$0name } }"] {
        assert!(defined(source).is_empty(), "{source}");
    }
}

/// `extend` の後の名前から、元の定義へ。定義がなければ、`extend` のそれぞれへ。
#[test]
fn extensions_lead_to_the_definition() {
    assert_eq!(
        defined("extend type Us$0er { x: Int }"),
        ["schema.graphql:1:User"]
    );
    let source = "extend type No$0ne { x: Int }\nextend type None { y: Int }";
    assert_eq!(defined(source), ["q.graphql:0:None", "q.graphql:1:None"]);
}

/// 同じ名前の操作と別名は、尋ねられたものだけ。
#[test]
fn names_that_are_not_shared_lead_to_themselves() {
    let source = "query A { x: a }\nquery B { $0x: a }";
    assert_eq!(defined(source), ["q.graphql:1:x"]);
}

#[test]
fn variables_in_fragments_lead_to_the_operations() {
    let project = Project::new(&[
        ("schema.graphql", SCHEMA),
        (
            "f.graphql",
            "fragment F on Query { user(id: $i$0d) { id } }\nfragment G on Query { ...F }",
        ),
        (
            "a.graphql",
            "query A(«$id»: ID!) { ...G }\nquery Other($id: ID!) { user(id: $id) { id } }",
        ),
        (
            "b.graphql",
            "query B(\n«$id»: ID!) { ...F }\nquery C { ...F }",
        ),
    ]);
    let origin = project.origin();
    let occurrence = origin.at(project.offset).unwrap();
    let found = declarations(occurrence, &origin);
    assert_eq!(project.shown(&found), ["a.graphql:0:id", "b.graphql:1:id"]);
    assert_eq!(found.len(), project.places.len());
    // `ID` は初めからある型。
    assert_eq!(type_declarations(occurrence, &origin).len(), 1);
}

const ANIMALS: &str = "interface Animal { name: String owner: User }
interface Pet implements Animal { name: String owner: User }
type Dog implements Pet & Animal { name: String owner: User }
type Cat implements Animal { name: String owner: User }
union Found = Dog | User
type User { id: ID! kind(of: Kind): Kind }
enum Kind { A }
input Filter { kind: Kind not: Filter }
type Query { find(by: Filter): Found animals: [Animal!]! }
";

fn at(
    source: &str,
    find: impl Fn(&Project) -> Vec<gql_taso_lsp::declarations::Place>,
) -> Vec<String> {
    let project = Project::new(&[("s.graphql", ANIMALS), ("q.graphql", source)]);
    let found = find(&project);
    let shown = project.shown(&found).into_iter();
    shown.map(|place| place.replace("s.graphql:", "")).collect()
}

#[test]
fn values_lead_to_their_types() {
    for (source, expected) in [
        ("{ fi$0nd { id } }", "4:Found"),
        ("{ x$0: animals { name } }", "0:Animal"),
        ("{ find(b$0y: {}) { id } }", "7:Filter"),
        ("{ find(by: {no$0t: {}}) { id } }", "7:Filter"),
        ("{ find(by: {kind: $0A}) { id } }", "6:Kind"),
        ("query ($a: [Kind!] = $$0a) { a }", "6:Kind"),
        ("fragment $0F on Dog { name }", "2:Dog"),
        ("fragment F on D$0og { name }", "2:Dog"),
        ("query Q($a: Filter) { find(by: $$0a) { id } }", "7:Filter"),
    ] {
        let found = at(source, |project| {
            let origin = project.origin();
            type_declarations(origin.at(project.offset).unwrap(), &origin)
        });
        assert_eq!(found, [expected], "{source}");
    }
}

#[test]
fn interfaces_and_unions_lead_to_their_types() {
    for (source, expected) in [
        (
            "{ animals { ... on Ani$0mal { name } } }",
            vec!["1:Pet", "2:Dog", "3:Cat"],
        ),
        ("{ animals { na$0me } }", vec!["1:name", "2:name", "3:name"]),
        ("fragment F on P$0et { name }", vec!["2:Dog"]),
        ("fragment F on Fou$0nd { name }", vec!["2:Dog", "5:User"]),
        // 中身のある宣言は、自分の実装でもある。
        ("fragment F on D$0og { name }", vec!["2:Dog"]),
        ("fragment F on Dog { na$0me }", vec!["2:name"]),
        ("query ($a: Ki$0nd) { a }", vec![]),
        ("{ animals { no$0ne } }", vec![]),
    ] {
        let found = at(source, |project| {
            let origin = project.origin();
            let occurrence = origin.at(project.offset).unwrap();
            implementations(occurrence.symbol, origin.schema())
        });
        assert_eq!(found, expected, "{source}");
    }
}

#[test]
fn every_way_to_move_is_answered_over_lsp() {
    let query = "{ animals { name } }";
    let root = project("moves", &[("s.graphql", ANIMALS), ("q.graphql", query)]);
    let path = root.join("q.graphql");
    for has_links in [false, true] {
        let support = json!({"linkSupport": has_links});
        let declared = json!({"textDocument": {
            "typeDefinition": support, "implementation": support,
        }});
        let mut client = Client::open(&root, &declared);
        for (method, column, expected) in [
            ("textDocument/typeDefinition", 3, vec![0]),
            ("textDocument/implementation", 13, vec![1, 2, 3]),
        ] {
            let found = client.request(method, &client::at(&path, 0, column));
            let name = if has_links { "targetRange" } else { "range" };
            let lines = found.as_array().unwrap().iter();
            let lines: Vec<_> = lines.map(|it| it[name]["start"]["line"].clone()).collect();
            assert_eq!(lines, expected, "{method}");
        }
    }
}

#[test]
fn places_are_sent_in_the_form_the_client_accepts() {
    let query = "# あ\n{ user { id } }";
    let root = project("definition", &[("s.graphql", SCHEMA), ("q.graphql", query)]);
    let path = root.join("q.graphql");
    let mut client = Client::open(&root, &json!({}));
    assert_eq!(client.defined(&path, (1, 3)), [("s.graphql".into(), 0)]);
    assert_eq!(client.definition(&path, (0, 0)), json!(null));
    let links = json!({"textDocument": {"definition": {"linkSupport": true}}});
    let mut client = Client::open(&root, &links);
    let found = client.definition(&path, (1, 9));
    assert_eq!(found[0]["targetRange"]["start"]["line"], 1);
    assert_eq!(found[0]["originSelectionRange"]["start"]["character"], 9);
    // 初めからある型は、開いて見せられない。
    assert_eq!(
        client.definition(&root.join("s.graphql"), (1, 17)),
        json!([])
    );
}
