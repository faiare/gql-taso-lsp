//! 悪意のあるリポジトリや、壊れた大きなファイルを開いても、止まらず、メモリを使い尽くさないこと。
//!
//! 時間の上限は、長さの 2 乗の計算を見つけるためのもので、速さの目標ではない。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gql_taso_lsp::config::{Config, Content};
use gql_taso_lsp::declarations::Origin;
use gql_taso_lsp::diagnostics::{MAX_FOUND, Target, diagnose};
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::formatting::{Options, Unformatted, apply, format};
use gql_taso_lsp::index::{FileSummary, Index, Layout, Role, summarize};
use gql_taso_lsp::locale::Locale;
use gql_taso_lsp::project::{load, reload};
use gql_taso_lsp::references::find;
use gql_taso_lsp::resolve::at;
use gql_taso_lsp::selection::ranges;
use gql_taso_lsp::sources::Sources;
use gql_taso_lsp::syntax::Tree;
use serde_json::{Value, json};

use client::Client;
use support::{Disk, Files, Project, index, parse, parse_as, path};

#[allow(dead_code, reason = "一部の項目だけを使う")]
mod client;
mod support;

const LIMIT: Duration = Duration::from_secs(5);

/// `line` の `#` を番号にして、`count` 回書いたもの。
fn many(line: &str, count: usize) -> String {
    (0..count)
        .map(|at| line.replace('#', &at.to_string()))
        .collect()
}

fn within<T>(name: &str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let found = work();
    let spent = start.elapsed();
    assert!(spent < LIMIT, "{name}: {spent:?}");
    found
}

/// 時間の中で終わったときの、`files` の初めのファイルの誤りの数。
fn count(files: &[(&str, &str)]) -> usize {
    let (name, text) = files[0];
    within(&text.chars().take(40).collect::<String>(), || {
        let index = index(files);
        let sources = Files::new(files);
        let tree = parse_as(name, text);
        let target = Target {
            path: &path(name),
            tree: &tree,
            index: &index,
            sources: &sources,
        };
        diagnose(target, Locale::English, &AtomicBool::new(false)).len()
    })
}

#[test]
fn only_so_many_errors_are_reported() {
    let schema = "type Query { a: Int }";
    for source in [
        "? ! ".repeat(100_000),
        format!("{{ {} }}", "a: b ".repeat(20_000)),
        "query Q { a }\n".repeat(20_000),
    ] {
        let found = count(&[("a.graphql", &source), ("schema.graphql", schema)]);
        assert_eq!(found, MAX_FOUND);
    }
}

#[test]
fn a_run_of_one_unexpected_character_is_one_error() {
    for (source, expected) in [("\0".repeat(1000), 1), ("\u{fffd}\u{fffd}a??".into(), 2)] {
        assert_eq!(parse(&source).errors.len(), expected, "{source:?}");
    }
}

#[test]
fn many_names_are_compared_quickly() {
    let schema = format!("type Query {{ {} }}", many("fieldNumber#: Int ", 500));
    let query = format!("{{ {} }}", many("fieldNumbr# ", 20_000));
    let found = count(&[("a.graphql", &query), ("schema.graphql", &schema)]);
    assert_eq!(found, MAX_FOUND);
}

#[test]
fn long_names_are_compared_quickly() {
    let names = |end: &str| many(&format!("{}#{end} ", "a".repeat(3000)), 1000);
    let schema = format!("type Query {{ {} }}", names("b: Int"));
    let query = format!("{{ {} }}", names(""));
    let found = count(&[("a.graphql", &query), ("schema.graphql", &schema)]);
    assert_eq!(found, MAX_FOUND);
}

/// 候補の多いスキーマで、多くの名前を書き間違えたもの。
#[test]
fn many_candidates_are_compared_quickly() {
    let schema = format!("type Query {{ {} }}", many("fieldNumber#: Int ", 30_000));
    let query = format!("{{ {} }}", many("fieldNumbr#x ", 1000));
    let found = count(&[("a.graphql", &query), ("schema.graphql", &schema)]);
    assert_eq!(found, MAX_FOUND);
}

