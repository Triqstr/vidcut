//! Finding a newer version: reads the newest release from the download page
//! and picks the .deb package for this computer.

use serde::Deserialize;

/// Where the editor asks for the newest version: the latest GitHub release.
/// To get updates from somewhere else, change this line (or, for testing,
/// set the environment variable `VIDCUT_UPDATE_URL`).
pub const RELEASES_URL: &str = "https://api.github.com/repos/Triqstr/vidcut/releases/latest";

/// The version that is running now.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// The address to ask, after the environment override.
pub fn source_url() -> String {
    std::env::var("VIDCUT_UPDATE_URL").unwrap_or_else(|_| RELEASES_URL.to_string())
}

/// A release that can be installed.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    /// Version number without the leading "v", e.g. "0.11.0".
    pub version: String,
    /// The package's file name, e.g. "vidcut_0.11.0_amd64.deb".
    pub deb_name: String,
    /// Where to download the package.
    pub deb_url: String,
    /// What's new, as written on the release page (may be empty).
    pub notes: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

/// Debian's name for this computer's processor type.
pub fn deb_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "i386",
        "arm" => "armhf",
        other => other,
    }
}

/// Reads the release description and picks the package for `arch`.
pub fn parse_release(json: &str, arch: &str) -> Result<Release, String> {
    let r: GhRelease = serde_json::from_str(json)
        .map_err(|_| "The download page sent something the editor doesn't understand.".to_string())?;
    let version = r.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    if parse_version(&version).is_none() {
        return Err(format!(
            "The newest release is named \"{}\", which isn't a version number.",
            r.tag_name
        ));
    }
    let suffix = format!("_{arch}.deb");
    let asset = r
        .assets
        .iter()
        .find(|a| a.name.starts_with("vidcut_") && a.name.ends_with(&suffix))
        .ok_or_else(|| {
            format!("Version {version} has no package for this computer ({arch}) to download.")
        })?;
    // The name becomes a file name on disk: allow only plain characters.
    let safe = asset
        .name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._+-~".contains(c));
    if !safe || asset.name.starts_with('.') {
        return Err("The package on the download page has an unexpected name.".to_string());
    }
    Ok(Release {
        version,
        deb_name: asset.name.clone(),
        deb_url: asset.browser_download_url.clone(),
        notes: r.body.unwrap_or_default().trim().to_string(),
    })
}

/// "1.2.3" → [1, 2, 3]. Anything after "-" or "+" is ignored.
fn parse_version(v: &str) -> Option<Vec<u64>> {
    let core = v.split(['-', '+']).next()?;
    core.split('.').map(|p| p.parse().ok()).collect()
}

/// Whether `candidate` is a newer version than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

/// Shortens release notes to fit in a message box.
pub fn short_notes(notes: &str) -> String {
    const MAX: usize = 600;
    if notes.chars().count() <= MAX {
        return notes.to_string();
    }
    let cut: String = notes.chars().take(MAX).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "tag_name": "v0.12.0",
        "name": "Ward's Video Editor 0.12.0",
        "body": "Faster export.",
        "assets": [
            {"name": "vidcut-source.tar.gz", "browser_download_url": "https://example.com/src"},
            {"name": "vidcut_0.12.0_arm64.deb", "browser_download_url": "https://example.com/arm"},
            {"name": "vidcut_0.12.0_amd64.deb", "browser_download_url": "https://example.com/amd"}
        ]
    }"#;

    #[test]
    fn picks_the_package_for_this_computer() {
        let r = parse_release(SAMPLE, "amd64").unwrap();
        assert_eq!(r.version, "0.12.0");
        assert_eq!(r.deb_name, "vidcut_0.12.0_amd64.deb");
        assert_eq!(r.deb_url, "https://example.com/amd");
        assert_eq!(r.notes, "Faster export.");
        assert_eq!(
            parse_release(SAMPLE, "arm64").unwrap().deb_url,
            "https://example.com/arm"
        );
        assert!(parse_release(SAMPLE, "i386").is_err());
    }

    #[test]
    fn refuses_odd_releases() {
        // GitHub's answer when there is no release, or the page is private.
        assert!(parse_release(r#"{"message": "Not Found"}"#, "amd64").is_err());
        assert!(parse_release("not json", "amd64").is_err());
        let bad_tag = SAMPLE.replace("v0.12.0", "latest");
        assert!(parse_release(&bad_tag, "amd64").is_err());
        let bad_name = SAMPLE.replace("vidcut_0.12.0_amd64.deb", "vidcut_/../x_amd64.deb");
        assert!(parse_release(&bad_name, "amd64").is_err());
    }

    #[test]
    fn compares_versions_by_number() {
        assert!(is_newer("0.11.0", "0.10.0"));
        assert!(is_newer("0.10.1", "0.10.0"));
        assert!(is_newer("1.0", "0.99.9"));
        assert!(is_newer("0.10.10", "0.10.9"));
        assert!(!is_newer("0.10.0", "0.10.0"));
        assert!(!is_newer("0.9.9", "0.10.0"));
        assert!(!is_newer("0.10", "0.10.0"));
        assert!(!is_newer("junk", "0.10.0"));
    }

    #[test]
    fn long_notes_are_shortened() {
        assert_eq!(short_notes("short"), "short");
        let long = "x".repeat(1000);
        assert_eq!(short_notes(&long).chars().count(), 601);
    }
}
