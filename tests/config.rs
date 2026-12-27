//! 設定のあるプロジェクトの、ファイルの割り当てと読み直し。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::index::{Index, Role, summarize};
use gql_taso_lsp::project::{is_ignored, load, reload};

mod support;
use support::{fixture, parse, relative};

/// `files` の書かれた、新しいディレクトリ。
fn root(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("config");
    let root = root.join(name);
    fs::remove_dir_all(&root).ok();
    fs::create_dir_all(&root).unwrap();
    for (name, text) in files {
        write(&root.join(name), text);
    }
    root
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn open(root: &Path) -> Index {
    load(Folders::new([root]), |_, _| {})
}

/// サーバーと同じ手順で、`paths` を読み直す。
fn update(index: &mut Index, paths: &[PathBuf]) -> bool {
    let reloaded = reload(index, &paths.iter().cloned().collect::<HashSet<_>>());
    match reloaded.configs {
        Some(configs) => {
            index.set_configs(configs, reloaded.files);
            true
        }
        None => index.apply(reloaded.files),
    }
}

/// `path` から見える、型 `name` のフィールド。
fn fields(index: &Index, path: &Path, name: &str) -> Vec<String> {
    let entry = index.schema(path).ty(name);
    let fields = entry.into_iter().flat_map(|entry| entry.fields());
    fields.map(|(_, field)| field.name.to_string()).collect()
}

/// `path` と同じスキーマを使うファイル。
fn neighbors(index: &Index, root: &Path, path: &str) -> Vec<String> {
    let own = index.schemas(&root.join(path));
    let found = index.files().map(|(path, _)| path).filter(|path| {
        let schemas = index.schemas(path);
        let mut schemas = schemas.iter();
        schemas.any(|other| own.iter().any(|own| Arc::ptr_eq(own.schema, other.schema)))
    });
    found.map(|path| relative(root, path)).collect()
}

#[test]
fn projects_of_a_monorepo_do_not_mix() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/monorepo");
    let index = fixture("monorepo");
    let (shop, admin) = (root.join("apps/shop"), root.join("apps/admin"));
    let query = |app: &Path, name: &str| app.join("src").join(name);
    let cart = query(&shop, "cart.graphql");
    let users = query(&admin, "users.graphql");
    assert_eq!(fields(&index, &cart, "User"), ["id", "cart"]);
    assert_eq!(
        fields(&index, &users, "User"),
        ["id", "role", "lastLoginAt"]
    );
    for path in [&cart, &users] {
        let schema = index.schema(path);
        assert!(schema.is_configured() && schema.is_closed());
        assert!(schema.ty("DateTime").is_some());
        assert_eq!(schema.ty("User").unwrap().parts().len(), 1);
        assert_eq!(index.role(path), Role::Document);
    }
    assert!(index.schema(&users).ty("Product").is_none());
    assert!(index.schema(&users).fragment("ProductItem").is_empty());
    // `documents` に当たらない、新しいファイルも、近い設定のスキーマで答える。
    let new = shop.join("new.graphql");
    assert_eq!(fields(&index, &new, "User"), ["id", "cart"]);
    assert_eq!(index.role(&new), Role::Nearby);
    // 共通のスキーマからは、どちらのプロジェクトも見える。
    let shared = "packages/shared/scalars.graphql";
    assert_eq!(index.role(&root.join(shared)), Role::Schema);
    assert_eq!(neighbors(&index, &root, shared).len(), 5);
    let own = [
        "apps/admin/schema.graphql",
        "apps/admin/src/users.graphql",
        shared,
    ];
    assert_eq!(
        neighbors(&index, &root, "apps/admin/src/users.graphql"),
        own
    );
    // どの設定にも当たらない所は、設定のないプロジェクト。
    let other = root.join("docs/a.graphql");
    assert!(!index.schema(&other).is_configured() && index.schema(&other).is_empty());
}

