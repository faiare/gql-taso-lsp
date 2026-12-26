//! 索引に残していない、ファイルの中身。

use std::path::Path;
use std::sync::Arc;

use crate::syntax::Tree;

/// ファイルの中身を読む口。開いている文書は、ディスクでなくその内容を返す。
pub trait Sources: Sync {
    /// 初めからある宣言（[`crate::index::BUILTIN`]）も読める。読めなければ `None`。
    fn text(&self, path: &Path) -> Option<Arc<str>>;

    /// 扱わない種類のファイルなら `None`。
    fn tree(&self, path: &Path) -> Option<Arc<Tree>>;

    /// 利用者がいま開いている文書か。
    fn is_open(&self, _path: &Path) -> bool {
        false
    }
}
