//! 色分けへの答え。名前は [`crate::tokens`] が見つける。

use std::path::Path;

use lsp_types::{
    Range, SemanticToken, SemanticTokens, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensServerCapabilities, WorkDoneProgressOptions,
};
use serde_json::{Value, json};

use super::position::Positions;
use super::query::{Client, Snapshot, includes};
use crate::sources::Sources as _;
use crate::tokens::{Modifiers, TokenKind, tokens};

const KINDS: [(TokenKind, &str); 9] = [
    (TokenKind::Type, "type"),
    (TokenKind::Interface, "interface"),
    (TokenKind::Enum, "enum"),
    (TokenKind::EnumMember, "enumMember"),
    (TokenKind::Property, "property"),
    (TokenKind::Parameter, "parameter"),
    (TokenKind::Variable, "variable"),
    (TokenKind::Function, "function"),
    (TokenKind::Decorator, "decorator"),
];

const MODIFIERS: [(Modifiers, &str); 3] = [
    (Modifiers::DECLARATION, "declaration"),
    (Modifiers::DEPRECATED, "deprecated"),
    (Modifiers::DEFAULT_LIBRARY, "defaultLibrary"),
];

/// 相手の知っている種類と修飾。[`KINDS`] と [`MODIFIERS`] のそれぞれについて、使えるか。
#[derive(Clone, Copy)]
pub struct Legend {
    kinds: [bool; KINDS.len()],
    modifiers: [bool; MODIFIERS.len()],
    full: bool,
    range: bool,
}

impl Legend {
    /// `declared` は、相手の宣言した `textDocument.semanticTokens`。使えるものがなければ `None`。
    pub fn new(declared: &Value) -> Option<Self> {
        // `true` か、設定の書かれたもの。
        let sends = |request: &str| {
            let request = &declared["requests"][request];
            *request == true || request.is_object()
        };
        let legend = Self {
            kinds: KINDS.map(|(_, name)| includes(&declared["tokenTypes"], &json!(name))),
            modifiers: MODIFIERS
                .map(|(_, name)| includes(&declared["tokenModifiers"], &json!(name))),
            full: sends("full"),
            range: sends("range"),
        };
        let is_usable = includes(&declared["formats"], &json!("relative"))
            && legend.kinds.contains(&true)
            && (legend.full || legend.range);
        is_usable.then_some(legend)
    }

    pub fn capabilities(&self) -> SemanticTokensServerCapabilities {
        let kinds = KINDS.into_iter().zip(self.kinds);
        let modifiers = MODIFIERS.into_iter().zip(self.modifiers);
        SemanticTokensOptions {
            work_done_progress_options: WorkDoneProgressOptions::default(),
            legend: SemanticTokensLegend {
                token_types: kinds
                    .filter_map(|((_, name), known)| known.then_some(name.into()))
                    .collect(),
                token_modifiers: modifiers
                    .filter_map(|((_, name), known)| known.then_some(name.into()))
                    .collect(),
            },
            range: self.range.then_some(true),
            full: self.full.then_some(SemanticTokensFullOptions::Bool(true)),
        }
        .into()
    }

    /// 凡例の中の番号。相手が知らなければ `None`。
    fn kind(&self, kind: TokenKind) -> Option<u32> {
        let at = KINDS.iter().position(|(known, _)| *known == kind)?;
        let before = self.kinds[..at].iter().filter(|known| **known).count();
        self.kinds[at].then(|| u32::try_from(before).ok())?
    }

    fn modifiers(&self, modifiers: Modifiers) -> u32 {
        let known = MODIFIERS.iter().zip(self.modifiers);
        let known = known.filter(|(_, is_known)| *is_known).enumerate();
        known
            .filter(|(_, ((modifier, _), _))| modifiers.contains(*modifier))
            .fold(0, |bits, (at, _)| bits | 1 << at)
    }
}

/// `range` に少しでも入る名前（`None` なら、すべて）。
///
/// 名前は 1 行に収まり重ならないので、`multilineTokenSupport` と `overlappingTokenSupport` のない相手にも送れる。
pub fn answer(snapshot: &Snapshot, path: &Path, range: Option<Range>, client: Client) -> Value {
    let (Some(legend), Some(tree)) = (client.legend, snapshot.tree(path)) else {
        return Value::Null;
    };
    let mut found = tokens(&tree, snapshot.index.schema(path));
    if let Some(range) = range {
        let offset = |position| client.encoding.offset(&tree.source, position);
        let (start, end) = (offset(range.start), offset(range.end));
        found
            .retain(|token| start < token.range.end as usize && (token.range.start as usize) < end);
    }
    let ends = found.iter();
    let ends = ends.flat_map(|token| [token.range.start, token.range.end]);
    let positions = Positions::new(client.encoding, tree.source.as_bytes(), ends.collect());
    let mut line = 0;
    let mut start = 0;
    let mut data = Vec::new();
    for token in found {
        let Some(kind) = legend.kind(token.kind) else {
            continue;
        };
        let Range {
            start: from,
            end: to,
        } = positions.range(token.range);
        if from.line > line {
            start = 0;
        }
        data.push(SemanticToken {
            delta_line: from.line - line,
            delta_start: from.character - start,
            length: to.character - from.character,
            token_type: kind,
            token_modifiers_bitset: legend.modifiers(token.modifiers),
        });
        (line, start) = (from.line, from.character);
    }
    json!(SemanticTokens {
        result_id: None,
        data,
    })
}
