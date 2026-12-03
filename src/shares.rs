//! Directories shared among grants (§7.3, §8.1).
//!
//! A grant directory usually belongs to one grant. Several grants can also
//! list the same directory, each taking a share of it, written in the config
//! as `"~/carbon_mapping@0.25"` or `"~/carbon_mapping@25%"`. Grants that list
//! it without a share split whatever the written shares leave, evenly. What no
//! grant takes is unassigned. The directory's storage, its file counts and
//! the hours of jobs run in it are all divided the same way.

/// Shares within this of 1 count as all of it, so rounding in a stored label
/// never leaves a sliver unassigned.
const WHOLE: f64 = 1e-6;

/// The precision of [`Shares::divide`]: a billionth.
const SCALE: u128 = 1_000_000_000;

/// How much of something each grant gets, in config order. Each share is
/// more than 0 and they add up to at most 1; the rest is unassigned.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shares(Vec<(String, f64)>);

impl Shares {
    pub fn new(parts: Vec<(String, f64)>) -> Shares {
        Shares(parts)
    }

    /// One grant taking all of it.
    pub fn whole(id: &str) -> Shares {
        Shares(vec![(id.to_string(), 1.0)])
    }

    /// No grant takes any of it.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn parts(&self) -> &[(String, f64)] {
        &self.0
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(id, _)| id.as_str())
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids().any(|i| i == id)
    }

    /// The grant's share, 0 if it has none.
    pub fn share_of(&self, id: &str) -> f64 {
        self.0.iter().filter(|(i, _)| i == id).map(|(_, s)| s).sum()
    }

    /// The part no grant takes.
    pub fn unassigned(&self) -> f64 {
        let rest = 1.0 - self.0.iter().map(|(_, s)| s).sum::<f64>();
        if rest < WHOLE { 0.0 } else { rest }
    }

    /// Whether one grant takes all of it, as when a directory isn't shared.
    pub fn is_whole(&self) -> bool {
        self.0.len() == 1 && self.unassigned() == 0.0
    }

    /// The same shares, with what no grant takes given to `label`, so the
    /// shares add up to 1.
    pub fn with_rest(mut self, label: &str) -> Shares {
        let rest = self.unassigned();
        if rest > 0.0 || self.0.is_empty() {
            self.0.push((
                label.to_string(),
                if self.0.is_empty() { 1.0 } else { rest },
            ));
        }
        self
    }

    /// Relabels each grant, keeping its share.
    pub fn map_ids(self, f: impl Fn(String) -> String) -> Shares {
        Shares(self.0.into_iter().map(|(id, s)| (f(id), s)).collect())
    }

    /// The form stored in the catalog and in archive records: the grant's ID
    /// when one grant takes all, otherwise `A@0.25+B@0.75`. `None` when no
    /// grant takes any.
    pub fn label(&self) -> Option<String> {
        if self.0.is_empty() {
            return None;
        }
        if self.is_whole() {
            return Some(self.0[0].0.clone());
        }
        let parts: Vec<String> = self
            .0
            .iter()
            .map(|(id, s)| format!("{id}@{}", fraction(*s)))
            .collect();
        Some(parts.join("+"))
    }

    /// Reads a stored [`label`](Self::label) back. A plain grant ID, which is
    /// how everything was recorded before directories could be shared, is
    /// that grant taking all.
    pub fn from_label(label: &str) -> Shares {
        let parts = label
            .split('+')
            .map(|part| {
                let parsed = part.rsplit_once('@').and_then(|(id, s)| {
                    let s: f64 = s.parse().ok()?;
                    (s.is_finite() && s > 0.0).then(|| (id.to_string(), s.min(1.0)))
                });
                parsed.unwrap_or_else(|| (part.to_string(), 1.0))
            })
            .collect();
        Shares(parts)
    }

    /// For people: `A` when one grant takes all, otherwise `A 25%, B 75%`.
    /// Empty when no grant takes any.
    pub fn display(&self) -> String {
        if self.is_whole() {
            return self.0[0].0.clone();
        }
        let parts: Vec<String> = self
            .0
            .iter()
            .map(|(id, s)| format!("{id} {}", percent(*s)))
            .collect();
        parts.join(", ")
    }

    /// "grant A", or "grants A 25%, B 75%", for sentences.
    pub fn describe(&self) -> String {
        match self.0.len() {
            0 => "no grant".to_string(),
            1 => format!("grant {}", self.display()),
            _ => format!("grants {}", self.display()),
        }
    }

    /// The name used in archive IDs and remote directories: the grant's ID,
    /// `shared` for a directory several grants share, or `unassigned`.
    pub fn name(&self) -> &str {
        match self.0.as_slice() {
            [] => "unassigned",
            [(id, _)] => id,
            _ => "shared",
        }
    }

    /// Divides `n` (bytes, files) among the grants. The parts are rounded so
    /// they add up exactly, giving the odd units to the largest remainders.
    /// Returns each grant's part, in order, and what's left unassigned.
    pub fn divide(&self, n: u64) -> (Vec<u64>, u64) {
        let weights: Vec<u128> = self
            .0
            .iter()
            .map(|(_, s)| (s * SCALE as f64).round() as u128)
            .collect();
        let total: u128 = weights.iter().sum();
        if total == 0 {
            return (vec![0; weights.len()], n);
        }
        let n = u128::from(n);
        let assigned = if self.unassigned() == 0.0 {
            n
        } else {
            ((n * total + SCALE / 2) / SCALE).min(n)
        };
        let mut parts: Vec<u128> = weights.iter().map(|w| assigned * w / total).collect();
        let mut short = assigned - parts.iter().sum::<u128>();
        let mut order: Vec<usize> = (0..parts.len()).collect();
        order.sort_by_key(|&i| (std::cmp::Reverse(assigned * weights[i] % total), i));
        for i in order {
            if short == 0 {
                break;
            }
            parts[i] += 1;
            short -= 1;
        }
        let parts = parts.into_iter().map(|p| p as u64).collect();
        (parts, (n - assigned) as u64)
    }
}

