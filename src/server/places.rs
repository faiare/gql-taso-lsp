//! ファイルの中の場所を、相手の受け取れる形にする。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use lsp_types::{Location, Range, Uri};

use super::position::Positions;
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

    fn source(&mut self, path: &Arc<Path>) -> Option<&Arc<str>> {
        let snapshot = self.snapshot;
        let source = self.sources.entry(path.clone());
        source.or_insert_with(|| snapshot.text(path)).as_ref()
    }

    /// 読めないファイルなら `None`。
    pub fn range(&mut self, path: &Arc<Path>, range: TextRange) -> Option<Range> {
        let encoding = self.client.encoding;
        let source = self.source(path)?;
        Some(encoding.range(source.as_bytes(), range))
    }

    /// 1 つのファイルの `places` の範囲。多くても、ファイルを 1 度だけ数える。
    pub fn ranges(&mut self, path: &Arc<Path>, places: &[Place]) -> Option<Vec<Range>> {
        let encoding = self.client.encoding;
        let source = self.source(path)?;
        let ends = places.iter();
        let ends = ends.flat_map(|place| [place.range.start, place.range.end]);
        let positions = Positions::new(encoding, source.as_bytes(), ends.collect());
        let ranges = places.iter().map(|place| positions.range(place.range));
        Some(ranges.collect())
    }

    /// ファイルの順の `places` の、ファイルごとの範囲。相手の開けないもの（初めからある宣言）と、読めない
    /// ファイルのものは除く。
    pub fn files(&mut self, places: &[Place]) -> Vec<(Uri, Vec<Range>)> {
        let files = places.chunk_by(|one, other| one.path == other.path);
        let files = files.filter_map(|file| {
            let path = &file[0].path;
            Some((self.snapshot.uri(path)?, self.ranges(path, file)?))
        });
        files.collect()
    }

    /// `places` の場所。[`Self::files`] と同じものを除く。
    pub fn locations(&mut self, places: &[Place]) -> Vec<Location> {
        locations(&self.files(places)).collect()
    }
}

/// [`Places::files`] の、1 つずつの場所。
pub fn locations(files: &[(Uri, Vec<Range>)]) -> impl Iterator<Item = Location> + Clone {
    files.iter().flat_map(|(uri, ranges)| {
        let ranges = ranges.iter();
        ranges.map(|range| Location::new(uri.clone(), *range))
    })
}