#[test]
fn types_that_refer_to_each_other_are_checked_quickly() {
    let interfaces: String = (0..600)
        .map(|at: usize| {
            let above = (at.saturating_sub(60)..at).map(|above| format!("& I{above} "));
            let above: String = above.collect();
            let above = if at == 0 {
                above
            } else {
                format!("implements {above}")
            };
            format!("interface I{at} {above}{{ a: Int }}\n")
        })
        .collect();
    count(&[("a.graphql", &interfaces)]);
    let fields: String = (0..300)
        .map(|at| format!("f{at}: I{at}! = {{}} "))
        .collect();
    let inputs = many(&format!("input I# {{ {fields} }}\n"), 300);
    count(&[("a.graphql", &inputs)]);
}

#[test]
fn types_with_many_fields_are_checked_quickly() {
    let fields = many("  f#: Int\n", 20_000);
    let source = format!(
        "interface I {{\n{fields}}}\ntype A implements I {{\n{fields}}}\ntype Query {{\n{fields}}}\n"
    );
    assert_eq!(count(&[("a.graphql", &source)]), 0);
    let parts = "extend type A { a: Int }\n".repeat(5000);
    count(&[("a.graphql", &parts)]);
}

#[test]
fn repeated_declarations_are_searched_quickly() {
    let schema = "type T { a: Int }\n".repeat(20_000);
    let project = Project::new(&[("s.graphql", &(schema + "type Query { $0a: T }"))]);
    let origin = project.origin();
    let occurrence = at(origin.tree, origin.schema(), project.offset).unwrap();
    let found = within("references", || {
        find(&origin, occurrence, &AtomicBool::new(false))
    });
    assert_eq!(found.unwrap().declarations.len(), 1);
}

#[test]
fn broken_files_are_read_quickly() {
    for source in [
        "x\n\"\"\"".repeat(50_000),
        "\"\" ".repeat(100_000),
        "type A { a: Int @x(a: \"\n".repeat(50_000),
        "type A {\n".repeat(50_000),
        format!("type A {{ a: {}", "[".repeat(500_000)),
        "? ".repeat(200_000),
        "? type\n".repeat(50_000),
    ] {
        count(&[("a.graphql", &source)]);
    }
}

#[test]
fn many_embedded_documents_are_read_quickly() {
    for document in ["gql`{ a }`;\n", "gql`query Q# { a${b} }`;\n", "gql`{`;\n"] {
        let source = many(document, 20_000);
        let schema = ("schema.graphql", "type Query { a: Int }");
        count(&[("a.ts", &source), schema]);
    }
}

#[test]
fn long_lines_of_a_configuration_are_read_quickly() {
    for source in [
        format!("schema: [{}b]", "a,".repeat(300_000)),
        format!("schema: {{{}c: d}}", many("a#: b, ", 50_000)),
        format!("schema: [{}b]", "'a', ".repeat(150_000)),
    ] {
        let path = Path::new("/p/.graphqlrc");
        let config = within("yaml", || Config::read(path, &source)).unwrap();
        assert!(matches!(config.content, Content::Projects(_)));
    }
}

#[test]
fn a_configuration_cannot_multiply_its_files() {
    let shared = many("- a#\n", 60_000);
    let outputs = many(" o#:\n  schema: s#\n", 999);
    let source = format!("schema:\n{shared}generates:\n{outputs}");
    let path = Path::new("/p/codegen.yml");
    let config = within("codegen", || Config::read(path, &source)).unwrap();
    assert_eq!(config.content, Content::Unreadable);
    let braces = many(&format!("- '{}#.graphql'\n", "{a,b}".repeat(8)), 5000);
    let source = format!("schema:\n{braces}");
    let path = Path::new("/p/.graphqlrc");
    let config = within("braces", || Config::read(path, &source)).unwrap();
    assert_eq!(config.content, Content::Unreadable);
}

#[test]
fn many_places_are_selected_quickly() {
    let tree = parse(&format!(
        "{{ {}}}\n{}",
        "a ".repeat(100_000),
        "# b\n".repeat(100_000)
    ));
    let offsets: Vec<u32> = (0..600_000).step_by(60).collect();
    let found = within("selection", || ranges(&tree, &offsets));
    assert_eq!(found.len(), offsets.len());
    assert!(found.iter().all(|ranges| ranges.len() > 1));
}

