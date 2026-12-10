//! Pure decision logic for configurable automatic compaction.
//!
//! The policy combines two hard limits (context usage and provider model turns) with
//! an optional predictive context guard. It intentionally has no session, network, or
//! UI dependencies so it can be unit-tested as a pure function.

use std::time::Duration;
use std::time::Instant;

use codex_analytics::CompactionReason;

pub(crate) struct AutoCompactSignals {
    pub enabled: bool,
    /// The configured token budget or the usable context window is exhausted.
    pub token_limit_reached: bool,
    /// Context usage reached the configured percentage, independent of prediction.
    pub context_threshold_reached: bool,
    /// The next request is predicted to cross the configured context percentage.
    pub predicted_context_threshold_reached: bool,
    /// Model responses completed since the last compaction.
    pub model_turns_since_compact: i64,
    /// Provider/model limit, when configured.
    pub model_turn_limit: Option<i64>,
    /// Number of model turns kept in reserve before `model_turn_limit`.
    pub model_turn_safety_margin: i64,
    /// The provider already rejected a request at its model-turn limit.
    pub provider_turn_limit_hit: bool,
    /// Whether `on_limit_error` requests compact-and-retry.
    pub compact_on_limit_error: bool,
    /// Timestamp of the last completed compaction.
    pub last_compaction_at: Option<Instant>,
    /// Soft triggers are ignored until this many model turns have elapsed.
    pub min_model_turns_between_compactions: i64,
    /// Soft triggers are ignored during this cooldown.
    pub cooldown: Duration,
}

/// Returns the compaction reason when the policy says to compact now.
pub(crate) fn trigger(signals: &AutoCompactSignals) -> Option<CompactionReason> {
    if !signals.enabled {
        return None;
    }

    // Hard provider signal: the next request will otherwise be rejected.
    if signals.provider_turn_limit_hit && signals.compact_on_limit_error {
        return Some(CompactionReason::ModelTurnLimit);
    }

    // Hard context signal: the existing token budget or usable window is exhausted.
    if signals.token_limit_reached {
        return Some(CompactionReason::ContextLimit);
    }

    // Hard configured model-turn guard. This intentionally ignores cooldowns.
    if signals.model_turn_limit.is_some_and(|limit| {
        signals.model_turns_since_compact >= (limit - signals.model_turn_safety_margin).max(0)
    }) {
        return Some(CompactionReason::ModelTurnLimit);
    }

    // Configured context percentage is a hard guard once enough turns have accumulated.
    if signals.context_threshold_reached {
        return Some(CompactionReason::ContextLimit);
    }

    // Soft predictive trigger: avoid compacting too often or immediately after compaction.
    if signals
        .last_compaction_at
        .is_some_and(|at| at.elapsed() < signals.cooldown)
    {
        return None;
    }
    if signals.model_turns_since_compact < signals.min_model_turns_between_compactions {
        return None;
    }
    if signals.predicted_context_threshold_reached {
        return Some(CompactionReason::ContextLimit);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signals() -> AutoCompactSignals {
        AutoCompactSignals {
            enabled: true,
            token_limit_reached: false,
            context_threshold_reached: false,
            predicted_context_threshold_reached: false,
            model_turns_since_compact: 0,
            model_turn_limit: None,
            model_turn_safety_margin: 10,
            provider_turn_limit_hit: false,
            compact_on_limit_error: true,
            last_compaction_at: None,
            min_model_turns_between_compactions: 5,
            cooldown: Duration::from_secs(60),
        }
    }

    #[test]
    fn disabled_policy_never_triggers() {
        let mut signals = signals();
        signals.enabled = false;
        signals.token_limit_reached = true;
        assert_eq!(trigger(&signals), None);
    }

    #[test]
    fn model_turn_guard_uses_safety_margin() {
        let mut signals = signals();
        signals.model_turn_limit = Some(100);
        signals.model_turn_safety_margin = 10;
        signals.model_turns_since_compact = 89;
        assert_eq!(trigger(&signals), None);
        signals.model_turns_since_compact = 90;
        assert_eq!(trigger(&signals), Some(CompactionReason::ModelTurnLimit));
    }

    #[test]
    fn context_guard_triggers_even_during_cooldown() {
        let mut signals = signals();
        signals.last_compaction_at = Some(Instant::now());
        signals.context_threshold_reached = true;
        assert_eq!(trigger(&signals), Some(CompactionReason::ContextLimit));
    }

    #[test]
    fn predictive_guard_respects_cooldown() {
        let mut signals = signals();
        signals.predicted_context_threshold_reached = true;
        signals.last_compaction_at = Some(Instant::now());
        signals.model_turns_since_compact = 10;
        assert_eq!(trigger(&signals), None);
    }

    #[test]
    fn provider_limit_hit_forces_compaction() {
        let mut signals = signals();
        signals.provider_turn_limit_hit = true;
        signals.model_turns_since_compact = 100;
        assert_eq!(trigger(&signals), Some(CompactionReason::ModelTurnLimit));
    }
}