#[test]
fn the_nearest_config_decides() {
    let root = root(
        "nearest",
        &[
            (
                ".graphqlrc",
                "schema: a.graphql\ndocuments: '**/q.graphql'\ninclude: '**/*.graphql'",
            ),
            ("a.graphql", "type A { a: Int }"),
            ("b/.graphqlrc.json", r#"{"schema": "b.graphql"}"#),
            ("b/codegen.yml", "schema: ../a.graphql"),
            ("b/b.graphql", "type B { b: Int }"),
            (
                "c/package.json",
                r#"{"graphql": {"schema": "../d/public.graphql"}}"#,
            ),
            ("d/codegen.yml", "schema: d.graphql"),
            ("d/d.graphql", "type D { d: Int }"),
            ("d/q.graphql", "fragment Inner on D { d }"),
            ("d/public.graphql", "type P { p: Int }"),
            ("e/graphql.config.ts", "export default {}"),
            ("f/graphql.config.ts", "export default {}"),
            ("f/codegen.json", r#"{"schema": ["../b/b.graphql"]}"#),
        ],
    );
    let index = open(&root);
    let has = |path: &str, name: &str| index.schema(&root.join(path)).ty(name).is_some();
    assert!(has("x.graphql", "A") && !has("x.graphql", "B"));
    assert!(has("b/x/y.graphql", "B") && !has("b/x/y.graphql", "A"));
    assert!(has("c/x.graphql", "P") && has("d/x.graphql", "D"));
    assert!(!has("d/x.graphql", "P"));
    // ほかの設定がスキーマとして指すファイルは、近い設定が指していなければ、そちらのもの。
    assert!(has("d/public.graphql", "P") && !has("d/public.graphql", "D"));
    // 内側に設定のある所のファイルは、外側の `documents` に当たっても、内側だけのもの。
    assert!(
        index
            .schema(&root.join("q.graphql"))
            .fragment("Inner")
            .is_empty()
    );
    assert_eq!(
        index
            .schema(&root.join("d/x.graphql"))
            .fragment("Inner")
            .len(),
        1
    );
    // 読めない設定の所でも、外側の設定がはっきり指していれば、外側のもの。
    assert!(has("e/x.graphql", "A"));
    // 同じ所に読めるものがあれば、それを使う。
    assert!(has("f/x.graphql", "B"));

    // 外側の設定が指していなければ、どのスキーマかは分からない。
    write(&root.join(".graphqlrc"), "schema: a.graphql");
    let index = open(&root);
    assert!(index.schema(&root.join("x.graphql")).ty("A").is_some());
    let unknown = index.schema(&root.join("e/x.graphql"));
    assert!(unknown.is_empty() && !unknown.is_configured());
}

#[test]
fn several_projects_of_one_config_are_told_apart() {
    let config = "projects:
  z:
    schema: z.graphql
    documents: src/**/*.graphql
    exclude: src/a/**
  a:
    schema: [a.graphql, common.graphql]
    documents: src/a/*.graphql
  rest:
    schema: common.graphql
    include: other/**
";
    let root = root(
        "several",
        &[
            ("graphql.config.yml", config),
            ("z.graphql", "type Z { z: Int }"),
            ("a.graphql", "type A { a: Int }"),
            ("common.graphql", "type C { c: Int }"),
            ("src/z.graphql", "{ z }"),
            ("src/a/a.graphql", "{ a }"),
        ],
    );
    let index = open(&root);
    let types = |path: &str| {
        let schema = index.schema(&root.join(path));
        ["A", "C", "Z"].map(|name| schema.ty(name).is_some())
    };
    assert_eq!(types("src/z.graphql"), [false, false, true]);
    assert_eq!(types("src/a/a.graphql"), [true, true, false]);
    assert_eq!(types("other/x/y.graphql"), [false, true, false]);
    assert_eq!(types("common.graphql"), [true, true, false]);
    // どれにも当たらなければ、公式の実装と同じく、範囲を決めていない初めのもの。
    assert_eq!(types("x.graphql"), [true, true, false]);
    let near = neighbors(&index, &root, "common.graphql");
    assert_eq!(near, ["a.graphql", "common.graphql", "src/a/a.graphql"]);
}

#[test]
fn files_outside_the_folder_are_read_when_they_are_named() {
    let root = root(
        "outside",
        &[
            ("schema.graphql", "type Out { a: Int }"),
            ("other/b.graphql", "type Other { a: Int }"),
            ("other/node_modules/c.graphql", "type Skipped { a: Int }"),
            ("fragments/f.graphql", "fragment F on Out { a }"),
            (
                "app/.graphqlrc",
                "schema: [../schema.graphql, '../other/**/*.graphql', node_modules/x/*.graphql]
documents: ../fragments/*.graphql",
            ),
            ("app/node_modules/x/x.graphql", "type Dependency { a: Int }"),
            ("app/node_modules/y/y.graphql", "type Unnamed { a: Int }"),
        ],
    );
    let app = root.join("app");
    let mut index = open(&app);
    let query = app.join("q.graphql");
    let schema = index.schema(&query);
    for (name, expected) in [
        ("Out", true),
        ("Other", true),
        ("Dependency", true),
        ("Skipped", false),
        ("Unnamed", false),
    ] {
        assert_eq!(schema.ty(name).is_some(), expected, "{name}");
    }
    assert!(schema.is_closed());
    assert!(!schema.fragment("F").is_empty());
    // 外のファイルを開いても、同じスキーマで答える。
    assert!(
        index
            .schema(&root.join("schema.graphql"))
            .ty("Dependency")
            .is_some()
    );
    let watched = index.layout().watched().into_iter();
    let watched: Vec<_> = watched
        .map(|watched| (watched.directory, watched.is_deep))
        .collect();
    let expected = [
        (root.clone(), false),
        (app.join("node_modules/x"), true),
        (root.join("fragments"), true),
        (root.join("other"), true),
    ];
    assert_eq!(watched, expected);

    // 外のファイルの変更・追加・削除。
    write(&root.join("schema.graphql"), "type Changed { a: Int }");
    write(&root.join("other/d/n.graphql"), "type New { a: Int }");
    fs::remove_file(root.join("other/b.graphql")).unwrap();
    let changed = ["schema.graphql", "other/d/n.graphql", "other/b.graphql"];
    assert!(update(&mut index, &changed.map(|name| root.join(name))));
    let schema = index.schema(&query);
    assert!(schema.ty("Changed").is_some() && schema.ty("New").is_some());
    assert!(schema.ty("Out").is_none() && schema.ty("Other").is_none());
    // 共通のフラグメントは、指しているどのプロジェクトからも見える。
    write(
        &root.join("b/.graphqlrc"),
        "schema: b.graphql\ndocuments: ../fragments/*.graphql",
    );
    write(&root.join("b/b.graphql"), "type Out { a: Int }");
    let both = load(Folders::new([&app, &root.join("b")]), |_, _| {});
    for path in [&query, &root.join("b/q.graphql")] {
        assert_eq!(both.schema(path).fragment("F").len(), 1);
    }
    assert_eq!(neighbors(&both, &root, "fragments/f.graphql").len(), 5);
    // 指していないファイルは、読まない。
    assert!(!update(&mut index, &[app.join("node_modules/y/y.graphql")]));
}

#[test]
fn missing_schemas_leave_the_project_open() {
    let root = root(
        "open",
        &[
            ("a.graphql", "type A { a: Int }"),
            ("q.graphql", "{ a"),
            (".graphqlrc", ""),
        ],
    );
    let closed = |schema: &str| {
        write(&root.join(".graphqlrc"), &format!("schema: {schema}"));
        let index = open(&root);
        let schema = index.schema(&root.join("q.graphql"));
        assert!(schema.is_configured() && !schema.has_all_fragments());
        assert!(schema.ty("A").is_some());
        schema.is_closed()
    };
    // クエリの書きかけは、スキーマには関わらない。
    assert!(closed("a.graphql"));
    assert!(closed("'[a-p].graphql'"));
    for schema in [
        "[a.graphql, none.graphql]",
        "[a.graphql, 'none/*.graphql']",
        "[a.graphql, 'http://localhost/graphql']",
        "'${SCHEMA:a.graphql}'",
        "[a.graphql, .graphqlrc]",
        "'*'",
    ] {
        assert!(!closed(schema), "{schema}");
    }
    // 読めない JSON。
    write(&root.join("api.json"), "{");
    assert!(!closed("[a.graphql, api.json]"));
    // introspection の型が使う `String` は、必ず入る。なければ、何かを除いた写し。
    write(&root.join("api.json"), r#"{"__schema": {"types": []}}"#);
    assert!(!closed("[a.graphql, api.json]"));
    let whole = r#"{"__schema": {"types": [{"kind": "SCALAR", "name": "String"}]}}"#;
    write(&root.join("api.json"), whole);
    assert!(closed("[a.graphql, api.json]"));
}

#[test]
fn introspection_results_are_found_by_name_or_by_config() {
    let json = |name: &str| {
        let types =
            ["String", name].map(|name| format!(r#"{{"kind": "SCALAR", "name": "{name}"}}"#));
        format!(r#"{{"__schema": {{"types": [{}]}}}}"#, types.join(", "))
    };
    let (a, b, c, d) = (json("A"), json("B"), json("C"), json("D"));
    let root = root(
        "introspection",
        &[
            ("schema.json", &a),
            ("x/api.introspection.json", &b),
            ("x/other.json", &c),
            ("y/tool.schema.json", r#"{"type": "object"}"#),
            ("z/schema.json", &d),
            ("z/z.graphql", "scalar Z"),
        ],
    );
    let has = |index: &Index, path: &str| {
        let schema = index.schema(&root.join(path));
        ["A", "B", "C", "D"].map(|name| schema.ty(name).is_some())
    };
    let mut index = open(&root);
    assert_eq!(index.files().count(), 4);
    assert_eq!(has(&index, "q.graphql"), [true, true, false, true]);
    assert!(index.schema(&root.join("q.graphql")).is_closed());

    // 設定があれば、指しているものだけ。
    write(&root.join("x/.graphqlrc"), "schema: other.json");
    write(&root.join("z/.graphqlrc"), "schema: '**/*.graphql'");
    let configs = ["x/.graphqlrc", "z/.graphqlrc"].map(|name| root.join(name));
    assert!(update(&mut index, &configs));
    assert_eq!(has(&index, "x/q.graphql"), [false, false, true, false]);
    assert_eq!(has(&index, "z/q.graphql"), [false; 4]);
    assert_eq!(has(&index, "q.graphql"), [true, false, false, false]);

    // 中身が introspection でなくなった。
    write(&root.join("schema.json"), "{}");
    assert!(update(&mut index, &[root.join("schema.json")]));
    assert_eq!(has(&index, "q.graphql"), [false; 4]);
}

#[test]
fn changes_of_configs_move_the_files() {
    let root = root(
        "moved",
        &[
            ("a/a.graphql", "type A { a: Int }"),
            ("b/b.graphql", "type B { b: Int }"),
            ("package.json", r#"{"name": "a"}"#),
        ],
    );
    let mut index = open(&root);
    let has = |index: &Index| {
        let schema = index.schema(&root.join("a/q.graphql"));
        ["A", "B"].map(|name| schema.ty(name).is_some())
    };
    assert_eq!(has(&index), [true, true]);
    let config = root.join("a/.graphqlrc.yml");
    let mut change = |text: Option<&str>| {
        match text {
            Some(text) => write(&config, text),
            None => fs::remove_file(&config).unwrap(),
        }
        let is_changed = update(&mut index, std::slice::from_ref(&config));
        (is_changed, has(&index))
    };
    assert_eq!(change(Some("schema: a.graphql")), (true, [true, false]));
    assert_eq!(
        change(Some("schema: a.graphql # x")),
        (false, [true, false])
    );
    assert_eq!(
        change(Some("schema: ../b/*.graphql")),
        (true, [false, true])
    );
    // 読めない間は、設定のないもの。
    assert_eq!(change(Some("schema: [a.graphql")), (true, [true, true]));
    assert_eq!(change(Some("schema: a.graphql")), (true, [true, false]));
    assert_eq!(change(None), (true, [true, true]));
    // 関わりのない `package.json` の変更では、何も変わらない。
    write(&root.join("package.json"), r#"{"name": "b"}"#);
    assert!(!update(&mut index, &[root.join("package.json")]));
    // ディレクトリごと消えたとき。
    write(&config, "schema: a.graphql");
    assert!(update(&mut index, std::slice::from_ref(&config)));
    fs::remove_dir_all(root.join("a")).unwrap();
    assert!(update(&mut index, &[root.join("a")]));
    assert_eq!(index.layout().configs().len(), 0);
    assert_eq!(index.files().count(), 1);
}

/// クエリの編集では、スキーマの側を作り直さない。
#[test]
fn edits_reach_only_what_they_change() {
    let mut index = fixture("monorepo");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/monorepo/apps");
    let (shop, admin) = (root.join("shop/q.graphql"), root.join("admin/q.graphql"));
    let before = [&shop, &admin].map(|path| index.schema(path).clone());
    let ty =
        |index: &Index, path: &Path| std::ptr::from_ref(index.schema(path).ty("User").unwrap());
    let user = ty(&index, &shop);
    index.set(&shop, summarize(&parse("fragment New on User { id }")));
    assert_eq!(index.schema(&shop).fragment("New").len(), 1);
    assert_eq!(ty(&index, &shop), user);
    assert!(std::sync::Arc::ptr_eq(index.schema(&admin), &before[1]));
    // `documents` のファイルに書かれた型は、スキーマに入らない。
    index.set(&shop, summarize(&parse("type New { a: Int }")));
    assert!(index.schema(&shop).ty("New").is_none());
    let shared = root.with_file_name("packages/shared/scalars.graphql");
    index.set(&shared, summarize(&parse("scalar Date")));
    for path in [&shop, &admin] {
        assert!(index.schema(path).ty("Date").is_some());
        assert!(index.schema(path).ty("DateTime").is_none());
    }
}

#[test]
fn huge_and_broken_configs_are_harmless() {
    let many: String = (0..40_000)
        .map(|at| format!("  - s{at}.graphql\n"))
        .collect();
    let projects: String = (0..900)
        .map(|at| format!("  p{at}:\n    schema: d{at}/*.graphql\n    documents: q{at}/**\n"))
        .collect();
    let root = root(
        "huge",
        &[
            ("a/.graphqlrc", &format!("schema:\n{many}")),
            ("b/.graphqlrc", &format!("projects:\n{projects}")),
            ("b/d899/s.graphql", "type A { a: Int }"),
            ("c/.graphqlrc.json", &"[".repeat(1_000_000)),
            ("d/.graphqlrc.yml", &"- ".repeat(1_000_000)),
            (
                "e/codegen.yml",
                "schema: ['../../../../../../../../../../../nowhere/**/*.graphql']",
            ),
        ],
    );
    for at in 0..300 {
        write(
            &root.join(format!("a/s{at}.graphql")),
            &format!("type T{at} {{ a: Int }}"),
        );
    }
    let index = open(&root);
    let types = |path: &str| index.schema(&root.join(path)).types().count() - 13;
    assert_eq!(types("a/q.graphql"), 300);
    assert_eq!(types("b/q899/q.graphql"), 1);
    for path in ["c/q.graphql", "d/q.graphql"] {
        assert!(!index.schema(&root.join(path)).is_configured());
    }
    assert!(!index.schema(&root.join("e/q.graphql")).is_closed());
}

/// 手元のスキーマを指していない設定では、近くのスキーマを使うが、確かなものとはしない。
#[test]
fn nearby_schemas_are_used_when_the_config_names_none() {
    let root = root(
        "substitutes",
        &[
            ("schema.graphql", "type Root { a: Int }"),
            ("a/codegen.yml", ""),
            ("a/src/q.graphql", "{ a }"),
            ("a/src/client.graphql", "extend type Root { b: Int }"),
        ],
    );
    let query = root.join("a/src/q.graphql");
    let json = r#"{"__schema": {"types": []}}"#;
    write(&root.join("a/empty.json"), json);
    write(&root.join("a/broken.json"), "{");
    for (schema, expected) in [
        ("http://localhost/graphql", true),
        ("'${SCHEMA}'", true),
        ("none.graphql", true),
        ("'none/*.graphql'", true),
        ("broken.json", true),
        // 空でも、読めたスキーマは設定のとおりに使う。
        ("empty.json", false),
        ("[empty.json, 'http://localhost/graphql']", false),
    ] {
        let config = format!("schema: {schema}\ndocuments: src/q.graphql");
        write(&root.join("a/codegen.yml"), &config);
        let index = open(&root);
        let found = index.schema(&query);
        assert_eq!(found.ty("Root").is_some(), expected, "{schema}");
        assert_eq!(found.is_configured(), !expected, "{schema}");
        assert!(!expected || !found.is_closed(), "{schema}");
    }

    write(&root.join("a/codegen.yml"), "schema: http://x/graphql");
    let mut index = open(&root);
    // 足しただけの `extend` も合わせる。
    assert_eq!(fields(&index, &query, "Root"), ["b", "a"]);
    assert_eq!(index.role(&root.join("a/src/client.graphql")), Role::Schema);
    let near = neighbors(&index, &root, "schema.graphql");
    assert_eq!(near.len(), 3);
    assert_eq!(neighbors(&index, &root, "a/src/q.graphql"), near);
    // 元のファイルの側の答えは変わらない。
    assert!(index.schema(&root.join("schema.graphql")).is_closed());

    // 編集・追加・削除に追いつく。より近い所にできたら、そちらだけを使う。
    index.set(
        &root.join("schema.graphql"),
        summarize(&parse("type Root { c: Int }")),
    );
    assert_eq!(fields(&index, &query, "Root"), ["b", "c"]);
    let generated = root.join("a/graphql.schema.json");
    let types = r#"{"__schema": {"types": [{"kind": "SCALAR", "name": "Near"}]}}"#;
    write(&generated, types);
    assert!(update(&mut index, std::slice::from_ref(&generated)));
    assert!(index.schema(&query).ty("Near").is_some());
    assert_eq!(fields(&index, &query, "Root"), ["b"]);
    fs::remove_file(&generated).unwrap();
    assert!(update(&mut index, std::slice::from_ref(&generated)));
    assert_eq!(fields(&index, &query, "Root"), ["b", "c"]);
    // 設定の指すファイルができたら、それだけを使う。
    write(&root.join("a/codegen.yml"), "schema: own.graphql");
    write(&root.join("a/own.graphql"), "type Own { a: Int }");
    assert!(update(
        &mut index,
        &["a/codegen.yml", "a/own.graphql"].map(|name| root.join(name))
    ));
    let schema = index.schema(&query);
    assert!(schema.ty("Own").is_some() && schema.ty("Root").is_none());
    assert!(schema.is_configured() && schema.is_closed());
    fs::remove_file(root.join("a/own.graphql")).unwrap();
    assert!(update(&mut index, &[root.join("a/own.graphql")]));
    let schema = index.schema(&query);
    assert!(schema.ty("Root").is_some() && !schema.is_configured());
}

/// 代わりに使うスキーマに、別のアプリのものは混ぜない。
#[test]
fn nearby_schemas_of_other_projects_are_not_used() {
    let url = "schema: http://localhost/graphql";
    let root = root(
        "substitutes_apart",
        &[
            ("apps/a/codegen.yml", url),
            ("apps/a/schema.graphql", "type User { a: Int }"),
            ("apps/b/.graphqlrc", url),
            (
                "apps/b/graphql.schema.json",
                r#"{"__schema": {"types": [{"kind": "OBJECT", "name": "User", "fields": []}]}}"#,
            ),
            // 近くにスキーマのないもの。
            ("apps/c/codegen.yml", url),
            // 設定がスキーマを指すもの、設定がより近いもの、読めない設定のあるもの。
            ("apps/d/.graphqlrc", "schema: d.graphql"),
            ("apps/d/d.graphql", "type User { d: Int }"),
            ("apps/d/old.graphql", "type User { old: Int }"),
            ("apps/e/schema.graphql", "type User { e: Int }"),
            ("apps/e/web/codegen.yml", url),
            ("apps/f/codegen.ts", "export default { generates: {} }"),
            ("apps/f/schema.graphql", "type User { f: Int }"),
        ],
    );
    let mut index = open(&root);
    let user = |index: &Index, path: &str| {
        let path = root.join(path).join("q.graphql");
        let entry = index.schema(&path).ty("User");
        (
            entry.map(|entry| entry.parts().len()),
            fields(index, &path, "User"),
        )
    };
    assert_eq!(user(&index, "apps/a"), (Some(1), vec!["a".into()]));
    assert_eq!(user(&index, "apps/b"), (Some(1), vec![]));
    assert_eq!(user(&index, "apps/c"), (None, vec![]));
    assert_eq!(user(&index, "apps/d"), (Some(1), vec!["d".into()]));
    assert_eq!(user(&index, "apps/e/web"), (Some(1), vec!["e".into()]));
    // どのアプリのものでもないスキーマは、近くにないものだけが使う。
    write(&root.join("schema.graphql"), "type User { root: Int }");
    assert!(update(&mut index, &[root.join("schema.graphql")]));
    assert_eq!(user(&index, "apps/c"), (Some(1), vec!["root".into()]));
    assert_eq!(user(&index, "apps/a"), (Some(1), vec!["a".into()]));

    // 1 つの設定の中のプロジェクトも、`documents` のある所で分ける。
    let config = "projects:
  a: {schema: 'http://a/graphql', documents: 'a/src/**/*.graphql'}
  b: {schema: 'http://b/graphql', documents: 'b/src/**/*.graphql'}
  c: {schema: 'http://c/graphql', documents: 'c/src/**/*.graphql'}
";
    let root = self::root(
        "substitutes_projects",
        &[
            (".graphqlrc", config),
            ("a/schema.graphql", "type User { a: Int }"),
            ("b/schema.graphql", "type User { b: Int }"),
        ],
    );
    let index = open(&root);
    for (path, expected) in [("a", &["a"][..]), ("b", &["b"]), ("c", &[])] {
        let query = root.join(path).join("src/q.graphql");
        assert_eq!(fields(&index, &query, "User"), expected);
    }
}

fn indexed(index: &Index, root: &Path) -> Vec<String> {
    let files = index.files().map(|(path, _)| path);
    files.map(|path| relative(root, path)).collect()
}

/// `documents` の指すコードの中のクエリは、そのプロジェクトのスキーマで読む。
#[test]
fn embedded_documents_belong_to_their_project() {
    let documents = |schema: &str| format!("schema: {schema}\ndocuments: 'src/**/*.{{ts,tsx}}'");
    let (shop, admin) = (documents("shop.graphql"), documents("admin.graphql"));
    let root = root(
        "embedded_documents",
        &[
            ("apps/shop/.graphqlrc.yml", &shop),
            ("apps/shop/shop.graphql", "type Query { cart: Int }"),
            (
                "apps/shop/src/Cart.tsx",
                "const q = gql`query Cart { cart }`;",
            ),
            ("apps/shop/src/plain.ts", "export const gql = 1;"),
            ("apps/shop/src/util.tsx", "export const a = <p>a</p>;"),
            ("apps/admin/codegen.yml", &admin),
            ("apps/admin/admin.graphql", "type Query { users: Int }"),
            (
                "apps/admin/src/Users.tsx",
                "const q = gql(`query Users { users }`);",
            ),
            // 見る決まりの外でも、設定が指していれば読む。
            ("apps/admin/src/build/Page.tsx", "gql`query Page { users }`"),
            ("apps/admin/build/out.js", "gql`query Out { users }`"),
        ],
    );
    let mut index = open(&root);
    assert_eq!(
        indexed(&index, &root),
        [
            "apps/admin/admin.graphql",
            "apps/admin/src/Users.tsx",
            "apps/admin/src/build/Page.tsx",
            "apps/shop/shop.graphql",
            "apps/shop/src/Cart.tsx",
        ]
    );
    let (cart, users) = (
        root.join("apps/shop/src/Cart.tsx"),
        root.join("apps/admin/src/Users.tsx"),
    );
    for (path, field, operations) in [(&cart, "cart", 1), (&users, "users", 2)] {
        assert_eq!(fields(&index, path, "Query"), [field]);
        assert_eq!(index.role(path), Role::Document);
        let schema = index.schema(path);
        assert!(schema.is_configured() && schema.is_closed());
        assert_eq!(schema.operations().len(), operations);
    }
    // GraphQL が書かれれば入り、消えれば除く。
    let plain = root.join("apps/shop/src/plain.ts");
    write(&plain, "gql`query Plain { cart }`");
    assert!(update(&mut index, std::slice::from_ref(&plain)));
    assert_eq!(index.schema(&cart).operations().len(), 2);
    write(&plain, "gql");
    assert!(update(&mut index, std::slice::from_ref(&plain)));
    assert!(index.file(&plain).is_none());
}

/// コードの中のスキーマ。プログラムで足した宣言は分からないので、揃っているとはみなさない。
#[test]
fn schemas_can_be_written_in_code() {
    let root = root(
        "embedded_schema",
        &[
            (
                ".graphqlrc",
                "schema: 'src/**/*.ts'\ndocuments: 'web/**/*.tsx'",
            ),
            (
                "src/user.ts",
                "export const typeDefs = gql`type Query { me: User } type User { id: ID }`;",
            ),
            (
                "src/post.ts",
                "export const typeDefs = /* GraphQL */ `extend type User { posts: Int }`;",
            ),
            ("src/resolvers.ts", "export const resolvers = {};"),
            ("web/me.tsx", "gql`{ me { id posts } }`"),
            // クエリの側のコードに書いた型は、スキーマに入らない。
            ("web/mock.tsx", "gql`type User { mock: Int }`"),
        ],
    );
    let mut index = open(&root);
    assert_eq!(
        indexed(&index, &root),
        ["src/post.ts", "src/user.ts", "web/me.tsx", "web/mock.tsx"]
    );
    let query = root.join("web/me.tsx");
    assert_eq!(fields(&index, &query, "User"), ["posts", "id"]);
    let schema = index.schema(&query);
    assert!(schema.is_configured() && !schema.is_closed());
    let post = root.join("src/post.ts");
    assert_eq!(index.role(&post), Role::Schema);
    write(&post, "export {};");
    assert!(update(&mut index, std::slice::from_ref(&post)));
    assert_eq!(fields(&index, &query, "User"), ["id"]);

    // コードに GraphQL が 1 つもなければ、手元のスキーマを指していないのと同じ。
    write(&root.join(".graphqlrc"), "schema: src/resolvers.ts");
    write(&root.join("near.graphql"), "type User { near: Int }");
    let index = open(&root);
    assert!(fields(&index, &query, "User").contains(&"near".to_owned()));
    assert!(!index.schema(&query).is_configured());
}

/// コードの設定は読まないが、中に書いた GraphQL は読む。
#[test]
fn configs_in_code_can_embed_documents() {
    let root = root(
        "embedded_config",
        &[
            ("schema.graphql", "type Query { a: Int }"),
            (
                "codegen.ts",
                "export default { generates: {}, x: gql`query Inside { a }` };",
            ),
            ("huge.js", &format!("// gql\n{}", " ".repeat(17 << 20))),
        ],
    );
    let index = open(&root);
    assert_eq!(index.layout().configs().len(), 1);
    // 大きすぎて読めないコードがあっても、宣言が欠けているとはみなさない。
    assert_eq!(indexed(&index, &root), ["codegen.ts", "schema.graphql"]);
    assert!(index.schema(&root.join("schema.graphql")).is_closed());
}

#[test]
fn changes_of_unseen_files_are_ignored_unless_named() {
    let root = root(
        "ignored",
        &[(
            ".graphqlrc.yml",
            "schema: [node_modules/api/schema.graphql, node_modules/lib/**/*.graphql]
documents: gen/dist/*.js",
        )],
    );
    let index = open(&root);
    for (path, expected) in [
        (".graphqlrc.yml", false),
        ("a.ts", false),
        ("dist", false),
        ("dist/s.graphql", false),
        ("dist/a.js", true),
        ("a.min.js", true),
        ("gen/dist/a.js", false),
        (".git/index", true),
        (".git", true),
        ("node_modules", false),
        ("node_modules/api", false),
        ("node_modules/api/schema.graphql", false),
        ("node_modules/lib/deep", false),
        ("node_modules/other", true),
        ("node_modules/other/a.graphql", true),
        ("node_modules/other/.graphqlrc", true),
    ] {
        assert_eq!(
            is_ignored(index.layout(), &root.join(path)),
            expected,
            "{path}"
        );
    }
    let plain = Index::new(Folders::new([&root]), Vec::new());
    assert!(is_ignored(plain.layout(), &root.join("node_modules")));
    assert!(!is_ignored(plain.layout(), Path::new("/elsewhere/a.ts")));
}

/// 相手が渡したスキーマは、設定のない所と、手元のスキーマを指していない設定の所だけで使う。
#[test]
fn given_schemas_are_used_where_no_config_names_its_own() {
    let root = root(
        "given",
        &[
            (
                "out/api.json",
                r#"{"__schema": {"types": [{"kind": "OBJECT", "name": "Query", "fields": [{"name": "given", "args": [], "type": {"kind": "SCALAR", "name": "Int"}}]}, {"kind": "SCALAR", "name": "String"}]}}"#,
            ),
            ("out/more.graphql", "extend type Query { more: Int }"),
            ("one/q.graphql", "{ given }"),
            ("one/local.graphql", "extend type Query { local: Int }"),
            (
                "one/remote/.graphqlrc",
                "schema: https://example.com/graphql",
            ),
            ("one/remote/q.graphql", "{ given }"),
            ("one/own/.graphqlrc", "schema: s.graphql"),
            ("one/own/s.graphql", "type Query { own: Int }"),
            ("one/own/q.graphql", "{ own }"),
            ("two/q.graphql", "{ given }"),
        ],
    );
    let folders = Folders::new([root.join("one"), root.join("two")]);
    let mut index = load(folders, |_, _| {});
    let (json, more) = (root.join("out/api.json"), root.join("out/more.graphql"));
    let seen = |index: &Index, path: &str| {
        let mut found = fields(index, &root.join(path), "Query");
        found.sort();
        found
    };
    let own = |index: &Index| assert_eq!(seen(index, "one/own/q.graphql"), ["own"]);
    let is_closed = |index: &Index, path: &str| index.schema(&root.join(path)).is_closed();
    assert_eq!(seen(&index, "one/q.graphql"), ["local"]);
    assert!(seen(&index, "two/q.graphql").is_empty());

    let changed = index.set_given([more.clone(), json.clone(), json.clone()]);
    assert_eq!(changed, [&*json, &*more]);
    // 読むまでは、揃っていないものとする。
    assert!(!is_closed(&index, "two/q.graphql") && is_closed(&index, "one/own/q.graphql"));
    assert!(update(&mut index, &changed));
    assert_eq!(seen(&index, "one/q.graphql"), ["given", "local", "more"]);
    assert_eq!(
        seen(&index, "one/remote/q.graphql"),
        ["given", "local", "more"]
    );
    assert_eq!(seen(&index, "two/q.graphql"), ["given", "more"]);
    assert!(is_closed(&index, "one/q.graphql") && is_closed(&index, "two/q.graphql"));
    assert!(!is_closed(&index, "one/remote/q.graphql"));
    own(&index);
    let watched = index.layout().watched();
    assert!(watched.iter().any(|one| one.directory == root.join("out")));
    assert!(index.set_given([json.clone(), more.clone()]).is_empty());

    // ほかの設定やフォルダーが変わっても残る。
    write(&root.join("two/.graphqlrc"), "schema: none.graphql");
    assert!(update(&mut index, &[root.join("two/.graphqlrc")]));
    assert_eq!(seen(&index, "two/q.graphql"), ["given", "more"]);
    index.set_folders(Folders::new([root.join("one")]));
    assert_eq!(seen(&index, "one/q.graphql"), ["given", "local", "more"]);

    // 消えれば揃っていないものになり、戻れば読む。
    let text = fs::read_to_string(&json).unwrap();
    fs::remove_file(&json).unwrap();
    assert!(update(&mut index, std::slice::from_ref(&json)));
    assert_eq!(seen(&index, "one/q.graphql"), ["local", "more"]);
    assert!(!is_closed(&index, "one/q.graphql"));
    write(&json, &text);
    assert!(update(&mut index, std::slice::from_ref(&json)));
    assert!(is_closed(&index, "one/q.graphql"));

    let changed = index.set_given([]);
    assert_eq!(changed.len(), 2);
    update(&mut index, &changed);
    assert!(index.file(&json).is_none() && index.file(&more).is_none());
    assert_eq!(seen(&index, "one/q.graphql"), ["local"]);
    assert!(is_closed(&index, "one/q.graphql"));
    own(&index);
}

/// 作業フォルダーの中のものは、渡すのをやめても、もとの扱いに戻るだけ。
#[test]
fn given_schemas_may_be_inside_the_folder() {
    let root = root(
        "given_inside",
        &[
            ("app/.graphqlrc", "schema: s.graphql"),
            ("app/s.graphql", "type Query { own: Int }"),
            ("q.graphql", "{ own }"),
            ("node_modules/api.graphql", "type User { id: ID }"),
        ],
    );
    let mut index = open(&root);
    let query = root.join("q.graphql");
    let given = [
        root.join("app/s.graphql"),
        root.join("node_modules/api.graphql"),
    ];
    let changed = index.set_given(given.clone());
    update(&mut index, &changed);
    assert_eq!(fields(&index, &query, "Query"), ["own"]);
    assert_eq!(fields(&index, &query, "User"), ["id"]);
    assert!(!is_ignored(index.layout(), &given[1]));
    let app = root.join("app/q.graphql");
    assert_eq!(fields(&index, &app, "Query"), ["own"]);
    assert!(fields(&index, &app, "User").is_empty());
    let changed = index.set_given([]);
    update(&mut index, &changed);
    assert!(index.file(&given[0]).is_some() && index.file(&given[1]).is_none());
    assert!(fields(&index, &query, "Query").is_empty());
    assert_eq!(fields(&index, &app, "Query"), ["own"]);
}
