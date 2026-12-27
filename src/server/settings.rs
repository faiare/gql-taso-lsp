//! 相手の設定（`workspace/configuration`）を読む。
//!
//! ```json
//! { "gql-taso-lsp": { "schemas": ["/絶対パス/schema.json"] } }
//! ```

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::index::is_introspection;
use crate::syntax::Language;

/// 尋ねる設定の名前。
pub const SECTION: &str = "gql-taso-lsp";

/// `schemas` に書かれた、スキーマのファイル。`settings` は [`SECTION`] の値で、設定がなければ `null`。
///
/// 使えないものは、記録に残す。それでもパスは返し、スキーマが揃っていないことが分かるようにする。
pub fn schemas(settings: &Value) -> Vec<PathBuf> {
    let written = &settings["schemas"];
    let items = match written {
        Value::Null => &[][..],
        Value::Array(items) => items,
        _ => {
            eprintln!("ignored the setting `schemas`: not an array: {written}");
            &[]
        }
    };
    let read = items.iter().filter_map(|item| {
        let Some(path) = item.as_str() else {
            eprintln!("ignored a schema in the settings: not a string: {item}");
            return None;
        };
        let path = normalized(Path::new(path));
        let shown = path.display();
        if !path.is_absolute() {
            eprintln!("ignored the schema {shown} in the settings: not an absolute path");
        } else if !is_introspection(&path) && Language::of(&path) != Some(Language::GraphQl) {
            eprintln!("ignored the schema {shown} in the settings: not a GraphQL or JSON file");
        }
        Some(path)
    });
    read.collect()
}

/// `.` と `..` を除いたもの。ファイルの変更は、これらのないパスで知らされる。
fn normalized(path: &Path) -> PathBuf {
    let mut found = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if found.file_name().is_some() => {
                found.pop();
            }
            part => found.push(part),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn schemas_are_read_from_the_settings() {
        let read = |settings: Value| schemas(&settings);
        for nothing in [
            json!(null),
            json!([]),
            json!(1),
            json!({}),
            json!({"schemas": null}),
            json!({"schemas": "/a.json"}),
            json!({"schemas": [1, null]}),
        ] {
            assert_eq!(read(nothing), [""; 0].map(PathBuf::from));
        }
        let written = json!({"schemas": ["/a/./b/../c.json", "a.graphql", "/a.txt"], "other": 1});
        let expected = ["/a/c.json", "a.graphql", "/a.txt"].map(PathBuf::from);
        assert_eq!(read(written), expected);
    }
}
