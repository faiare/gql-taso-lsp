//! 尋ねられた位置と、そこの名前。

use std::path::Path;
use std::sync::Arc;

use lsp_types::{Position, Range};

use super::query::{Client, Snapshot};
use crate::declarations::Origin;
use crate::sources::Sources as _;
use crate::syntax::Tree;
use crate::text::TextRange;

pub struct Pointed<'a> {
    pub snapshot: &'a Snapshot,
    pub client: Client,
    pub path: &'a Path,
    position: Position,
    /// 読めないファイルなら `None`。
    tree: Option<Arc<Tree>>,
}

impl<'a> Pointed<'a> {
    pub fn new(snapshot: &'a Snapshot, path: &'a Path, position: Position, client: Client) -> Self {
        Self {
            snapshot,
            client,
            path,
            position,
            tree: snapshot.tree(path),
        }
    }

    /// 尋ねられたファイルと、カーソルの位置。
    pub fn origin(&self) -> Option<(Origin<'_>, u32)> {
        let tree = self.tree.as_deref()?;
        let offset = self.client.encoding.offset(&tree.source, self.position);
        let origin = Origin {
            index: &self.snapshot.index,
            sources: self.snapshot,
            path: self.path,
            tree,
        };
        Some((origin, u32::try_from(offset).unwrap_or(u32::MAX)))
    }

    /// 尋ねられたファイルの中の範囲。
    pub fn range(&self, origin: &Origin, range: TextRange) -> Range {
        let source = origin.tree.source.as_bytes();
        self.client.encoding.range(source, range)
    }
}
