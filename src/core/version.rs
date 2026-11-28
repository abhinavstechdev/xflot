use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

pub const DATA_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildMetadata {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub semver: String,
    pub build_number: u64,
    pub build_timestamp: String,
    pub git_commit: String,
    pub release_channel: String,
    #[serde(default = "default_schema_ver")]
    pub data_schema_version: u32,
}

fn default_schema_ver() -> u32 {
    DATA_SCHEMA_VERSION
}

impl BuildMetadata {
    pub fn current() -> Self {
        let semver = env!("CARGO_PKG_VERSION").to_string();
        let (major, minor, patch) = parse_semver(&semver);
        let build_number = option_env!("XFLOT_BUILD_NUMBER")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(101);
        let build_timestamp = option_env!("XFLOT_BUILD_TIMESTAMP")
            .unwrap_or("unknown")
            .to_string();
        let git_commit = option_env!("XFLOT_GIT_COMMIT")
            .unwrap_or("unknown")
            .to_string();
        let release_channel = option_env!("XFLOT_RELEASE_CHANNEL")
            .unwrap_or("stable")
            .to_string();
        Self {
            major,
            minor,
            patch,
            semver,
            build_number,
            build_timestamp,
            git_commit,
            release_channel,
            data_schema_version: DATA_SCHEMA_VERSION,
        }
    }

    pub fn display_version_build(&self) -> String {
        format!("v{} (Build {})", self.semver, self.build_number)
    }

    pub fn windows_file_version_tuple(&self) -> (u32, u32, u32, u32) {
        (self.major, self.minor, self.patch, (self.build_number & 0xFFFF) as u32)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionComparison {
    SameBuild,
    NewerAvailable,
    OlderCandidate,
}

impl VersionComparison {
    pub fn label(self) -> &'static str {
        match self {
            Self::SameBuild => "Up to date (same build)",
            Self::NewerAvailable => "Update available",
            Self::OlderCandidate => "Older build (downgrade)",
        }
    }
}

pub fn parse_semver(s: &str) -> (u32, u32, u32) {
    let clean = s.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("0.0.0");
    let mut parts = clean.split('.');
    let maj = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    let min = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    let pat = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    (maj, min, pat)
}

/// Compares `candidate` against `installed`.
/// Within the same semantic version, a higher `build_number` is always treated as newer.
pub fn compare_builds(installed: &BuildMetadata, candidate: &BuildMetadata) -> VersionComparison {
    let key_inst = (installed.major, installed.minor, installed.patch, installed.build_number);
    let key_cand = (candidate.major, candidate.minor, candidate.patch, candidate.build_number);
    match key_cand.cmp(&key_inst) {
        Ordering::Greater => VersionComparison::NewerAvailable,
        Ordering::Less => VersionComparison::OlderCandidate,
        Ordering::Equal => VersionComparison::SameBuild,
    }
}

/// Extracts optional `Build <N>` number from a GitHub release tag, title, or markdown body.
pub fn extract_build_number_hint(tag: &str, title: &str, body: &str) -> Option<u64> {
    if let Some(rest) = tag.trim().strip_prefix("dev-build-") {
        if let Ok(n) = rest.split(['-', '_']).next().unwrap_or("").parse::<u64>() {
            return Some(n);
        }
    }
    for src in [title, body] {
        let lower = src.to_ascii_lowercase();
        for (pos, _) in lower.match_indices("build ") {
            let digits: String = src[pos + 6..]
                .chars()
                .skip_while(|c| c.is_whitespace() || *c == '`')
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = digits.parse::<u64>() {
                if n > 0 {
                    return Some(n);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(ver: &str, build: u64) -> BuildMetadata {
        let (major, minor, patch) = parse_semver(ver);
        BuildMetadata {
            major,
            minor,
            patch,
            semver: ver.to_string(),
            build_number: build,
            build_timestamp: "2026-11-28T00:00:00Z".into(),
            git_commit: "abc1234".into(),
            release_channel: "stable".into(),
            data_schema_version: DATA_SCHEMA_VERSION,
        }
    }

    #[test]
    fn monotonic_build_comparison_same_semver_detects_update() {
        let installed = meta("0.2.0", 104);
        let newer_build = meta("0.2.0", 105);
        let same_build = meta("0.2.0", 104);
        let older_build = meta("0.2.0", 103);
        let newer_semver = meta("0.3.0", 1);

        assert_eq!(compare_builds(&installed, &newer_build), VersionComparison::NewerAvailable);
        assert_eq!(compare_builds(&installed, &same_build), VersionComparison::SameBuild);
        assert_eq!(compare_builds(&installed, &older_build), VersionComparison::OlderCandidate);
        assert_eq!(compare_builds(&installed, &newer_semver), VersionComparison::NewerAvailable);
        assert_eq!(extract_build_number_hint("dev-build-112", "", ""), Some(112));
        assert_eq!(extract_build_number_hint("v0.2.1", "xflot 0.2.1", "Packaged Build 106"), Some(106));
        assert_eq!(
            extract_build_number_hint("v0.2.1", "xflot v0.2.1", "Automated build pipeline (`v0.2.1`, Build `106`)"),
            Some(106)
        );
    }
}
