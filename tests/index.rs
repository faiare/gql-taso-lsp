//! 宣言の要約と、重ねたスキーマ。

use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{BUILTIN, BUILTIN_SOURCE, Index, META_SOURCE, TypeEntry};
use gql_taso_lsp::syntax::ast::{OperationKind, TypeKind};

mod support;
use support::{index, parse, path, schema};

fn names(entry: Option<&TypeEntry>) -> Vec<String> {
    let fields = entry.into_iter().flat_map(TypeEntry::fields);
    fields.map(|(_, field)| field.name.to_string()).collect()
}

#[test]
fn builtin_declarations_are_valid() {
    for source in [BUILTIN_SOURCE, META_SOURCE] {
        assert_eq!(parse(source).errors, []);
    }
    let schema = schema("type A { a: Int }");
    assert!(schema.ty("String").unwrap().is_builtin());
    assert_eq!(schema.directive("skip")[0].path.to_str(), Some(BUILTIN));
    assert_eq!(schema.types().count(), 14);
    assert!(schema.is_closed());
}

#[test]
fn types_are_the_sum_of_definitions_and_extensions() {
    let index = index(&[
        ("a.graphql", "extend type User { age: Int }"),
        (
            "b.graphql",
            "type User implements Node { id: ID! }\ninterface Node { id: ID! }",
        ),
        (
            "c.graphql",
            "type User { id: String } union Any = User | Post",
        ),
    ]);
    let schema = index.schema(&path("query.graphql"));
    let user = schema.ty("User").unwrap();
    assert_eq!(names(Some(user)), ["age", "id", "id"]);
    assert_eq!(user.definitions().count(), 2);
    assert_eq!(*user.main().path, *path("b.graphql"));
    assert_eq!(schema.fields_named("User", "id").count(), 2);
    assert_eq!(schema.implementers("Node"), ["User".into()]);
    assert_eq!(schema.possible_types("Node"), [&"User".into()]);
    assert_eq!(
        schema.possible_types("Any"),
        [&"Post".into(), &"User".into()]
    );
}

#[test]
fn references_are_written_back() {
    let schema =
        schema("type A { a(b: [[Int!]]! = [], c: ID!): [A!]! @deprecated(reason: \"\\u3042\") }");
    let (_, field) = schema.field("A", "a").unwrap();
    assert_eq!(field.ty.as_ref().unwrap().to_string(), "[A!]!");
    assert_eq!(
        field.arguments[0].ty.as_ref().unwrap().to_string(),
        "[[Int!]]!"
    );
    assert_eq!(field.deprecated.as_deref(), Some("あ"));
    let required: Vec<_> = field
        .arguments
        .iter()
        .map(|input| input.is_required())
        .collect();
    assert_eq!(required, [false, true]);
}

#[test]
fn roots_follow_the_schema_definition() {
    let root = |source: &str, kind| schema(source).root(kind).map(ToString::to_string);
    let types = "type Query { a: Int } type Root { a: Int } type Mutation { b: Int }";
    assert_eq!(root(types, OperationKind::Query).unwrap(), "Query");
    assert_eq!(root(types, OperationKind::Subscription), None);
    let defined = format!("{types} schema {{ query: Root }}");
    assert_eq!(root(&defined, OperationKind::Query).unwrap(), "Root");
    assert_eq!(root(&defined, OperationKind::Mutation), None);
    let extended = format!("{types} extend schema @link(url: \"\")");
    assert_eq!(
        root(&extended, OperationKind::Mutation).unwrap(),
        "Mutation"
    );
}

#[test]
fn unwritten_fields_can_be_selected() {
    let schema = schema("type Query { a: Int } type A { a: Int } input I { a: Int }");
    let has = |owner, name| schema.field(owner, name).is_some();
    assert!(has("Query", "__schema") && has("Query", "__type") && has("Query", "__typename"));
    assert!(has("A", "__typename") && !has("A", "__schema"));
    assert!(!has("I", "__typename") && !has("None", "__typename"));
}

#[test]
fn unknown_names_are_certain_only_in_closed_schemas() {
    assert!(schema("type A @deprecated { a: Int }").is_closed());
    assert!(!schema("type A { a: Int @paginate }").is_closed());
    assert!(schema("directive @x on OBJECT type A @x { a: Int }").is_closed());
    assert!(!schema("type A { a: Int").is_closed());
    // クエリの側のディレクティブは関わらない。
    assert!(schema("type A { a: Int } { a @live }").is_closed());
    assert!(schema("{ a }").is_empty());
}

#[test]
fn changes_reach_only_their_project() {
    let mut index = index(&[("a.graphql", "type A { a: Int }")]);
    let before = index.schema(&path("a.graphql")).clone();
    index.set(&path("b.graphql"), Default::default());
    index.apply([("/other/c.graphql".into(), Some(Default::default()))]);
    let summary = gql_taso_lsp::index::summarize(&parse("type C { c: Int }"));
    index.set("/other/c.graphql".as_ref(), summary);
    assert!(index.schema(&path("a.graphql")).ty("C").is_none());
    assert!(index.schema("/other/x.graphql".as_ref()).ty("C").is_some());
    // 保存していない文書は、初めの作業フォルダーのもの。
    assert!(index.schema("untitled".as_ref()).ty("A").is_some());
    index.apply([(path("a.graphql"), None)]);
    assert!(index.schema(&path("a.graphql")).ty("A").is_none());
    assert!(before.ty("A").is_some());
    assert!(index.file(&path("b.graphql")).is_some() && index.file(&path("a.graphql")).is_none());
    assert!(Index::default().schema("/a".as_ref()).is_empty());
    // 相対パスの作業フォルダー。
    let relative = Index::new(Folders::new(["p"]), Vec::new());
    assert!(relative.schema("p/a.graphql".as_ref()).is_empty());
    assert!(relative.schema("untitled".as_ref()).is_empty());
}

#[test]
fn kinds_are_remembered() {
    let schema = schema("enum E { A B } input I { a: E = A }");
    assert_eq!(schema.ty("E").unwrap().kind(), TypeKind::Enum);
    assert!(schema.value("E", "B").is_some());
    assert!(schema.input("I", "a").unwrap().1.default.is_some());
}
