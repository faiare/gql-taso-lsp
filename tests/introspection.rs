//! introspection の JSON を、スキーマとして読む。

use std::path::Path;
use std::sync::Arc;

use gql_taso_lsp::declarations::{Origin, declarations};
use gql_taso_lsp::describe::Describer;
use gql_taso_lsp::index::{FileSummary, Name, TypeSummary, is_builtin_directive};
use gql_taso_lsp::introspection::summarize;
use gql_taso_lsp::sources::Sources as _;
use gql_taso_lsp::text::TextRange;

mod support;
use support::{Disk, fixture, parse};

fn read(name: &str) -> (Arc<Path>, String) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/introspection");
    let path = root.join(name);
    let text = std::fs::read_to_string(&path).unwrap();
    (path.into(), text)
}

/// 位置のほかの、宣言のすべてを書いたもの。
fn written(path: &Arc<Path>, file: &FileSummary) -> Vec<String> {
    let describer = Describer::new(&Disk);
    let note = |range: Option<TextRange>, directives: &[Name], deprecated: &Option<Name>| {
        let description = describer.description(path, range);
        // 独自のディレクティブの付いた所は、introspection では分からない。
        let known = directives.iter().filter(|name| is_builtin_directive(name));
        let directives: Vec<_> = known.collect();
        format!(" {directives:?} {deprecated:?} {description:?}")
    };
    // 値の空白の書き方は、書き出す道具による。
    let plain = |text: String| text.replace([' ', '\n'], "");
    let mut lines = Vec::new();
    for ty in &file.types {
        let TypeSummary { name, kind, .. } = &**ty;
        lines.push(format!("{kind:?} {name}") + &note(ty.description, &ty.directives, &None));
        for name in ty.interfaces.iter().chain(&ty.members) {
            lines.push(format!("{} < {}", ty.name, name.name));
        }
        for field in &ty.fields {
            let text = plain(describer.field(path, field));
            let shown = note(field.description, &field.directives, &field.deprecated);
            lines.push(format!("{name}.{text}{shown}"));
            for input in &field.arguments {
                let note = note(input.description, &input.directives, &input.deprecated);
                lines.push(format!("{name}.{}({}){note}", field.name, input.name));
            }
        }
        for input in &ty.inputs {
            let text = plain(describer.input(path, input));
            let note = note(input.description, &input.directives, &input.deprecated);
            lines.push(format!("{name}.{text}{note}"));
        }
        for value in &ty.values {
            let note = note(value.description, &value.directives, &value.deprecated);
            lines.push(format!("{name}.{}{note}", value.name));
        }
    }
    for item in &file.directives {
        let arguments = plain(describer.arguments(path, &item.arguments));
        let (repeats, on) = (item.is_repeatable, &item.locations);
        let note = note(item.description, &item.directives, &item.deprecated);
        lines.push(format!("@{}{arguments} {repeats} {on:?}{note}", item.name));
    }
    for schema in &file.schemas {
        let roots = schema.roots.iter().map(|(kind, name)| (kind, &name.name));
        let roots: Vec<_> = roots.collect();
        lines.push(format!("{roots:?}") + &note(schema.description, &[], &None));
    }
    lines.sort();
    lines
}

/// 同じスキーマの SDL と、同じ宣言になる。
#[test]
fn declarations_are_the_same_as_in_the_sdl() {
    let (sdl, source) = read("schema.graphql");
    let sdl = written(&sdl, &gql_taso_lsp::index::summarize(&parse(&source)));
    let (json, source) = read("schema.json");
    let json = written(&json, &summarize(&source).unwrap());
    assert!(sdl.len() > 25);
    for (sdl, json) in sdl.iter().zip(&json) {
        assert_eq!(sdl, json);
    }
    assert_eq!(sdl.len(), json.len());
}

#[test]
fn names_are_found_in_the_json() {
    let (_, source) = read("schema.json");
    let file = summarize(&source).unwrap();
    for ty in &file.types {
        assert_eq!(ty.name_range.of(&source), &*ty.name);
        assert!(ty.range.of(&source).starts_with('{') && ty.range.of(&source).ends_with('}'));
        for field in &ty.fields {
            assert_eq!(field.name_range.of(&source), &*field.name);
            let ty = field.ty.as_ref().unwrap();
            assert_eq!(ty.name_range.of(&source), &*ty.name);
        }
    }
}

/// SDL と JSON の両方があっても、別の宣言が重なったことにはならない。
#[test]
fn the_sdl_is_shown_when_both_are_there() {
    let index = fixture("introspection");
    let (sdl, source) = read("schema.graphql");
    assert_eq!(index.files().count(), 2);
    let schema = index.schema(&sdl);
    assert!(schema.is_closed());
    let post = schema.ty("Post").unwrap();
    assert!(post.has_one_kind() && *post.main().path == *sdl);
    assert_eq!(schema.implementers("Node").len(), 1);
    let tree = parse(&source);
    let origin = Origin {
        index: &index,
        sources: &Disk,
        path: &sdl,
        tree: &tree,
    };
    let occurrence = origin.at(post.main().item.name_range.start).unwrap();
    let found = declarations(occurrence, &origin);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, sdl);
    // JSON は、GraphQL としては読まない。
    assert!(Disk.tree(&read("schema.json").0).is_none());
}

#[test]
fn other_json_is_not_a_schema() {
    let ty = |inner: &str| {
        let ty =
            r#"{"kind": "OBJECT", "name": "A", "fields": [{"name": "a", "args": [], "type": @}]}"#;
        format!(
            r#"{{"__schema": {{"types": [{}]}}}}"#,
            ty.replace('@', inner)
        )
    };
    let int = r#"{"kind": "SCALAR", "name": "Int", "ofType": null}"#;
    let file = summarize(&ty(int)).unwrap();
    assert_eq!(file.types.len(), 1);
    // 知らない項目と、順の違いは構わない。
    let mixed = r#" {"extensions": {"a": [1.5e3, true, "\"}"]}, "data": {"x": [], "__schema":
        {"types": [{"x": {}, "name": "\u0041", "kind": "ENUM", "enumValues": [{"name": "B"}]}]}}}
    "#;
    assert_eq!(*summarize(mixed).unwrap().types[0].name, *"A");
    for source in [
        "",
        "null",
        "[]",
        "{}",
        r#"{"$schema": "http://json-schema.org/", "type": "object"}"#,
        r#"{"data": null, "errors": []}"#,
        r#"{"__schema": null}"#,
        r#"{"__schema": {"types": null, "x": }}"#,
        r#"{"__schema": {"types": [null]}}"#,
        r#"{"__schema": {"types": [{"name": "A"}]}}"#,
        r#"{"__schema": {"types": [{"kind": "NEW", "name": "A"}]}}"#,
        r#"{"__schema": {"types": []}} x"#,
        &ty("null"),
        &ty(r#"{"kind": "LIST", "ofType": null}"#),
        &ty(&(r#"{"kind": "LIST", "ofType": "#.repeat(100_000) + int)),
        &format!(r#"{{"a": {}"#, "[".repeat(1_000_000)),
    ] {
        let shown: String = source.chars().take(80).collect();
        assert!(summarize(source).is_none(), "{shown}");
    }
    // どこで切れても、落ちない。
    let whole = ty(int);
    for end in 0..whole.len() {
        assert!(summarize(&whole[..end]).is_none());
    }
}
