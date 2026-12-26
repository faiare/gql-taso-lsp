//! 綴りの近い名前。「もしかして」に使う。

use std::cell::Cell;

/// 見せる数。
const SHOWN: usize = 3;

/// これより長い名前には、近いものを探さない。比べる手間は、長さの 2 乗になる。
const MAX_LENGTH: usize = 100;

/// 比べる手間の上限。[`Rows::effort`] と同じ数え方。
///
/// GitHub のスキーマ（1000 ほどの型）では、1 つの書き間違いに 25 万までなので、80 は比べられる。
const MAX_EFFORT: usize = 20_000_000;

/// 近い名前を探すもの。1 回の診断で 1 つを使い、手間が [`MAX_EFFORT`] を超えたら、もう探さない。
#[derive(Default)]
pub struct Similar {
    effort: Cell<usize>,
}

impl Similar {
    /// `names` のうち、`name` に近いもの。近い順で、同じ近さなら名前の順。
    #[must_use]
    pub fn find<'a>(&self, name: &str, names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        if name.len() > MAX_LENGTH {
            return Vec::new();
        }
        // 長い名前ほど、多くの違いを許す。
        let mut limit = name.len() * 2 / 5 + 1;
        let mut rows = Rows {
            effort: self.effort.get(),
            ..Rows::default()
        };
        let mut found: Vec<(usize, &str)> = Vec::new();
        for other in names.into_iter().filter(|other| *other != name) {
            let distance = rows.distance(name.as_bytes(), other.as_bytes(), limit);
            if rows.effort > MAX_EFFORT {
                // 途中までの候補は、いちばん近いとは限らない。
                found.clear();
                break;
            }
            let Some(distance) = distance else {
                continue;
            };
            if let Err(at) = found.binary_search(&(distance, other)) {
                found.insert(at, (distance, other));
                found.truncate(SHOWN);
                // 揃ったら、いまの候補より遠いものは、終わりまで比べない。
                if found.len() == SHOWN {
                    limit = found[SHOWN - 1].0;
                }
            }
        }
        self.effort.set(rows.effort);
        found.into_iter().map(|(_, name)| name.to_owned()).collect()
    }
}

/// 前の行までの計算。名前ごとに作り直さない。
#[derive(Default)]
struct Rows {
    before: Vec<usize>,
    above: Vec<usize>,
    current: Vec<usize>,
    /// 比べた名前の数と、計算した升の数の合計。
    effort: usize,
}

impl Rows {
    /// 1 文字の書き足し・削除・置き換えと、隣との入れ替えを 1 と数えた違い。大文字と小文字だけの違いは 0。
    /// `limit` を超えれば `None`。
    fn distance(&mut self, wanted: &[u8], other: &[u8], limit: usize) -> Option<usize> {
        self.effort += 1;
        if other.len().abs_diff(wanted.len()) > limit {
            return None;
        }
        // 両端の同じ所は、違いに関わらない。
        let same = |(one, other): &(&u8, &u8)| one.eq_ignore_ascii_case(other);
        let start = wanted.iter().zip(other).take_while(same).count();
        let (wanted, other) = (&wanted[start..], &other[start..]);
        let ends = wanted.iter().rev().zip(other.iter().rev());
        let end = ends.take_while(same).count();
        let wanted = &wanted[..wanted.len() - end];
        let other = &other[..other.len() - end];
        self.above.clear();
        self.above.extend(0..=wanted.len());
        self.before.clone_from(&self.above);
        for (i, character) in other.iter().enumerate() {
            self.effort += wanted.len();
            self.current.clear();
            self.current.push(i + 1);
            for (j, expected) in wanted.iter().enumerate() {
                let is_same = character.eq_ignore_ascii_case(expected);
                let replaced = self.above[j] + usize::from(!is_same);
                let mut least = replaced.min(self.above[j + 1] + 1).min(self.current[j] + 1);
                if i > 0
                    && j > 0
                    && character.eq_ignore_ascii_case(&wanted[j - 1])
                    && other[i - 1].eq_ignore_ascii_case(expected)
                {
                    least = least.min(self.before[j - 1] + 1);
                }
                self.current.push(least);
            }
            if self.current.iter().all(|cell| *cell > limit) {
                return None;
            }
            std::mem::swap(&mut self.before, &mut self.above);
            std::mem::swap(&mut self.above, &mut self.current);
        }
        self.above.last().copied().filter(|found| *found <= limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_names_come_first() {
        let names = ["name", "names", "game", "description", "NAME", "id"];
        let near = Similar::default();
        let similar = |name, names: &[&'static str]| near.find(name, names.iter().copied());
        assert_eq!(similar("nmae", &names), ["NAME", "name", "game"]);
        assert_eq!(similar("Name", &names), ["NAME", "name", "game"]);
        assert_eq!(similar("descripton", &names), ["description"]);
        assert!(similar("createdAt", &names).is_empty());
        assert!(similar("name", &["name"]).is_empty());
        assert!(similar("", &["あいう"]).is_empty());
    }
}
