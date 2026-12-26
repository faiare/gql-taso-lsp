//! 参照の輪を見つける。

/// 輪で行き来できる所ごとの番号。`edges[n]` は、`n` から直接に行ける所。
///
/// Tarjan の強連結成分。長くつながった入力でもスタックがあふれないよう、再帰しない。
pub fn components(edges: &[Vec<usize>]) -> Vec<usize> {
    const NEW: usize = usize::MAX;
    let count = edges.len();
    let mut order = vec![NEW; count];
    let mut lowest = vec![0; count];
    let mut component = vec![NEW; count];
    let mut open: Vec<usize> = Vec::new();
    let mut next = 0;
    // いま調べている道と、それぞれの次に見る辺。
    let mut path: Vec<(usize, usize)> = Vec::new();
    for root in 0..count {
        if order[root] != NEW {
            continue;
        }
        path.push((root, 0));
        while let Some((node, edge)) = path.pop() {
            if edge == 0 {
                order[node] = next;
                lowest[node] = next;
                next += 1;
                open.push(node);
            }
            if let Some(target) = edges[node].get(edge).copied() {
                path.push((node, edge + 1));
                if order[target] == NEW {
                    path.push((target, 0));
                } else if component[target] == NEW {
                    lowest[node] = lowest[node].min(order[target]);
                }
                continue;
            }
            if lowest[node] == order[node] {
                while let Some(member) = open.pop() {
                    component[member] = node;
                    if member == node {
                        break;
                    }
                }
            }
            if let Some((parent, _)) = path.last() {
                lowest[*parent] = lowest[*parent].min(lowest[node]);
            }
        }
    }
    component
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_on_a_cycle_share_a_component() {
        // 0 → 1 → 2 → 0、2 → 3 → 3、4 → 0。
        let found = components(&[vec![1], vec![2], vec![3, 0], vec![3], vec![0, 0]]);
        assert_eq!(found[0], found[1]);
        assert_eq!(found[1], found[2]);
        assert_ne!(found[2], found[3]);
        assert_ne!(found[4], found[0]);
        let long: Vec<Vec<usize>> = (0..200_000).map(|n| vec![(n + 1) % 200_000]).collect();
        let found = components(&long);
        assert!(found.iter().all(|component| *component == found[0]));
    }
}
