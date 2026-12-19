//! Version order by Semantic Versioning, so `0.2.0-alpha.2` comes after
//! `0.2.0-alpha.1` and before `0.2.0`. Sup never offers an older or equal
//! version.

pub use semver::Version;

/// Parse `0.2.0`, `v0.2.0` or `0.2.0-alpha.1`. Build metadata is kept but
/// does not change the order.
pub fn parse(text: &str) -> Option<Version> {
    let text = text.trim();
    let text = text
        .strip_prefix('v')
        .or_else(|| text.strip_prefix('V'))
        .unwrap_or(text);
    Version::parse(text).ok()
}

/// Whether `candidate` is strictly newer than `current`.
pub fn newer(candidate: &Version, current: &Version) -> bool {
    candidate.cmp_precedence(current).is_gt()
}

/// Whether a version carries a pre-release tag.
pub fn is_prerelease(v: &Version) -> bool {
    !v.pre.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        parse(s).unwrap()
    }

    #[test]
    fn pre_releases_sort_before_their_release() {
        let order = [
            "0.1.0",
            "0.2.0-alpha",
            "0.2.0-alpha.1",
            "0.2.0-alpha.2",
            "0.2.0-alpha.10",
            "0.2.0-beta",
            "0.2.0-beta.2",
            "0.2.0-rc.1",
            "0.2.0",
            "0.2.1",
            "0.10.0",
            "1.0.0-alpha",
            "1.0.0",
        ];
        for pair in order.windows(2) {
            assert!(newer(&v(pair[1]), &v(pair[0])), "{} > {}", pair[1], pair[0]);
            assert!(
                !newer(&v(pair[0]), &v(pair[1])),
                "{} < {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn equal_and_older_versions_are_not_newer() {
        assert!(!newer(&v("0.2.0"), &v("0.2.0")));
        assert!(!newer(&v("0.2.0+build.5"), &v("0.2.0+build.4")));
        assert!(!newer(&v("0.1.9"), &v("0.2.0-alpha.1")));
    }

    #[test]
    fn tags_parse_with_or_without_a_v() {
        assert_eq!(v("v0.2.0"), v("0.2.0"));
        assert_eq!(v(" V1.2.3-rc.1 "), v("1.2.3-rc.1"));
        assert!(parse("latest").is_none());
        assert!(parse("1.2").is_none());
        assert!(is_prerelease(&v("0.2.0-alpha.1")));
        assert!(!is_prerelease(&v("0.2.0")));
    }
}
