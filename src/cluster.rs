//! Exact two-group clustering of one-dimensional data.
//!
//! Everything the decoder has to sort out is a one-dimensional "short or long?" question:
//! envelope samples (tone or silence), mark lengths (dit or dah), gap lengths (inside a letter,
//! between letters, between words). In one dimension the best two-group split is always a cut
//! point in the sorted values, so it can be found exactly by trying every cut, with no random
//! starts and no iteration that might settle somewhere worse.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Split {
    /// Mean of the lower group.
    pub low: f64,
    /// Mean of the upper group.
    pub high: f64,
    pub n_low: usize,
    pub n_high: usize,
    /// Share of the total variance that the split explains (Otsu's effectiveness measure).
    /// Close to 1 for two tight groups; about 0.64 when a single normal distribution is cut in half.
    pub eta: f64,
    /// Standard deviation of the values around their own group's mean.
    pub within_sd: f64,
}

impl Split {
    /// The point halfway between the two group means, where a new value is equally far from both.
    pub fn boundary(&self) -> f64 {
        (self.low + self.high) / 2.0
    }
}

/// Splits `values` into a lower and an upper group, minimising the summed squared distance of
/// each value from its own group's mean. Returns `None` for fewer than two distinct values.
pub fn two_means(values: &[f64]) -> Option<Split> {
    let mut v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if v.len() < 2 {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    // Centre on the mean first so the prefix sums of squares do not lose precision.
    let mean = v.iter().sum::<f64>() / n as f64;
    let mut s1 = vec![0.0; n + 1];
    let mut s2 = vec![0.0; n + 1];
    for (i, x) in v.iter().enumerate() {
        let x = x - mean;
        s1[i + 1] = s1[i] + x;
        s2[i + 1] = s2[i] + x * x;
    }
    let total = s2[n] - s1[n] * s1[n] / n as f64;
    if total <= 0.0 {
        return None;
    }
    let mut best: Option<(f64, usize)> = None;
    for i in 1..n {
        if v[i] == v[i - 1] {
            continue; // a cut between equal values is not a cut
        }
        let (a, b) = (i as f64, (n - i) as f64);
        let low = s2[i] - s1[i] * s1[i] / a;
        let up = (s2[n] - s2[i]) - (s1[n] - s1[i]).powi(2) / b;
        let sse = low + up;
        if best.is_none_or(|(b, _)| sse < b) {
            best = Some((sse, i));
        }
    }
    let (sse, i) = best?;
    Some(Split {
        low: s1[i] / i as f64 + mean,
        high: (s1[n] - s1[i]) / (n - i) as f64 + mean,
        n_low: i,
        n_high: n - i,
        eta: (1.0 - sse / total).clamp(0.0, 1.0),
        within_sd: (sse.max(0.0) / n as f64).sqrt(),
    })
}

/// The `p`-quantile (0 to 1) of `values`, by nearest rank. Reorders `values`.
pub fn quantile(values: &mut [f64], p: f64) -> f64 {
    assert!(!values.is_empty());
    let idx = ((values.len() - 1) as f64 * p.clamp(0.0, 1.0)).round() as usize;
    let (_, x, _) = values.select_nth_unstable_by(idx, |a, b| a.total_cmp(b));
    *x
}

/// Median of a slice, without reordering it.
pub fn median(values: &[f64]) -> f64 {
    let mut v = values.to_vec();
    quantile(&mut v, 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn sse(g: &[f64]) -> f64 {
        let m = g.iter().sum::<f64>() / g.len() as f64;
        g.iter().map(|x| (x - m).powi(2)).sum::<f64>()
    }

    /// Smallest within-group sum of squares over every possible way to cut the sorted values.
    fn brute_force(values: &[f64]) -> Option<f64> {
        let mut v = values.to_vec();
        v.sort_by(|a, b| a.total_cmp(b));
        (1..v.len())
            .filter(|&i| v[i] != v[i - 1])
            .map(|i| sse(&v[..i]) + sse(&v[i..]))
            .min_by(|a, b| a.total_cmp(b))
    }

    #[test]
    fn matches_brute_force_on_random_data() {
        let mut rng = Rng::new(11);
        for trial in 0..300 {
            let n = 2 + trial % 30;
            // Coarse values, so ties and repeated values are common.
            let values: Vec<f64> = (0..n)
                .map(|_| (rng.uniform() * 20.0).round() / 2.0)
                .collect();
            let fast = two_means(&values);
            let slow = brute_force(&values);
            match (fast, slow) {
                (None, None) => {}
                (Some(s), Some(best)) => {
                    let mut v = values.clone();
                    v.sort_by(|a, b| a.total_cmp(b));
                    let got = sse(&v[..s.n_low]) + sse(&v[s.n_low..]);
                    assert!((got - best).abs() < 1e-9, "{values:?}: {got} vs {best}");
                    assert_eq!(s.n_low + s.n_high, n);
                }
                _ => panic!("disagree on {values:?}"),
            }
        }
    }

    #[test]
    fn finds_dits_and_dahs() {
        let lengths = [58.0, 61.0, 183.0, 60.0, 177.0, 179.0, 62.0];
        let s = two_means(&lengths).unwrap();
        assert_eq!((s.n_low, s.n_high), (4, 3));
        assert!((s.low - 60.25).abs() < 1e-9);
        assert!((s.high - 179.666_666_666_666_66).abs() < 1e-9);
        assert!(s.eta > 0.99);
    }

    #[test]
    fn eta_tells_two_groups_from_one() {
        let mut rng = Rng::new(5);
        let one: Vec<f64> = (0..5000).map(|_| rng.gaussian()).collect();
        let eta = two_means(&one).unwrap().eta;
        assert!((eta - 2.0 / std::f64::consts::PI).abs() < 0.02, "eta {eta}");
        let two: Vec<f64> = (0..5000)
            .map(|i| rng.gaussian() * 0.1 + (i % 2) as f64)
            .collect();
        assert!(two_means(&two).unwrap().eta > 0.95);
    }

    #[test]
    fn degenerate_inputs() {
        assert_eq!(two_means(&[]), None);
        assert_eq!(two_means(&[3.0]), None);
        assert_eq!(two_means(&[2.0, 2.0, 2.0]), None);
        assert_eq!(two_means(&[f64::NAN, 1.0]), None);
        let s = two_means(&[1.0, 1.0, 5.0]).unwrap();
        assert_eq!((s.low, s.high, s.boundary()), (1.0, 5.0, 3.0));
    }

    #[test]
    fn quantiles() {
        let mut v = vec![5.0, 1.0, 4.0, 2.0, 3.0];
        assert_eq!(quantile(&mut v, 0.0), 1.0);
        assert_eq!(quantile(&mut v, 1.0), 5.0);
        assert_eq!(median(&[9.0, 1.0, 5.0]), 5.0);
    }
}
