//! Update checks. Upstream ccline asks the npm registry, its China mirror and
//! GitHub releases for a newer version in a detached background process. This
//! build sends nothing anywhere but the hosting service Claude Code itself
//! uses, so it never checks: renders see no newer version and
//! `ccline update` points to the releases page instead.

use super::{dir, read_json};
use crate::config::UpdateConfig;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The running ccline.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

pub const RELEASES: &str = "https://github.com/caojunCC/CCometixLine-hosting/releases";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateState {
    pub checked_at: i64,
    /// Newest version seen published, kept across failed checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
    /// Whether the last check got an answer.
    #[serde(default)]
    pub ok: bool,
}

fn path() -> PathBuf {
    dir().join("update.json")
}

/// `(major, minor, patch, is_release)`; a pre-release sorts before its
/// release, and build metadata is ignored.
fn semver(v: &str) -> Option<(u64, u64, u64, bool)> {
    let v = v.trim().trim_start_matches('v').split('+').next()?;
    let (core, pre) = match v.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (v, None),
    };
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let version = (
        parts.next()??,
        parts.next()??,
        parts.next()??,
        pre.is_none(),
    );
    parts.next().is_none().then_some(version)
}

/// Whether `latest` is a newer version than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    matches!((semver(latest), semver(current)), (Some(l), Some(c)) if l > c)
}

/// A newer published version. This build never checks, so there is none.
pub fn available(_config: &UpdateConfig, _now: i64) -> Option<String> {
    None
}

/// The last check's result recorded by an earlier upstream ccline, if any.
pub fn last() -> UpdateState {
    read_json(&path()).unwrap_or_default()
}

/// No check is made; kept for `ccline update-check` started by renders of an
/// upstream ccline that shared this state directory.
pub fn check(_now: i64) -> Option<String> {
    let _ = std::fs::remove_file(dir().join("update.lock"));
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("1.1.3", "1.1.2"));
        assert!(is_newer("v2.0.0", "1.9.9"));
        assert!(is_newer("2.0.0", "2.0.0-dev.0"));
        assert!(!is_newer("1.1.2", "2.0.0-dev.0"));
        assert!(!is_newer("2.0.0-rc.1", "2.0.0"));
        assert!(!is_newer("2.0.0+build.5", "2.0.0"));
        assert!(!is_newer("1.1", "1.0.0"));
        assert!(!is_newer("garbage", "1.0.0"));
    }

    #[test]
    fn never_reports_an_update() {
        assert_eq!(
            available(
                &UpdateConfig {
                    check: true,
                    interval_hours: 1
                },
                0
            ),
            None
        );
    }
}