/// 細かい編集が多すぎるときは、1 つにまとめる。結果は変わらない。
#[test]
fn many_edits_are_sent_as_one() {
    let source = format!("{{{}}} # c\n{{b}}", "a ".repeat(120_000));
    let options = Options {
        tab_width: 2,
        uses_tabs: false,
    };
    let edits = within("format", || format(&parse(&source), None, options)).unwrap();
    assert_eq!(edits.len(), 1);
    let expected = format!("{{\n{}}} # c\n{{\n  b\n}}\n", "  a\n".repeat(120_000));
    assert_eq!(apply(&source, &edits), expected);
}

/// 行頭の長い空白は、整形すると行の数だけ増える。
#[test]
fn documents_that_grow_too_much_are_not_formatted() {
    let source = format!("{}gql`{{ {}}}`", " ".repeat(100_000), "a ".repeat(100_000));
    let tree = parse_as("a.ts", &source);
    let options = Options {
        tab_width: 2,
        uses_tabs: false,
    };
    let range = Some(tree.sections[0].range);
    let found = within("format", || format(&tree, range, options));
    assert_eq!(found, Err(Unformatted::TooLarge));
}

/// 大きすぎる答えは、途中で切らずに、理由を添えて断る。
#[test]
fn huge_answers_are_refused() {
    // 場所のそれぞれに、長い URI が付く。
    let name = format!("untitled:{}", "a".repeat(10_000));
    let path = Path::new(&name);
    let text = format!("{{ {}}}", "a ".repeat(12_000));
    let mut client = Client::start();
    // ほかの試験の書いたファイルを読まない。
    let root = written("empty", &[(".keep", "")]);
    client.initialize(&root, &json!({}));
    client.did_open(path, &text);
    client.did_open(Path::new("untitled:b"), "type Query { a: Int }");
    let document = json!({"textDocument": {"uri": name}});
    let mut references = client::at(path, 0, 2);
    references["context"] = json!({"includeDeclaration": true});
    // 深い字下げで、元の何十倍にもなる。
    let deep = format!(
        "{}{}{}",
        "{a".repeat(190),
        " a".repeat(20_000),
        "}".repeat(190)
    );
    client.did_open(Path::new("untitled:deep"), &deep);
    let mut formatting = json!({"textDocument": {"uri": "untitled:deep"}});
    formatting["options"] = json!({"tabSize": 16, "insertSpaces": true});
    for (method, params) in [
        ("textDocument/documentSymbol", &document),
        ("textDocument/references", &references),
        ("textDocument/formatting", &formatting),
    ] {
        let id = client.send(method, params);
        let response = client.response(id);
        assert_eq!(response["error"]["code"], -32803, "{method}");
        assert_ne!(response["error"]["message"], Value::Null);
    }
    // 1 つずつは小さいので、答える。
    let highlights = client.request("textDocument/documentHighlight", &client::at(path, 0, 2));
    assert_eq!(highlights.as_array().unwrap().len(), 12_000);
}

/// 開くと、書く相手が現れるまで返らない。
#[cfg(unix)]
#[test]
fn pipes_are_not_opened() {
    use std::process::Command;
    use std::sync::mpsc::channel;

    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("extreme");
    std::fs::remove_dir_all(&directory).ok();
    std::fs::create_dir_all(&directory).unwrap();
    let pipe = directory.join("a.graphql");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let (sender, receiver) = channel();
    std::thread::spawn(move || sender.send(gql_taso_lsp::project::read(&pipe)));
    assert_eq!(receiver.recv_timeout(LIMIT), Ok(None));
}