/// A share as a percentage: `25%`, `33.3%`.
pub fn percent(share: f64) -> String {
    let p = share * 100.0;
    if p > 0.0 && p < 0.1 {
        "<0.1%".to_string()
    } else if (p - p.round()).abs() < 0.05 {
        format!("{p:.0}%")
    } else {
        format!("{p:.1}%")
    }
}

/// A share as a short decimal, for labels: `0.25`, `0.333333333`.
fn fraction(share: f64) -> String {
    let text = format!("{share:.9}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Splits a `dirs` entry into its path and its share, if one is written:
/// `~/data@0.25` and `~/data@25%` are `~/data` with 0.25. An `@` that isn't
/// followed by a number is part of the path. A number out of range is an
/// error, since it's almost certainly a mistake.
pub fn parse_entry(entry: &str) -> Result<(&str, Option<f64>), String> {
    let Some((path, suffix)) = entry.rsplit_once('@') else {
        return Ok((entry, None));
    };
    let (number, scale) = match suffix.strip_suffix('%') {
        Some(n) => (n, 100.0),
        None => (suffix, 1.0),
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Ok((entry, None));
    }
    let Ok(value) = number.parse::<f64>() else {
        return Ok((entry, None));
    };
    let share = value / scale;
    if share > 0.0 && share <= 1.0 + 1e-9 {
        Ok((path, Some(share.min(1.0))))
    } else {
        Err(format!(
            "@{suffix} isn't a share; write a fraction more than 0 and at most 1, such as @0.25, or a percentage, such as @25%"
        ))
    }
}

/// Whether a directory's path, written as a plain `dirs` entry, would be read
/// as having a share. Such paths are written as `{ path = "..." }` instead.
pub fn needs_table(path: &str) -> bool {
    !matches!(parse_entry(path), Ok((_, None)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shares(parts: &[(&str, f64)]) -> Shares {
        Shares::new(parts.iter().map(|(id, s)| (id.to_string(), *s)).collect())
    }

    #[test]
    fn parses_entries() {
        assert_eq!(parse_entry("~/data"), Ok(("~/data", None)));
        assert_eq!(parse_entry("~/data@0.25"), Ok(("~/data", Some(0.25))));
        assert_eq!(parse_entry("~/data@25%"), Ok(("~/data", Some(0.25))));
        assert_eq!(parse_entry("~/data@.5"), Ok(("~/data", Some(0.5))));
        assert_eq!(parse_entry("~/data@1"), Ok(("~/data", Some(1.0))));
        assert_eq!(parse_entry("~/data@100%"), Ok(("~/data", Some(1.0))));
        // Not numbers, so part of the name.
        assert_eq!(parse_entry("~/me@host"), Ok(("~/me@host", None)));
        assert_eq!(parse_entry("~/tool@1.2.3"), Ok(("~/tool@1.2.3", None)));
        assert_eq!(parse_entry("~/x@"), Ok(("~/x@", None)));
        assert_eq!(parse_entry("~/x@nan"), Ok(("~/x@nan", None)));
        // Numbers out of range.
        assert!(parse_entry("~/data@0").is_err());
        assert!(parse_entry("~/data@25").is_err());
        assert!(parse_entry("~/data@150%").is_err());
        assert!(needs_table("~/backup@2024"));
        assert!(needs_table("~/runs@0.5"));
        assert!(!needs_table("~/me@host"));
    }

    #[test]
    fn divides_exactly() {
        let thirds = shares(&[("A", 1.0 / 3.0), ("B", 1.0 / 3.0), ("C", 1.0 / 3.0)]);
        assert_eq!(thirds.divide(10), (vec![4, 3, 3], 0));
        assert_eq!(thirds.divide(0), (vec![0, 0, 0], 0));
        let quarter = shares(&[("A", 0.25), ("B", 0.75)]);
        assert_eq!(quarter.divide(1_000_003), (vec![250_001, 750_002], 0));
        // A quarter claimed, the rest unassigned.
        assert_eq!(shares(&[("A", 0.25)]).divide(10), (vec![3], 7));
        assert_eq!(Shares::default().divide(10), (vec![], 10));
        // Large values stay exact.
        let big = 9_007_199_254_740_993;
        let (parts, rest) = quarter.divide(big);
        assert_eq!(parts.iter().sum::<u64>() + rest, big);
    }

    #[test]
    fn labels_round_trip() {
        assert_eq!(Shares::whole("A").label().as_deref(), Some("A"));
        assert_eq!(Shares::from_label("A"), Shares::whole("A"));
        let split = shares(&[("A", 0.25), ("B", 0.75)]);
        assert_eq!(split.label().as_deref(), Some("A@0.25+B@0.75"));
        assert_eq!(Shares::from_label("A@0.25+B@0.75"), split);
        let thirds = shares(&[("A", 1.0 / 3.0), ("B", 2.0 / 3.0)]);
        let back = Shares::from_label(&thirds.label().unwrap());
        assert_eq!(back.unassigned(), 0.0);
        assert_eq!(back.divide(3), (vec![1, 2], 0));
        assert_eq!(Shares::default().label(), None);
    }

    #[test]
    fn displays() {
        assert_eq!(Shares::whole("A").display(), "A");
        assert_eq!(shares(&[("A", 0.25)]).display(), "A 25%");
        assert_eq!(
            shares(&[("A", 1.0 / 3.0), ("B", 2.0 / 3.0)]).display(),
            "A 33.3%, B 66.7%"
        );
        assert_eq!(
            shares(&[("A", 0.5), ("B", 0.5)]).describe(),
            "grants A 50%, B 50%"
        );
        assert_eq!(shares(&[("A", 0.5), ("B", 0.5)]).name(), "shared");
        assert_eq!(shares(&[("A", 0.25)]).name(), "A");
        assert_eq!(
            shares(&[("A", 0.25)]).with_rest("(unassigned)"),
            shares(&[("A", 0.25), ("(unassigned)", 0.75)])
        );
        assert_eq!(
            Shares::default().with_rest("(unassigned)"),
            Shares::whole("(unassigned)")
        );
    }
}
