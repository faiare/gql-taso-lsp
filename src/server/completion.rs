//! 補完への答え。候補は [`crate::completion`] が選ぶ。

use std::path::Path;

use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionItemTag, CompletionList, CompletionOptions,
    CompletionTextEdit, Documentation, InsertTextFormat, MarkupContent, MarkupKind, Position,
    TextEdit, Uri,
};
use serde_json::{Value, json};

use super::query::{Client, Snapshot, includes};
use crate::completion::{Item, ItemKind, Request, complete, description, opens_after_space};
use crate::describe::Describer;
use crate::resolve::{ArgumentOwner, Symbol};
use crate::sources::Sources as _;
use crate::syntax::ast::TypeKind;

/// 打つと候補を開く文字。名前の文字では、相手が自分で開く。空白では [`opens_after_space`] のときだけ。
const TRIGGERS: [&str; 10] = ["{", "(", "[", ":", "@", "$", ".", "|", "&", " "];

/// 相手の受け取れる候補。
#[derive(Clone, Copy)]
pub struct Support {
    snippets: bool,
    /// 説明を `completionItem/resolve` で足してよい。
    late_documentation: bool,
    markdown: bool,
    deprecated_tag: bool,
    deprecated: bool,
    /// `Reference` より後に加わった種類を知っている。
    every_kind: bool,
}

impl Support {
    /// `completion` は、相手の `textDocument.completion` の宣言。
    pub fn new(completion: &Value) -> Self {
        let item = &completion["completionItem"];
        let late = &item["resolveSupport"]["properties"];
        let deprecated = json!(CompletionItemTag::DEPRECATED);
        Self {
            snippets: item["snippetSupport"] == true,
            // 何も宣言していない相手は、説明を後から受け取れる。
            late_documentation: !late.is_array() || includes(late, &json!("documentation")),
            markdown: prefers_markdown(&item["documentationFormat"]),
            deprecated_tag: includes(&item["tagSupport"]["valueSet"], &deprecated),
            deprecated: item["deprecatedSupport"] == true,
            every_kind: completion["completionItemKind"]["valueSet"].is_array(),
        }
    }
}

/// 形式は、相手の望む順に並んでいる。
pub fn prefers_markdown(formats: &Value) -> bool {
    formats[0] == "markdown"
}

pub fn markup(value: String, markdown: bool) -> MarkupContent {
    let kind = if markdown {
        MarkupKind::Markdown
    } else {
        MarkupKind::PlainText
    };
    MarkupContent { kind, value }
}

pub fn options() -> CompletionOptions {
    CompletionOptions {
        resolve_provider: Some(true),
        trigger_characters: Some(TRIGGERS.map(str::to_owned).to_vec()),
        ..CompletionOptions::default()
    }
}

/// `after_space` は、空白を打って尋ねられたか。
pub fn answer(
    snapshot: &Snapshot,
    path: &Path,
    position: Position,
    after_space: bool,
    client: Client,
) -> Value {
    let Some(tree) = snapshot.tree(path) else {
        return Value::Null;
    };
    let source = &*tree.source;
    let offset = client.encoding.offset(source, position);
    if after_space && !opens_after_space(&source[..offset]) {
        return Value::Null;
    }
    let schema = snapshot.index.schema(path);
    let found = complete(&Request {
        schema,
        sources: snapshot,
        path,
        tree: &tree,
        offset: u32::try_from(offset).unwrap_or(u32::MAX),
    });
    let support = client.completion;
    let describer = Describer::new(snapshot);
    let uri = snapshot.uri(path);
    // 行と列は先頭から数えるので、候補ごとに求めない。
    let range = client.encoding.range(source.as_bytes(), found.range);
    let items = found.items.into_iter().enumerate().map(|(order, item)| {
        let symbol = item.symbol;
        let is_late = support.late_documentation;
        let text = symbol.filter(|_| !is_late);
        let text = text.and_then(|symbol| description(schema, &describer, symbol));
        let snippet = item.snippet.as_ref().filter(|_| support.snippets);
        CompletionItem {
            kind: Some(kind(&item, support.every_kind)),
            sort_text: Some(format!("{order:04}")),
            documentation: text
                .map(|text| Documentation::MarkupContent(markup(text, support.markdown))),
            tags: (item.is_deprecated && support.deprecated_tag)
                .then(|| vec![CompletionItemTag::DEPRECATED]),
            deprecated: (item.is_deprecated && support.deprecated && !support.deprecated_tag)
                .then_some(true),
            insert_text_format: snippet.map(|_| InsertTextFormat::SNIPPET),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: snippet.unwrap_or(&item.text).clone(),
            })),
            data: symbol
                .filter(|_| is_late)
                .and_then(|symbol| Some(json!([uri.as_ref()?, to_data(symbol)?]))),
            detail: item.detail,
            label: item.label,
            ..CompletionItem::default()
        }
    });
    json!(CompletionList {
        is_incomplete: found.is_incomplete,
        items: items.collect(),
    })
}

