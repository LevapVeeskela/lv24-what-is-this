//! Release channels.
//!
//! `stable` accepts only releases GitHub does not flag as prereleases; `beta`
//! accepts both. The channel is a selection filter, never an ordering hint:
//! release ordering always comes from the semantic version (spec §12).

use serde::{Deserialize, Serialize};

use crate::error::{Result, UpdateError};

/// A release channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// Only full releases.
    #[default]
    Stable,
    /// Full and prerelease builds.
    Beta,
}

impl Channel {
    /// Both channels, in preference order.
    pub const ALL: [Channel; 2] = [Channel::Stable, Channel::Beta];

    /// Parse a channel name (`stable`, `beta`, any case, surrounding space).
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "stable" => Ok(Channel::Stable),
            "beta" => Ok(Channel::Beta),
            other => Err(UpdateError::Config(format!(
                "unknown update channel {other:?}: expected `stable` or `beta`"
            ))),
        }
    }

    /// Canonical name used in config, manifests and messages.
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
        }
    }

    /// True when a release on `release` satisfies this subscription channel.
    pub fn accepts(self, release: Channel) -> bool {
        match self {
            Channel::Beta => true,
            Channel::Stable => release == Channel::Stable,
        }
    }
}

impl std::fmt::Display for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Channel {
    type Err = UpdateError;

    fn from_str(value: &str) -> Result<Self> {
        Channel::parse(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_names_case_insensitively() {
        assert_eq!(Channel::parse("stable").unwrap(), Channel::Stable);
        assert_eq!(Channel::parse("  BETA ").unwrap(), Channel::Beta);
        assert_eq!(Channel::default(), Channel::Stable);
        assert_eq!(Channel::Stable.as_str(), "stable");
        assert_eq!(Channel::Beta.to_string(), "beta");
    }

    #[test]
    fn rejects_unknown_channels() {
        let err = Channel::parse("nightly").unwrap_err();
        assert!(err.to_string().contains("nightly"), "{err}");
    }

    #[test]
    fn stable_never_accepts_prereleases() {
        assert!(Channel::Stable.accepts(Channel::Stable));
        assert!(!Channel::Stable.accepts(Channel::Beta));
        assert!(Channel::Beta.accepts(Channel::Stable));
        assert!(Channel::Beta.accepts(Channel::Beta));
    }

    #[test]
    fn serde_round_trips_lowercase() {
        assert_eq!(serde_json::to_string(&Channel::Beta).unwrap(), "\"beta\"");
        assert_eq!(
            serde_json::from_str::<Channel>("\"stable\"").unwrap(),
            Channel::Stable
        );
        assert!(serde_json::from_str::<Channel>("\"nightly\"").is_err());
    }
}
