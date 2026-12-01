//! Capture policies and partial-stream persistence (PRD 04 §5.3, §7, §14.2).
//!
//! A [`CapturePolicy`] states how much content the platform records. It is
//! explicit data (stored with the session or in configuration), never an
//! implicit global. The predicate helpers are what storage and runtime code
//! must call instead of comparing enum variants, so the meaning of each level
//! lives in one place.

use serde::{Deserialize, Serialize};

/// How much content is captured (PRD 04 §14.2).
///
/// | Capability | Minimal | Standard | Diagnostic |
/// |---|:-:|:-:|:-:|
/// | operational metadata, timings, status, counts, correlation ids | yes | yes | yes |
/// | provider usage (reported/estimated tokens) | yes | yes | yes |
/// | normalized transcript content | no | yes | yes |
/// | tool invocation metadata | no | yes | yes |
/// | structured errors | yes | yes | yes |
/// | detailed tool inputs/outputs | no | no | yes |
/// | raw provider request/response payloads | no | no | yes |
///
/// `Diagnostic` data is subject to stricter access control and retention.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CapturePolicy {
    /// Operational metadata only; no prompt or response content.
    Minimal,
    /// Normalized transcript, tool metadata, structured errors, usage.
    #[default]
    Standard,
    /// Additionally raw provider payloads and detailed tool I/O.
    Diagnostic,
}

impl CapturePolicy {
    /// Every level, least to most capture.
    pub const ALL: [CapturePolicy; 3] = [Self::Minimal, Self::Standard, Self::Diagnostic];

    /// Whether normalized transcript content (user/assistant/tool messages) is stored.
    #[must_use]
    pub const fn captures_transcript_content(self) -> bool {
        !matches!(self, Self::Minimal)
    }

    /// Whether the normalized provider request/response is stored.
    #[must_use]
    pub const fn captures_normalized_payloads(self) -> bool {
        !matches!(self, Self::Minimal)
    }

    /// Whether raw (wire-level) provider payloads are stored. They may contain
    /// sensitive data and follow stricter access and retention rules.
    #[must_use]
    pub const fn captures_raw_payloads(self) -> bool {
        matches!(self, Self::Diagnostic)
    }

    /// Whether tool invocation metadata (tool, status, timings) is stored.
    #[must_use]
    pub const fn captures_tool_metadata(self) -> bool {
        !matches!(self, Self::Minimal)
    }

    /// Whether full tool inputs and outputs are stored.
    #[must_use]
    pub const fn captures_tool_io(self) -> bool {
        matches!(self, Self::Diagnostic)
    }

    /// Whether provider usage/timing metadata is stored (always).
    #[must_use]
    pub const fn captures_provider_usage(self) -> bool {
        true
    }

    /// Whether reading the captured data needs a permission beyond plain
    /// session access.
    #[must_use]
    pub const fn requires_elevated_access(self) -> bool {
        matches!(self, Self::Diagnostic)
    }

    /// Whether content captured at `self` may be exported externally by
    /// default. Never true: external export is opt-in and filtered
    /// (PRD 04 §14.6).
    #[must_use]
    pub const fn exports_content_by_default(self) -> bool {
        false
    }
}

/// When partially streamed message content is persisted (PRD 04 §5.3).
///
/// The platform's chosen default is [`PartialStreamPolicy::default`]: snapshot
/// periodically and always on interruption/failure, never one record per
/// token. The finalized content is always persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum PartialStreamPolicy {
    /// Persist only when the message is finalized. A crash loses partial text
    /// (the message becomes `Interrupted` with empty/last-snapshot content).
    FinalizeOnly,
    /// Persist only when the stream is interrupted or fails, plus on finalize.
    OnInterruption,
    /// Persist a snapshot every `every_chars` characters or `every_millis`
    /// milliseconds (whichever comes first), plus on interruption and finalize.
    Periodic {
        /// Snapshot after this many new characters (> 0).
        every_chars: u32,
        /// Snapshot after this many milliseconds (> 0).
        every_millis: u32,
    },
}

