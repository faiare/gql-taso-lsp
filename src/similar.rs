//! 綴りの近い名前。「もしかして」に使う。

/// 見せる数。
const SHOWN: usize = 3;

/// `names` のうち、`name` に近いもの。近い順で、同じ近さなら名前の順。
#[must_use]
pub fn similar<'a>(name: &str, names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let wanted: Vec<char> = name.to_lowercase().chars().collect();
    // 長い名前ほど、多くの違いを許す。
    let limit = wanted.len() * 2 / 5 + 1;
    let mut rows = Rows::default();
    let mut found: Vec<(usize, &str)> = names
        .into_iter()
        .filter(|other| *other != name)
        .filter_map(|other| Some((rows.distance(&wanted, other, limit)?, other)))
        .collect();
    found.sort_unstable();
    found.dedup();
    let found = found.into_iter().take(SHOWN);
    found.map(|(_, name)| name.to_owned()).collect()
}

/// 前の行までの計算。名前ごとに作り直さない。
#[derive(Default)]
struct Rows {
    other: Vec<char>,
    before: Vec<usize>,
    above: Vec<usize>,
    current: Vec<usize>,
}

impl Rows {
    /// 1 文字の書き足し・削除・置き換えと、隣との入れ替えを 1 と数えた違い。大文字と小文字だけの違いは 0。
    /// `limit` を超えれば `None`。
    fn distance(&mut self, wanted: &[char], other: &str, limit: usize) -> Option<usize> {
        self.other.clear();
        self.other
            .extend(other.chars().flat_map(char::to_lowercase));
        if self.other.len().abs_diff(wanted.len()) > limit {
            return None;
        }
        if self.other == wanted {
            return Some(0);
        }
        self.above.clear();
        self.above.extend(0..=wanted.len());
        self.before.clone_from(&self.above);
        for (i, character) in self.other.iter().enumerate() {
            self.current.clear();
            self.current.push(i + 1);
            for (j, expected) in wanted.iter().enumerate() {
                let replaced = self.above[j] + usize::from(character != expected);
                let mut least = replaced.min(self.above[j + 1] + 1).min(self.current[j] + 1);
                if i > 0 && j > 0 && *character == wanted[j - 1] && self.other[i - 1] == *expected {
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
        assert_eq!(similar("nmae", names), ["NAME", "name", "game"]);
        assert_eq!(similar("Name", names), ["NAME", "name", "game"]);
        assert_eq!(similar("descripton", names), ["description"]);
        assert!(similar("createdAt", names).is_empty());
        assert!(similar("name", ["name"]).is_empty());
        assert!(similar("", ["あいう"]).is_empty());
    }
}
