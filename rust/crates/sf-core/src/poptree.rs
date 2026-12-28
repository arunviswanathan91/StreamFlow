//! Populations as a tree: each joined to the ones it is most like, by the shortest set of links that joins them all (the
//! minimum spanning tree, as SPADE and FlowSOM draw their clusters: Qiu et al. 2011; Van Gassen et al. 2015), and a
//! flat drawing of it in which the distance on paper follows the number of links between two populations
//! (stress majorization, Gansner et al. 2004). Written from those papers.

/// The minimum spanning tree over `n` points of `d` values (Euclidean): `(a, b, distance)`, n - 1 links.
pub fn tree(x: &[f64], d: usize) -> Result<Vec<(usize, usize, f64)>, String> {
    if d == 0 || x.is_empty() || x.len() % d != 0 || x.iter().any(|v| !v.is_finite()) {
        return Err("the tree needs one finite value per population and marker".into());
    }
    let n = x.len() / d;
    let far = |a: usize, b: usize| (0..d).map(|j| (x[a * d + j] - x[b * d + j]).powi(2)).sum::<f64>().sqrt();
    let mut near: Vec<(f64, usize)> = (0..n).map(|i| (far(0, i), 0)).collect();
    let mut inside = vec![false; n];
    inside[0] = true;
    let mut out = Vec::with_capacity(n - 1);
    for _ in 1..n {
        let k = (0..n).filter(|&i| !inside[i]).min_by(|&a, &b| near[a].0.total_cmp(&near[b].0)).ok_or("no point left")?;
        out.push((near[k].1, k, near[k].0));
        inside[k] = true;
        for i in 0..n {
            let v = far(k, i);
            if !inside[i] && v < near[i].0 {
                near[i] = (v, k);
            }
        }
    }
    Ok(out)
}

/// Where each of the tree's `n` points is drawn; one link is about one unit long. The same tree gives the same drawing.
pub fn layout(n: usize, links: &[(usize, usize, f64)]) -> Vec<(f64, f64)> {
    let mut next = vec![vec![]; n];
    for &(a, b, _) in links {
        next[a].push(b);
        next[b].push(a);
    }
    // links between every two points
    let mut hop = vec![0.0f64; n * n];
    let mut order = Vec::new();
    for s in 0..n {
        let (mut seen, mut queue) = (vec![false; n], std::collections::VecDeque::from([s]));
        seen[s] = true;
        while let Some(u) = queue.pop_front() {
            if s == 0 {
                order.push(u);
            }
            for &v in &next[u] {
                if !seen[v] {
                    seen[v] = true;
                    hop[s * n + v] = hop[s * n + u] + 1.0;
                    queue.push_back(v);
                }
            }
        }
    }
    // start: a fan from the middle of the tree, each branch in a slice as wide as its number of ends, so nothing crosses
    let root = (0..n).min_by(|&a, &b| (0..n).map(|i| hop[a * n + i]).fold(0.0, f64::max).total_cmp(&(0..n).map(|i| hop[b * n + i]).fold(0.0, f64::max))).unwrap_or(0);
    let mut p = vec![(0.0, 0.0); n];
    fn ends(u: usize, from: usize, next: &[Vec<usize>]) -> usize {
        next[u].iter().filter(|&&v| v != from).map(|&v| ends(v, u, next)).sum::<usize>().max(1)
    }
    let mut todo = vec![(root, usize::MAX, 0.0, std::f64::consts::TAU, 0.0)];
    while let Some((u, from, a0, a1, r)) = todo.pop() {
        let mid = (a0 + a1) / 2.0;
        p[u] = (r * f64::cos(mid), r * f64::sin(mid));
        let kids: Vec<usize> = next[u].iter().copied().filter(|&v| v != from).collect();
        let all: usize = kids.iter().map(|&v| ends(v, u, &next)).sum();
        let mut a = a0;
        for v in kids {
            let w = (a1 - a0) * ends(v, u, &next) as f64 / all.max(1) as f64;
            todo.push((v, u, a, a + w, r + 1.0));
            a += w;
        }
    }
    for _ in 0..300 {
        let mut q = p.clone();
        for i in 0..n {
            let (mut x, mut y, mut w) = (0.0, 0.0, 0.0);
            for j in (0..n).filter(|&j| j != i && hop[i * n + j] > 0.0) {
                let h = hop[i * n + j];
                let (dx, dy) = (p[i].0 - p[j].0, p[i].1 - p[j].1);
                let far = dx.hypot(dy).max(1e-9);
                let k = 1.0 / (h * h);
                x += k * (p[j].0 + h * dx / far);
                y += k * (p[j].1 + h * dy / far);
                w += k;
            }
            if w > 0.0 {
                q[i] = (x / w, y / w);
            }
        }
        p = q;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_joins_each_point_to_its_nearest_and_is_shortest() {
        // on a line at 0, 1, 3, 7: the links are the gaps
        let mut t: Vec<f64> = tree(&[3.0, 0.0, 7.0, 1.0], 1).unwrap().iter().map(|e| e.2).collect();
        t.sort_by(f64::total_cmp);
        assert_eq!(t, vec![1.0, 2.0, 4.0]);
        assert!(tree(&[1.0], 1).unwrap().is_empty());
        assert!(tree(&[1.0, f64::NAN], 1).is_err() && tree(&[1.0, 2.0, 3.0], 2).is_err());
    }

    #[test]
    fn the_drawing_keeps_points_apart_and_links_short() {
        // a star of three arms, four long
        let mut links = Vec::new();
        for arm in 0..3 {
            for k in 0..4 {
                let me = 1 + arm * 4 + k;
                links.push((if k == 0 { 0 } else { me - 1 }, me, 1.0));
            }
        }
        let p = layout(13, &links);
        let far = |a: usize, b: usize| (p[a].0 - p[b].0).hypot(p[a].1 - p[b].1);
        for &(a, b, _) in &links {
            assert!((0.6..1.4).contains(&far(a, b)), "{}", far(a, b));
        }
        for a in 0..13 {
            for b in 0..a {
                assert!(far(a, b) > 0.5, "{a} {b} {}", far(a, b));
            }
        }
        assert_eq!(p, layout(13, &links));
        assert_eq!(layout(1, &[]), vec![(0.0, 0.0)]);
    }
}