#[cfg(unix)]
#[test]
fn strange_files_do_not_hide_the_others() {
    use std::os::unix::fs::symlink;

    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strange");
    std::fs::remove_dir_all(&root).ok();
    std::fs::create_dir_all(root.join("directory.graphql")).unwrap();
    symlink(&root, root.join("loop")).unwrap();
    symlink(root.join("self.graphql"), root.join("self.graphql")).unwrap();
    for (name, source) in [
        ("bom.graphql", "\u{feff}type Bom { a: Int }".as_bytes()),
        ("crlf.graphql", b"type Crlf {\r\n  a: Int\r\n}\r\n"),
        ("cr.graphql", b"# a\rtype Cr {\r  a: Int\r}\r"),
        ("invalid.graphql", b"# \xff\xfe\ntype Invalid { a: Int }"),
        ("nul.graphql", b"\0\0\ntype Nul { a: Int }"),
        (
            ".graphqlrc",
            b"schema: [\"*.graphql\", \"loop/loop/*.graphql\"]",
        ),
    ] {
        std::fs::write(root.join(name), source).unwrap();
    }
    let index = within("strange", || load(Folders::new([&root]), |_, _| {}));
    let schema = index.schema(&root.join("bom.graphql"));
    for name in ["Bom", "Crlf", "Cr", "Invalid", "Nul"] {
        assert!(schema.ty(name).is_some(), "{name}");
    }
}

/// `files` の書かれた、新しいディレクトリ。
fn written(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("extreme-files");
    let root = root.join(name);
    fs::remove_dir_all(&root).ok();
    for (name, text) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    root
}

fn open(name: &str, root: &Path) -> Index {
    within(name, || load(Folders::new([root]), |_, _| {}))
}

/// `documents` はどの出力にも共通なので、出力ごとに読むと、数が掛け合わさる。
#[test]
fn shared_documents_of_codegen_are_read_once() {
    for schema in ["s.graphql", "s#.graphql"] {
        let documents = many("- d#\n", 8000);
        let outputs = many(&format!(" o#:\n  schema: {schema}\n"), 8000);
        let source = format!("documents:\n{documents}generates:\n{outputs}");
        let path = Path::new("/p/codegen.yml");
        let config = within(schema, || Config::read(path, &source)).unwrap();
        if schema == "s.graphql" {
            let [project] = config.projects() else {
                panic!("{:?}", config.projects().len());
            };
            assert!(project.documents.names(Path::new("/p/d7999")));
        } else {
            assert_eq!(config.content, Content::Unreadable);
        }
    }
}

/// `{a,b}` で増えたパターンは、数が少なくても、1 つずつが長い。
#[test]
fn long_patterns_do_not_exhaust_memory() {
    let long = format!("{}{}*", "{a,b}".repeat(8), "a".repeat(4000));
    let projects = many(&format!("  p#:\n    schema: '{long}'\n"), 250);
    let path = Path::new("/p/.graphqlrc");
    let source = format!("projects:\n{projects}");
    let config = within("long patterns", || Config::read(path, &source)).unwrap();
    assert_eq!(config.content, Content::Unreadable);
}

/// 同じスキーマを指すプロジェクトは、宣言を共有する。共有しなければ、4000 万個になる。
#[test]
fn projects_share_the_schemas_they_have_in_common() {
    let schema = format!(
        "type Query {{ a: Int }}\n{}",
        many("type T# { a: Int }\n", 40_000)
    );
    let projects = many(
        "  p#:\n    schema: s.graphql\n    documents: d#/*.graphql\n",
        1000,
    );
    let root = written(
        "shared",
        &[
            (".graphqlrc", &format!("projects:\n{projects}")),
            ("s.graphql", &schema),
            ("d1/q.graphql", "fragment F on T1 { a }"),
            ("d2/q.graphql", "fragment F on T2 { a }"),
        ],
    );
    let index = open("shared", &root);
    let (one, two) = (root.join("d1/q.graphql"), root.join("d2/q.graphql"));
    for path in [&one, &two] {
        let schema = index.schema(path);
        assert!(schema.is_closed() && schema.is_configured());
        assert!(schema.ty("T39999").is_some());
        assert_eq!(schema.fragment("F").len(), 1);
    }
    // クエリの側は、混ざらない。
    let fragment = |path: &Path| index.schema(path).fragment("F")[0].path.clone();
    assert_eq!((&*fragment(&one), &*fragment(&two)), (&*one, &*two));
}