impl Default for PartialStreamPolicy {
    fn default() -> Self {
        Self::Periodic {
            every_chars: 2048,
            every_millis: 2000,
        }
    }
}

impl PartialStreamPolicy {
    /// Check parameters.
    pub fn validate(&self) -> Result<(), crate::errors::ValidationError> {
        if let Self::Periodic {
            every_chars,
            every_millis,
        } = self
            && (*every_chars == 0 || *every_millis == 0)
        {
            return Err(crate::errors::ValidationError::new(
                "partial_stream_policy",
                "periodic thresholds must be > 0",
            ));
        }
        Ok(())
    }

    /// Whether partial content must be persisted when a stream is interrupted
    /// or fails.
    #[must_use]
    pub const fn persists_on_interruption(&self) -> bool {
        !matches!(self, Self::FinalizeOnly)
    }

    /// Whether a snapshot is due given the progress since the last one.
    #[must_use]
    pub const fn snapshot_due(&self, new_chars: u64, elapsed_millis: u64) -> bool {
        match self {
            Self::FinalizeOnly | Self::OnInterruption => false,
            Self::Periodic {
                every_chars,
                every_millis,
            } => new_chars >= *every_chars as u64 || elapsed_millis >= *every_millis as u64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predicates_match_the_documented_matrix() {
        use CapturePolicy::*;
        assert!(!Minimal.captures_transcript_content());
        assert!(!Minimal.captures_normalized_payloads());
        assert!(!Minimal.captures_tool_metadata());
        assert!(Standard.captures_transcript_content());
        assert!(Standard.captures_tool_metadata());
        assert!(!Standard.captures_raw_payloads());
        assert!(!Standard.captures_tool_io());
        assert!(Diagnostic.captures_raw_payloads());
        assert!(Diagnostic.captures_tool_io());
        for p in CapturePolicy::ALL {
            assert!(p.captures_provider_usage());
            assert!(!p.exports_content_by_default());
        }
        assert!(Diagnostic.requires_elevated_access());
        assert!(!Standard.requires_elevated_access());
    }

    #[test]
    fn levels_are_monotonic() {
        // Anything captured at a lower level is also captured at a higher one.
        for w in CapturePolicy::ALL.windows(2) {
            let (lo, hi) = (w[0], w[1]);
            assert!(lo < hi);
            if lo.captures_transcript_content() {
                assert!(hi.captures_transcript_content());
            }
            if lo.captures_raw_payloads() {
                assert!(hi.captures_raw_payloads());
            }
            if lo.captures_tool_io() {
                assert!(hi.captures_tool_io());
            }
        }
    }

    #[test]
    fn default_is_standard() {
        assert_eq!(CapturePolicy::default(), CapturePolicy::Standard);
        assert_eq!(
            serde_json::to_string(&CapturePolicy::Diagnostic).unwrap(),
            "\"diagnostic\""
        );
    }

    #[test]
    fn stream_policy_semantics() {
        let d = PartialStreamPolicy::default();
        assert!(d.validate().is_ok());
        assert!(d.persists_on_interruption());
        assert!(!d.snapshot_due(10, 10));
        assert!(d.snapshot_due(2048, 0));
        assert!(d.snapshot_due(0, 2000));
        assert!(!PartialStreamPolicy::FinalizeOnly.persists_on_interruption());
        assert!(PartialStreamPolicy::OnInterruption.persists_on_interruption());
        assert!(!PartialStreamPolicy::OnInterruption.snapshot_due(u64::MAX, u64::MAX));
        assert!(
            PartialStreamPolicy::Periodic {
                every_chars: 0,
                every_millis: 1
            }
            .validate()
            .is_err()
        );
        let j = serde_json::to_value(d).unwrap();
        assert_eq!(j["mode"], "periodic");
        assert_eq!(serde_json::from_value::<PartialStreamPolicy>(j).unwrap(), d);
    }
}
