//! The GitHub release list: pick the newest release that is newer than the
//! running version and carries a signed manifest.

use crate::{Error, MANIFEST, SIGNATURE, version};
use serde::Deserialize;
use version::Version;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// A release worth looking at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub version: Version,
    /// The release page.
    pub page: String,
    pub manifest_url: String,
    pub signature_url: String,
}

/// The newest release in `json` (the API's release list) that is newer than
/// `current`. With `prereleases` off, releases marked as pre-releases and
/// versions with a pre-release tag are skipped. Drafts and releases without
/// both manifest assets are always skipped.
pub fn pick(json: &[u8], current: &Version, prereleases: bool) -> Result<Option<Candidate>, Error> {
    let releases: Vec<Release> =
        serde_json::from_slice(json).map_err(|e| Error::Invalid(format!("release list: {e}")))?;
    Ok(releases
        .into_iter()
        .filter(|r| !r.draft && (prereleases || !r.prerelease))
        .filter_map(|r| {
            let v = version::parse(&r.tag_name)?;
            if !version::newer(&v, current) || (!prereleases && version::is_prerelease(&v)) {
                return None;
            }
            let url = |name: &str| {
                r.assets
                    .iter()
                    .find(|a| a.name == name)
                    .map(|a| a.browser_download_url.clone())
            };
            Some(Candidate {
                manifest_url: url(MANIFEST)?,
                signature_url: url(SIGNATURE)?,
                page: r.html_url,
                version: v,
            })
        })
        .max_by(|a, b| a.version.cmp_precedence(&b.version)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool, draft: bool, signed: bool) -> String {
        let assets = if signed {
            format!(
                r#"[{{"name":"sup-update.json","browser_download_url":"https://x/{tag}/m","size":10}},
                    {{"name":"sup-update.json.sig","browser_download_url":"https://x/{tag}/s","size":129}},
                    {{"name":"Sup-setup.exe","browser_download_url":"https://x/{tag}/e","size":99}}]"#
            )
        } else {
            "[]".into()
        };
        format!(
            r#"{{"tag_name":"{tag}","prerelease":{prerelease},"draft":{draft},"html_url":"https://x/{tag}","assets":{assets},"body":"notes"}}"#
        )
    }

    fn feed(items: &[String]) -> Vec<u8> {
        format!("[{}]", items.join(",")).into_bytes()
    }

    fn v(s: &str) -> Version {
        version::parse(s).unwrap()
    }

    #[test]
    fn the_newest_signed_newer_release_wins() {
        let json = feed(&[
            release("v0.3.0", false, true, true),   // draft
            release("v0.2.1", false, false, false), // no manifest
            release("v0.2.0", false, false, true),
            release("v0.2.0-alpha.3", true, false, true),
            release("v0.1.0", false, false, true),
            release("nightly", true, false, true),
        ]);
        let c = pick(&json, &v("0.1.0"), true).unwrap().unwrap();
        assert_eq!(c.version, v("0.2.0"));
        assert_eq!(c.manifest_url, "https://x/v0.2.0/m");
        assert_eq!(c.signature_url, "https://x/v0.2.0/s");
        assert_eq!(c.page, "https://x/v0.2.0");
    }

    #[test]
    fn pre_releases_count_only_when_allowed() {
        let json = feed(&[
            release("v0.2.0-beta.1", true, false, true),
            release("v0.2.0-alpha.2", false, false, true), // tag says pre-release
            release("v0.1.1", false, false, true),
        ]);
        let current = v("0.1.0");
        assert_eq!(
            pick(&json, &current, true).unwrap().unwrap().version,
            v("0.2.0-beta.1")
        );
        assert_eq!(
            pick(&json, &current, false).unwrap().unwrap().version,
            v("0.1.1")
        );
    }

    #[test]
    fn nothing_newer_means_no_candidate_and_never_a_downgrade() {
        let json = feed(&[
            release("v0.2.0-alpha.1", true, false, true),
            release("v0.1.0", false, false, true),
        ]);
        assert_eq!(pick(&json, &v("0.2.0-alpha.1"), true).unwrap(), None);
        assert_eq!(pick(&json, &v("0.2.0"), true).unwrap(), None);
        assert_eq!(pick(b"[]", &v("0.1.0"), true).unwrap(), None);
        assert!(pick(b"{\"message\":\"rate limited\"}", &v("0.1.0"), true).is_err());
    }
}