/// 組がどれも違えば共有できない。入らないプロジェクトは、宣言が揃っていないものとする。
#[test]
fn schemas_of_different_projects_are_limited_together() {
    let schema = format!(
        "type Query {{ a: Int }}\n{}",
        many("type T# { a: Int }\n", 20_000)
    );
    let projects = many("  p#:\n    schema: [s.graphql, d#/s.graphql]\n", 1000);
    let config = format!("projects:\n{projects}");
    let mut files = vec![
        (".graphqlrc".to_owned(), config),
        ("s.graphql".to_owned(), schema),
    ];
    let own = |at: usize| {
        (
            format!("d{at}/s.graphql"),
            format!("type Own{at} {{ a: T0 }}"),
        )
    };
    files.extend((0..1000).map(own));
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (&**name, &**text))
        .collect();
    let root = written("different", &files);
    let mut index = open("different", &root);
    let path = |at: usize| root.join(format!("d{at}/s.graphql"));
    let is_whole = |index: &Index, at: usize| {
        let schema = index.schema(&path(at));
        assert_eq!(schema.is_closed(), schema.ty("T0").is_some(), "{at}");
        assert_eq!(schema.has_all_fragments(), schema.is_closed(), "{at}");
        assert_eq!(
            index.role(&path(at)) == Role::Schema,
            schema.is_closed(),
            "{at}"
        );
        schema.is_closed()
    };
    let whole = (0..1000).filter(|at| is_whole(&index, *at)).count();
    // 普通の大きさでは当たらない。
    assert!((100..500).contains(&whole), "{whole}");
    // 入らなかったものの中の使用箇所は、分からないことを知らせる。
    let first = root.join("s.graphql");
    let tree = Disk.tree(&first).unwrap();
    let origin = Origin {
        index: &index,
        sources: &Disk,
        path: &first,
        tree: &tree,
    };
    let offset = u32::try_from(tree.source.find("T0 ").unwrap()).unwrap();
    let occurrence = at(&tree, origin.schema(), offset).unwrap();
    let found = find(&origin, occurrence, &AtomicBool::new(false)).unwrap();
    assert_eq!(found.unreadable.len(), 1000 - whole);
    // 編集を続けても、増えない。
    for text in ["type Query { a: Int b: Int }", "type Query { a: Int }"] {
        let extended = schema_of(text, 20_000);
        within("edit", || index.set(&root.join("s.graphql"), extended));
        let whole = (0..1000).filter(|at| is_whole(&index, *at)).count();
        assert!((100..500).contains(&whole), "{whole}");
    }
    // 小さくなれば、すべてが入る。
    index.set(
        &root.join("s.graphql"),
        schema_of("type Query { a: Int }", 1),
    );
    assert!((0..1000).all(|at| is_whole(&index, at)));
}

fn schema_of(query: &str, count: usize) -> FileSummary {
    summarize(&parse(&format!(
        "{query}\n{}",
        many("type T# { a: Int }\n", count)
    )))
}

/// プロジェクトとファイルの数を、掛け合わせない。
#[test]
fn many_projects_and_files_are_arranged_quickly() {
    let projects = many(
        "  p#:\n    schema: s.graphql\n    documents: ['z#/*.graphql']\n",
        1000,
    );
    let config = format!("projects:\n{projects}");
    let mut files: Vec<_> = (0..20)
        .map(|at| (format!("c{at:02}/.graphqlrc"), config.clone()))
        .collect();
    files.extend((0..20).map(|at| {
        (
            format!("c{at:02}/s.graphql"),
            format!("type T{at} {{ a: Int }}"),
        )
    }));
    files.extend((0..2000).map(|at| (format!("f/q{at}.graphql"), "{ a }".to_owned())));
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (&**name, &**text))
        .collect();
    let root = written("projects", &files);
    let mut index = open("projects", &root);
    // 初めの設定は使い、入らないものは、ないのでなく、揃っていないものとする。
    assert!(index.schema(&root.join("c00/s.graphql")).is_closed());
    let last = index.schema(&root.join("c19/s.graphql"));
    assert!(!last.is_closed() && !last.has_all_fragments());
    // ほかの設定が減れば、使える。
    let removed = (0..16).map(|at| root.join(format!("c{at:02}/.graphqlrc")));
    let removed: HashSet<PathBuf> = removed.collect();
    removed
        .iter()
        .for_each(|path| fs::remove_file(path).unwrap());
    let reloaded = reload(&index, &removed);
    index.set_configs(reloaded.configs.unwrap(), reloaded.files);
    assert!(index.schema(&root.join("c19/s.graphql")).is_closed());
}

