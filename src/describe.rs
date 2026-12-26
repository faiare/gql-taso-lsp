//! 宣言を、利用者に見せる文にする。ホバー・補完・引数の案内が使う。

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

use foldhash::HashMap;

use crate::declarations::find;
use crate::index::{FieldSummary, InputSummary, Schema, is_introspection};
use crate::resolve::Symbol;
use crate::sources::Sources;
use crate::syntax::ast::StringValue;
use crate::syntax::{Language, strings};
use crate::text::TextRange;

/// 要約は、説明と既定の値の範囲だけを持つ。それをソースから読む。同じファイルは、1 度だけ読む。
pub struct Describer<'a> {
    sources: &'a dyn Sources,
    read: RefCell<HashMap<Arc<Path>, Option<Arc<str>>>>,
}

/// 引用符の付いた文字列の値。JSON のエスケープは、どれも GraphQL と同じ。
fn string(quoted: &str) -> String {
    let string = StringValue {
        range: TextRange::at(0, quoted.len()),
        is_block: quoted.starts_with("\"\"\""),
    };
    strings::value(quoted, string).into_owned()
}

impl<'a> Describer<'a> {
    #[must_use]
    pub fn new(sources: &'a dyn Sources) -> Self {
        Self {
            sources,
            read: RefCell::default(),
        }
    }

    fn text(&self, path: &Arc<Path>, range: TextRange) -> String {
        let mut read = self.read.borrow_mut();
        let source = read.entry(path.clone());
        let source = source.or_insert_with(|| self.sources.text(path));
        let source = source.as_deref().unwrap_or_default();
        range.of(source).to_owned()
    }

    /// `path` の `range` に書かれた説明。書かれていないか、空なら `None`。
    #[must_use]
    pub fn description(&self, path: &Arc<Path>, range: Option<TextRange>) -> Option<String> {
        let quoted = self.text(path, range?);
        let value = match Language::of(path) {
            Some(Language::Embedded(_)) => {
                strings::embedded_value(&quoted, quoted.starts_with("\"\"\""))
            }
            _ => string(&quoted),
        };
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_owned())
    }

    /// `symbol` の宣言の説明。重なった宣言では、説明のある初めの 1 つ。
    #[must_use]
    pub fn symbol(&self, symbol: Symbol, schema: &Schema) -> Option<String> {
        let mut found = find(symbol, schema);
        found.find_map(|(path, item)| self.description(path, item.description()))
    }

    /// `name: Type = default`。
    #[must_use]
    pub fn input(&self, path: &Arc<Path>, input: &InputSummary) -> String {
        let mut text = input.name.to_string();
        if let Some(ty) = &input.ty {
            text += &format!(": {ty}");
        }
        if let Some(default) = input.default {
            let mut default = self.text(path, default);
            // JSON では、GraphQL の値を、さらに文字列として書く。
            if is_introspection(path) {
                default = string(&default);
            }
            // 複数の行に書かれた値も、1 行で見せる。
            let words: Vec<_> = default.split_whitespace().collect();
            text += &format!(" = {}", words.join(" "));
        }
        text
    }

    /// `(a: Int, b: Int)`。引数がなければ空。
    #[must_use]
    pub fn arguments(&self, path: &Arc<Path>, arguments: &[InputSummary]) -> String {
        if arguments.is_empty() {
            return String::new();
        }
        let arguments = arguments.iter().map(|input| self.input(path, input));
        format!("({})", arguments.collect::<Vec<_>>().join(", "))
    }

    /// `name(a: Int): Type`。
    #[must_use]
    pub fn field(&self, path: &Arc<Path>, field: &FieldSummary) -> String {
        let mut text = format!("{}{}", field.name, self.arguments(path, &field.arguments));
        if let Some(ty) = &field.ty {
            text += &format!(": {ty}");
        }
        text
    }
}
