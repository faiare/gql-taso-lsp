//! ファイルの中の場所を、相手の受け取れる形にする。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use lsp_types::{Location, Range};

use super::query::{Client, Snapshot};
use crate::declarations::Place;
use crate::sources::Sources as _;
use crate::text::TextRange;

/// 同じファイルは、1 度だけ読む。
pub struct Places<'a> {
    snapshot: &'a Snapshot,
    client: Client,
    /// 読めなかったファイルは `None`。
    sources: HashMap<Arc<Path>, Option<Arc<str>>>,
}

impl<'a> Places<'a> {
    pub fn new(snapshot: &'a Snapshot, client: Client) -> Self {
        Self {
            snapshot,
            client,
            sources: HashMap::new(),
        }
    }

    /// 読めないファイルなら `None`。
    pub fn range(&mut self, path: &Arc<Path>, range: TextRange) -> Option<Range> {
        let snapshot = self.snapshot;
        let source = self.sources.entry(path.clone());
        let source = source.or_insert_with(|| snapshot.text(path)).as_ref()?;
        Some(self.client.encoding.range(source.as_bytes(), range))
    }

    /// 相手の開けないもの（初めからある宣言）と、読めないファイルなら `None`。
    pub fn location(&mut self, place: &Place) -> Option<Location> {
        let uri = self.snapshot.uri(&place.path)?;
        Some(Location::new(uri, self.range(&place.path, place.range)?))
    }
}