/// どのファイルにも、すべてのパターンが当たる。
#[test]
fn patterns_that_name_every_file_are_matched_quickly() {
    let projects = many("  p#:\n    schema: ['**/*.graphql', '**/*x#*']\n", 1000);
    let config = format!("projects:\n{projects}");
    let mut files = vec![(".graphqlrc".to_owned(), config)];
    files.extend((0..3000).map(|at| {
        (
            format!("f/q{at}.graphql"),
            format!("type T{at} {{ a: Int }}"),
        )
    }));
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (&**name, &**text))
        .collect();
    let root = written("every", &files);
    let index = open("every", &root);
    assert!(
        index
            .schema(&root.join("f/q0.graphql"))
            .ty("T2999")
            .is_some()
    );
}

/// どの所からも、途中まで当たる。
#[test]
fn patterns_that_almost_match_are_given_up_quickly() {
    let glob = format!("    - '*{}#*'\n", "a".repeat(120));
    let config = format!("schema:\n{}", many(&glob, 1000));
    let mut files = vec![(".graphqlrc".to_owned(), config)];
    files.extend((0..300).map(|at| (format!("{}{at}.graphql", "a".repeat(230)), String::new())));
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (&**name, &**text))
        .collect();
    open("almost", &written("almost", &files));
}

/// フィールドを 1 つずつ探すと、数の 2 乗になる。
#[test]
fn many_fields_are_selected_quickly() {
    let schema = format!("type Query {{ {} }}", many("field#: Int ", 30_000));
    let query = format!("{{ {} }}", many("field# ", 30_000));
    let found = count(&[("a.graphql", &query), ("schema.graphql", &schema)]);
    assert_eq!(found, 0);
}

#[test]
fn many_types_of_one_interface_are_declared_quickly() {
    let types = "type T# implements I { a: Int }\nextend type T# implements I { b: Int }\n";
    let source = format!("interface I {{ a: Int }}\n{}", many(types, 40_000));
    let summary = summarize(&parse(&source));
    let files = vec![(path("s.graphql"), summary)];
    let index = within("interface", || Index::new(Folders::new(["/p"]), files));
    assert_eq!(
        index.schema(&path("s.graphql")).implementers("I").len(),
        40_000
    );
}

/// 近くのスキーマを探すのも、プロジェクトとファイルの数を掛け合わせない。
#[test]
fn nearby_schemas_are_found_quickly() {
    let projects = many("  p#:\n    schema: http://localhost/#\n", 1000);
    let config = format!("projects:\n{projects}");
    let mut files = vec![(".graphqlrc".to_owned(), config)];
    files.extend((0..3000).map(|at| {
        (
            format!("f/q{at}.graphql"),
            format!("type T{at} {{ a: Int }}"),
        )
    }));
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (&**name, &**text))
        .collect();
    let root = written("nearby", &files);
    let mut index = open("nearby", &root);
    let path = root.join("f/q0.graphql");
    assert!(index.schema(&path).ty("T2999").is_some());
    within("edit", || {
        index.set(&path, summarize(&parse("type New { a: Int }")))
    });
    assert!(index.schema(&path).ty("New").is_some());
}

/// 元のスキーマが見つからず、どこまでも外側を探すときも、同じ。文書を名指しするプロジェクトは、別々に探す。
///
/// 測るのは索引の計算なので、ファイルを開くのが遅い OS でもぶれないよう、ディスクには書かない。
#[test]
fn missing_schemas_are_given_up_quickly() {
    for (name, documents) in [
        ("missing", ""),
        ("missing_documents", "    documents: d#.graphql\n"),
    ] {
        let root = path("missing");
        let project = format!("  p#:\n    schema: http://localhost/#\n{documents}");
        let config = format!("projects:\n{}", many(&project, 1000));
        let config = Config::read(&root.join(".graphqlrc"), &config).unwrap();
        let layout = Layout::new(Folders::new([&root]), vec![config]);
        let names = (0..10_000).map(|at| format!("f/q{at}.graphql"));
        let names = names.chain((0..1000).map(|at| format!("d{at}.graphql")));
        let extension = |at| summarize(&parse(&format!("extend type Query {{ a{at}: Int }}")));
        let files = names.enumerate();
        let files = files.map(|(at, name)| (root.join(name), extension(at)));
        let files = files.collect();
        let mut index = within(name, || Index::arranged(layout, files));
        let path = root.join("f/q0.graphql");
        assert!(!index.schema(&path).is_closed());
        within(name, || {
            index.set(&path, summarize(&parse("extend type Query { b: Int }")));
        });
    }
}

