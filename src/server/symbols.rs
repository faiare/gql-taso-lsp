//! アウトラインとシンボルの検索への答え。宣言は [`crate::symbols`] が集める。

use std::collections::HashMap;
use std::iter;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lsp_server::ResponseError;
use lsp_types::{
    Location, OneOf, Range, SymbolInformation, SymbolKind, SymbolTag, WorkspaceSymbol,
};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};

use super::position::Positions;
use super::query::{Answer, Client, Each, Snapshot, includes};
use crate::sources::Sources as _;
use crate::symbols::Kind;
use crate::symbols::outline::{Item, outline};
use crate::symbols::search;
use crate::text::TextRange;

/// 相手の受け取れる宣言の形。アウトラインと検索とで、別に宣言される。
#[derive(Clone, Copy)]
pub struct Support {
    /// 入れ子で受け取る。
    nests: bool,
    /// `Array` より後に加わった種類を知っている。
    knows_every_kind: bool,
    /// 非推奨の印を受け取る。
    deprecated: bool,
}

impl Support {
    /// `declared` は、`textDocument.documentSymbol` か `workspace.symbol`。
    pub fn new(declared: &Value) -> Self {
        let tags = &declared["tagSupport"]["valueSet"];
        Self {
            nests: declared["hierarchicalDocumentSymbolSupport"] == true,
            knows_every_kind: declared["symbolKind"]["valueSet"].is_array(),
            deprecated: includes(tags, &json!(SymbolTag::DEPRECATED)),
        }
    }

    fn tags(self, is_deprecated: bool) -> Option<Vec<SymbolTag>> {
        (self.deprecated && is_deprecated).then(|| vec![SymbolTag::DEPRECATED])
    }

    fn kind(self, kind: Kind) -> SymbolKind {
        match kind {
            Kind::Schema => SymbolKind::MODULE,
            Kind::Object | Kind::Union | Kind::Input | Kind::Scalar => SymbolKind::CLASS,
            Kind::Interface => SymbolKind::INTERFACE,
            Kind::Enum => SymbolKind::ENUM,
            Kind::Directive | Kind::Operation | Kind::Fragment => SymbolKind::FUNCTION,
            Kind::Field | Kind::Selection => SymbolKind::FIELD,
            Kind::EnumValue if self.knows_every_kind => SymbolKind::ENUM_MEMBER,
            Kind::EnumValue => SymbolKind::CONSTANT,
        }
    }
}

/// ファイル `path` の宣言。読めなければ空。
///
/// 大きなファイルでは数十万になるので、書くときに 1 つずつ、相手の受け取る形にする。
pub fn document(snapshot: &Snapshot, path: &Path, client: Client) -> Result<Answer, ResponseError> {
    let (Some(tree), Some(uri)) = (snapshot.tree(path), snapshot.uri(path)) else {
        return Answer::new(json!([]), client.locale);
    };
    let items = outline(&tree);
    let mut offsets = Vec::new();
    collect_offsets(&items, &mut offsets);
    let positions = Positions::new(client.encoding, tree.source.as_bytes(), offsets);
    let support = client.outline;
    if support.nests {
        let nested = Nested {
            items: &items,
            positions: &positions,
            support,
        };
        return Answer::new(nested, client.locale);
    }
    // 外側のものから順に、すぐ外側の宣言の名前とあわせて渡す。入れ子は 1 段だけ。
    let flat = items.iter().flat_map(|item| {
        let children = item.children.iter();
        let children = children.map(|child| (child, Some(item.name.to_string())));
        iter::once((item, None)).chain(children)
    });
    let flat = flat.map(|(item, container_name)| {
        #[expect(deprecated, reason = "使わない項目も書かないと作れない")]
        SymbolInformation {
            name: item.name.to_string(),
            kind: support.kind(item.kind),
            tags: support.tags(item.is_deprecated),
            deprecated: None,
            location: Location::new(uri.clone(), positions.range(item.range)),
            container_name,
        }
    });
    Answer::new(Each(flat), client.locale)
}

fn collect_offsets(items: &[Item], offsets: &mut Vec<u32>) {
    for item in items {
        for range in [item.range, item.name_range] {
            offsets.extend([range.start, range.end]);
        }
        collect_offsets(&item.children, offsets);
    }
}

/// `DocumentSymbol` の配列。
struct Nested<'a> {
    items: &'a [Item<'a>],
    positions: &'a Positions,
    support: Support,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Symbol<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a str>,
    kind: SymbolKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<Vec<SymbolTag>>,
    range: Range,
    selection_range: Range,
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Nested<'a>>,
}

impl Serialize for Nested<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            positions, support, ..
        } = *self;
        serializer.collect_seq(self.items.iter().map(|item| Symbol {
            name: &item.name,
            detail: item.detail.as_deref(),
            kind: support.kind(item.kind),
            tags: support.tags(item.is_deprecated),
            range: positions.range(item.range),
            selection_range: positions.range(item.name_range),
            children: (!item.children.is_empty()).then_some(Nested {
                items: &item.children,
                positions,
                support,
            }),
        }))
    }
}

/// プロジェクト全体の、`query` に合う宣言。取り消したら `null`（捨てられる）。
pub fn search(
    snapshot: &Snapshot,
    query: &str,
    client: Client,
    cancelled: &AtomicBool,
) -> Option<Vec<WorkspaceSymbol>> {
    let declared = search::search(&snapshot.index, query, cancelled)?;
    // 同じファイルは、1 度だけ読む。
    let mut files: HashMap<&Arc<Path>, Vec<TextRange>> = HashMap::new();
    for found in &declared {
        files.entry(found.path).or_default().push(found.range);
    }
    let mut read = HashMap::new();
    for (path, ranges) in files {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        // 初めからある宣言は、相手が開けない。
        if let (Some(uri), Some(text)) = (snapshot.uri(path), snapshot.text(path)) {
            let ends = ranges.iter().flat_map(|range| [range.start, range.end]);
            let positions = Positions::new(client.encoding, text.as_bytes(), ends.collect());
            read.insert(path, (uri, text, positions));
        }
    }
    let support = client.search;
    let found = declared.into_iter().filter_map(|declared| {
        let (uri, text, positions) = read.get(declared.path)?;
        // 索引を作った後に、ディスクの中身が変わっていることがある。
        if declared.range.of(text) != declared.name {
            return None;
        }
        let sigil = if declared.kind == Kind::Directive {
            "@"
        } else {
            ""
        };
        // 範囲のある `WorkspaceSymbol` は、前からある `SymbolInformation` と同じ形になる。
        Some(WorkspaceSymbol {
            name: format!("{sigil}{}", declared.name),
            kind: support.kind(declared.kind),
            tags: support.tags(declared.is_deprecated),
            container_name: declared.container.map(str::to_owned),
            location: OneOf::Left(Location::new(uri.clone(), positions.range(declared.range))),
            data: None,
        })
    });
    Some(found.collect())
}
