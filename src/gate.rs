//! 大きなファイルの構文木を、同時にいくつも持たないための制限。

use std::sync::{Condvar, Mutex, PoisonError};

/// 同時に構文木を持つ、ファイルの大きさの合計の上限。構文木は、詰めて書いたファイルの 70 倍ほどになるので、
/// 大きなファイルがコアの数だけ重なると、メモリを使い尽くす。
const MAX_PARSED: u64 = 16 * 1024 * 1024;

/// これより小さいファイルは、[`MAX_PARSED`] に数えない。
const SMALL: u64 = 256 * 1024;

static PARSED: Gate = Gate::new(MAX_PARSED);

/// 大きさ `size` のファイルを解析する前に呼び、構文木を使い終えるまで持つ。空くまで待つ。
///
/// 持ったまま、もう 1 度呼んだり、`rayon` の処理を待ったりしない。互いに待って止まる。
pub fn reserve(size: u64) -> Option<Pass<'static>> {
    (size >= SMALL).then(|| PARSED.enter(size))
}

/// 同時に使う量を、上限までに抑える。上限を超えるものは、1 つだけで使う。
struct Gate {
    limit: u64,
    used: Mutex<u64>,
    freed: Condvar,
}

/// 捨てると、使った量を返す。
#[must_use]
pub struct Pass<'a>(&'a Gate, u64);

impl Gate {
    const fn new(limit: u64) -> Self {
        Self {
            limit,
            used: Mutex::new(0),
            freed: Condvar::new(),
        }
    }

    /// 空くまで待つ。
    fn enter(&self, size: u64) -> Pass<'_> {
        let used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        let is_full = |used: &mut u64| *used > 0 && *used + size > self.limit;
        let used = self.freed.wait_while(used, is_full);
        *used.unwrap_or_else(PoisonError::into_inner) += size;
        Pass(self, size)
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        let Self(gate, size) = self;
        *gate.used.lock().unwrap_or_else(PoisonError::into_inner) -= *size;
        gate.freed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn large_files_are_parsed_within_a_total_size() {
        let gate = Gate::new(10);
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for at in 0..40 {
                let (gate, now, most) = (&gate, &now, &most);
                // 上限を超えるものも、いつまでも待たせない。
                let size = [4, 6, 25][at % 3];
                scope.spawn(move || {
                    let _pass = gate.enter(size as u64);
                    let used = now.fetch_add(size, Ordering::SeqCst) + size;
                    most.fetch_max(if used == 25 { 0 } else { used }, Ordering::SeqCst);
                    std::thread::yield_now();
                    now.fetch_sub(size, Ordering::SeqCst);
                });
            }
        });
        assert!(most.into_inner() <= 10);
        assert_eq!(*gate.used.lock().unwrap(), 0);
    }
}