/// 始まりがどれも同じディレクトリへのリンクなら、1 度だけ見る。どの名前で指したものも読む。
#[cfg(unix)]
#[test]
fn links_to_one_directory_are_walked_once() {
    use std::os::unix::fs::symlink;

    let globs = many("- node_modules/l#/**/*.graphql\n", 1000);
    let config = format!("schema:\n{globs}");
    let root = written(
        "links",
        &[("repo/.graphqlrc", &config), ("repo/q.graphql", "{ a }")],
    );
    let shared = root.join("shared");
    for at in 0..300 {
        fs::create_dir_all(shared.join(format!("{at}/a/b"))).unwrap();
    }
    fs::write(shared.join("7/s.graphql"), "type Query { a: Int }").unwrap();
    fs::create_dir_all(root.join("repo/node_modules")).unwrap();
    for at in 0..1000 {
        symlink(&shared, root.join(format!("repo/node_modules/l{at}"))).unwrap();
    }
    let repo = root.join("repo");
    let index = open("links", &repo);
    for at in [0, 999] {
        assert!(
            index
                .file(&repo.join(format!("node_modules/l{at}/7/s.graphql")))
                .is_some()
        );
    }
    assert!(index.schema(&repo.join("q.graphql")).is_closed());
}

/// 読んだ構文木の、ソースの長さの合計を数える。
struct Counted(Files, AtomicUsize);

impl Sources for Counted {
    fn text(&self, path: &Path) -> Option<Arc<str>> {
        self.0.text(path)
    }

    fn tree(&self, path: &Path) -> Option<Arc<Tree>> {
        let tree = self.0.tree(path)?;
        self.1.fetch_add(tree.source.len(), Ordering::Relaxed);
        Some(tree)
    }
}

/// 1 つの文書の診断が、ほかの大きなファイルの構文木を、いくつも抱えない。
#[test]
fn diagnostics_hold_a_few_large_files() {
    const SIZE: usize = 1 << 20;
    const COUNT: usize = 30;
    let schema = ("s.graphql", "type Query { a(b: Int): Int }");
    let names: Vec<String> = (0..COUNT).map(|at| format!("f{at}.graphql")).collect();
    let padding = "#".repeat(SIZE);
    let check = |own: &str, other: &str| {
        let others: Vec<String> = (0..COUNT)
            .map(|at| format!("{} {padding}", other.replace("NAME", &format!("N{at}"))))
            .collect();
        let mut files = vec![("own.graphql", own), schema];
        files.extend(
            names
                .iter()
                .zip(&others)
                .map(|(name, text)| (&**name, &**text)),
        );
        let index = index(&files);
        let sources = Counted(Files::new(&files), AtomicUsize::new(0));
        let tree = parse_as("own.graphql", own);
        let target = Target {
            path: &path("own.graphql"),
            tree: &tree,
            index: &index,
            sources: &sources,
        };
        let found = diagnose(target, Locale::English, &AtomicBool::new(false));
        // 読まなかったもののために、誤りとは言わない。
        assert!(found.is_empty(), "{found:?}");
        let read = sources.1.into_inner() / SIZE;
        assert!((1..=10).contains(&read), "{read} MB");
    };
    let spreads: String = (0..COUNT).map(|at| format!("...N{at} ")).collect();
    check(&format!("{{ {spreads} }}"), "fragment NAME on Query { a }");
    check("fragment F on Query { a(b: $v) }", "query NAME { ...F }");
}