/// `every_kind` でない相手は、`Reference` までの種類しか知らない。
fn kind(item: &Item, every_kind: bool) -> CompletionItemKind {
    match item.kind {
        ItemKind::EnumValue if every_kind => CompletionItemKind::ENUM_MEMBER,
        ItemKind::Type(TypeKind::Input) if every_kind => CompletionItemKind::STRUCT,
        ItemKind::Keyword => CompletionItemKind::KEYWORD,
        ItemKind::Field => CompletionItemKind::FIELD,
        ItemKind::Argument => CompletionItemKind::PROPERTY,
        ItemKind::EnumValue | ItemKind::Type(TypeKind::Scalar) => CompletionItemKind::VALUE,
        ItemKind::Variable => CompletionItemKind::VARIABLE,
        ItemKind::Directive => CompletionItemKind::FUNCTION,
        ItemKind::Fragment => CompletionItemKind::REFERENCE,
        ItemKind::Type(TypeKind::Interface) => CompletionItemKind::INTERFACE,
        ItemKind::Type(TypeKind::Enum) => CompletionItemKind::ENUM,
        ItemKind::Type(TypeKind::Object | TypeKind::Union | TypeKind::Input) => {
            CompletionItemKind::CLASS
        }
    }
}

/// 相手が [`resolve`] に送り返す印。説明のないものなら `None`。
fn to_data(symbol: Symbol) -> Option<Value> {
    Some(match symbol {
        Symbol::Type(name) => json!(["type", name]),
        Symbol::Field { owner, name } => json!(["field", name, owner]),
        Symbol::Argument { owner, name } => match owner {
            ArgumentOwner::Field { owner, field } => json!(["argument", name, owner, field]),
            ArgumentOwner::Directive(directive) => json!(["option", name, directive]),
        },
        Symbol::InputField { owner, name } => json!(["input", name, owner]),
        Symbol::EnumValue { owner, name } => json!(["value", name, owner]),
        Symbol::Directive(name) => json!(["directive", name]),
        Symbol::Fragment(name) => json!(["fragment", name]),
        Symbol::Operation(_) | Symbol::Variable { .. } | Symbol::Alias(_) => return None,
    })
}

/// 印の指すもの。
fn from_data(data: &Value) -> Option<Symbol<'_>> {
    let text = |at: usize| data.get(at)?.as_str();
    let name = text(1)?;
    let owner = text(2);
    Some(match text(0)? {
        "type" => Symbol::Type(name),
        "field" => Symbol::Field { owner, name },
        "argument" => {
            let field = text(3)?;
            let owner = ArgumentOwner::Field { owner, field };
            Symbol::Argument { owner, name }
        }
        "option" => {
            let owner = ArgumentOwner::Directive(owner?);
            Symbol::Argument { owner, name }
        }
        "input" => Symbol::InputField { owner, name },
        "value" => Symbol::EnumValue { owner, name },
        "directive" => Symbol::Directive(name),
        "fragment" => Symbol::Fragment(name),
        _ => return None,
    })
}

/// 候補に説明を足す。
///
/// ほかの項目は変えてはいけない。`lsp-types` の知らない項目も落とさないよう、届いたままの形で扱う。
pub fn resolve(snapshot: &Snapshot, item: &Value, client: Client) -> Value {
    let mut item = item.clone();
    let support = client.completion;
    let found = Some(&item["data"])
        .filter(|_| support.late_documentation)
        .and_then(|data| {
            let uri: Uri = serde_json::from_value(data.get(0)?.clone()).ok()?;
            let path = snapshot.path(&uri)?;
            let symbol = from_data(data.get(1)?)?;
            let schema = snapshot.index.schema(&path);
            description(schema, &Describer::new(snapshot), symbol)
        });
    if let Some(text) = found {
        item["documentation"] = json!(markup(text, support.markdown));
    }
    item
}
