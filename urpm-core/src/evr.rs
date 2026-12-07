//! Version comparison following `rpmvercmp`.
//!
//! The implementation mirrors rpm: segments are separated by non-alphanumeric
//! characters (except `~` and `^`), numeric segments compare as numbers, and
//! alphabetic segments compare bytewise. `~` sorts below any value, `^` sorts
//! above the end of the string but below any following segment.
//!
//! Note: `^` appeared in rpm.org 4.14. The target rpm 5.4.10 may not support it
//! in `rpmvercmp`; the difference is covered by on-target tests (RES-1).

use std::cmp::Ordering;

use urpm_api::Evr;

/// Compares two EVR values: epoch, then version, then release.
pub fn compare(a: &Evr, b: &Evr) -> Ordering {
    a.epoch
        .cmp(&b.epoch)
        .then_with(|| compare_versions(&a.version, &b.version))
        .then_with(|| compare_versions(&a.release, &b.release))
}

/// Compares two version strings using `rpmvercmp`.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    rpmvercmp(a.as_bytes(), b.as_bytes())
}

fn is_alnum(c: u8) -> bool {
    c.is_ascii_alphanumeric()
}

fn rpmvercmp(a: &[u8], b: &[u8]) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }

    let mut i = 0;
    let mut j = 0;

    loop {
        while i < a.len() && !is_alnum(a[i]) && a[i] != b'~' && a[i] != b'^' {
            i += 1;
        }
        while j < b.len() && !is_alnum(b[j]) && b[j] != b'~' && b[j] != b'^' {
            j += 1;
        }

        let a_tilde = i < a.len() && a[i] == b'~';
        let b_tilde = j < b.len() && b[j] == b'~';
        if a_tilde || b_tilde {
            return match (a_tilde, b_tilde) {
                (true, true) => {
                    i += 1;
                    j += 1;
                    continue;
                }
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => unreachable!(),
            };
        }

        let a_caret = i < a.len() && a[i] == b'^';
        let b_caret = j < b.len() && b[j] == b'^';
        if a_caret || b_caret {
            if i >= a.len() {
                return Ordering::Less;
            }
            if j >= b.len() {
                return Ordering::Greater;
            }
            return match (a_caret, b_caret) {
                (true, true) => {
                    i += 1;
                    j += 1;
                    continue;
                }
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => unreachable!(),
            };
        }

        if i >= a.len() || j >= b.len() {
            break;
        }

        let a_digit = a[i].is_ascii_digit();
        let b_digit = b[j].is_ascii_digit();
        if a_digit != b_digit {
            return if a_digit {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }

        let (a_seg, a_next) = take_segment(a, i, a_digit);
        let (b_seg, b_next) = take_segment(b, j, b_digit);
        i = a_next;
        j = b_next;

        let cmp = if a_digit {
            compare_numeric(a_seg, b_seg)
        } else {
            a_seg.cmp(b_seg)
        };
        if cmp != Ordering::Equal {
            return cmp;
        }
    }

    match (i >= a.len(), j >= b.len()) {
        (true, true) => Ordering::Equal,
        (true, false) => {
            if b[j] == b'~' {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (false, true) => {
            if a[i] == b'~' {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (false, false) => unreachable!(),
    }
}

fn take_segment(s: &[u8], start: usize, digits: bool) -> (&[u8], usize) {
    let mut end = start;
    while end < s.len() && (s[end].is_ascii_digit() == digits) && is_alnum(s[end]) {
        end += 1;
    }
    (&s[start..end], end)
}

fn compare_numeric(a: &[u8], b: &[u8]) -> Ordering {
    let a = trim_leading_zeros(a);
    let b = trim_leading_zeros(b);
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn trim_leading_zeros(s: &[u8]) -> &[u8] {
    let mut start = 0;
    while start < s.len() && s[start] == b'0' {
        start += 1;
    }
    &s[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_versions() {
        assert_eq!(compare_versions("1.0", "1.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.0", "1.00"), Ordering::Equal);
        assert_eq!(compare_versions("1.0+1", "1.0.1"), Ordering::Equal);
        assert_eq!(compare_versions("", ""), Ordering::Equal);
    }

    #[test]
    fn numeric_segments() {
        assert_eq!(compare_versions("1.0", "1.1"), Ordering::Less);
        assert_eq!(compare_versions("1.9", "1.10"), Ordering::Less);
        assert_eq!(compare_versions("1.10", "1.9"), Ordering::Greater);
        assert_eq!(compare_versions("2", "10"), Ordering::Less);
    }

    #[test]
    fn alpha_segments() {
        assert_eq!(compare_versions("1.0a", "1.0b"), Ordering::Less);
        assert_eq!(compare_versions("1.0A", "1.0a"), Ordering::Less);
        assert_eq!(compare_versions("1.0alpha", "1.0beta"), Ordering::Less);
    }

    #[test]
    fn mixed_segments_numeric_is_newer() {
        assert_eq!(compare_versions("1.0a", "1.0.1"), Ordering::Less);
        assert_eq!(compare_versions("1.0.1", "1.0a"), Ordering::Greater);
    }

    #[test]
    fn longer_is_newer() {
        assert_eq!(compare_versions("1.0", "1.0.1"), Ordering::Less);
        assert_eq!(compare_versions("1.0.1", "1.0"), Ordering::Greater);
    }

    #[test]
    fn tilde_sorts_lower() {
        assert_eq!(compare_versions("1.0~rc1", "1.0"), Ordering::Less);
        assert_eq!(compare_versions("1.0", "1.0~rc1"), Ordering::Greater);
        assert_eq!(compare_versions("1.0~rc1", "1.0~rc2"), Ordering::Less);
        assert_eq!(compare_versions("1.0~rc1", "1.0.1"), Ordering::Less);
    }

    #[test]
    fn caret_sorts_after_base_but_before_next() {
        assert_eq!(compare_versions("1.0^git1", "1.0"), Ordering::Greater);
        assert_eq!(compare_versions("1.0", "1.0^git1"), Ordering::Less);
        assert_eq!(compare_versions("1.0^git1", "1.0.1"), Ordering::Less);
        assert_eq!(compare_versions("1.0^git1", "1.0a"), Ordering::Less);
        assert_eq!(compare_versions("1.0^git1", "1.0^git2"), Ordering::Less);
    }

    #[test]
    fn epoch_dominates() {
        let a = Evr::new(2, "1.0", "1");
        let b = Evr::new(1, "9.9", "9");
        assert_eq!(compare(&a, &b), Ordering::Greater);
    }

    #[test]
    fn release_is_compared_after_version() {
        let a = Evr::new(0, "1.0", "1");
        let b = Evr::new(0, "1.0", "2");
        assert_eq!(compare(&a, &b), Ordering::Less);
        let c = Evr::new(0, "1.0", "1.rosa2016.1");
        assert_eq!(compare(&a, &c), Ordering::Less);
    }
}

#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    prop_compose! {
        fn arb_component()(s in "[0-9A-Za-z.+_~^-]{0,12}") -> String { s }
    }

    prop_compose! {
        fn arb_evr()(
            epoch in 0u32..8,
            version in arb_component(),
            release in arb_component(),
        ) -> Evr { Evr::new(epoch, version, release) }
    }

    proptest! {
        #[test]
        fn comparison_is_antisymmetric(a in arb_evr(), b in arb_evr()) {
            prop_assert_eq!(compare(&a, &b), compare(&b, &a).reverse());
        }

        #[test]
        fn comparison_is_reflexive(a in arb_evr()) {
            prop_assert_eq!(compare(&a, &a), Ordering::Equal);
        }

        #[test]
        fn comparison_is_transitive(a in arb_evr(), b in arb_evr(), c in arb_evr()) {
            if compare(&a, &b) != Ordering::Greater && compare(&b, &c) != Ordering::Greater {
                prop_assert!(compare(&a, &c) != Ordering::Greater);
            }
        }

        #[test]
        fn comparison_never_panics(a in arb_evr(), b in arb_evr()) {
            let _ = compare(&a, &b);
        }
    }
}
