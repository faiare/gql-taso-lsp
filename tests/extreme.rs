//! 悪意のあるリポジトリや、壊れた大きなファイルを開いても、止まらず、メモリを使い尽くさないこと。
//!
//! 時間の上限は、長さの 2 乗の計算を見つけるためのもので、速さの目標ではない。

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use gql_taso_lsp::config::{Config, Content};
use gql_taso_lsp::diagnostics::{MAX_FOUND, Target, diagnose};
use gql_taso_lsp::folders::Folders;
use gql_taso_lsp::locale::Locale;
use gql_taso_lsp::project::load;
use gql_taso_lsp::references::find;
use gql_taso_lsp::resolve::at;
use support::{Files, Project, index, parse, parse_as, path};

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
