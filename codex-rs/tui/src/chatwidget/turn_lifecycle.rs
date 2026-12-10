//! Agent-turn lifecycle state for `ChatWidget`.

use std::collections::HashMap;
use std::collections::HashSet;
use std::time::Instant;

use codex_utils_sleep_inhibitor::SleepInhibitor;

/// State of the interrupt-and-send hint in the last terminal frame.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SteerHint {
    Hidden,
    Pending,
    Acknowledged,
}

#[derive(Debug)]
pub(super) struct TurnLifecycleState {
    pub(super) sleep_inhibitor: SleepInhibitor,
    /// Tracks whether codex-core currently considers an agent turn to be in progress.
    pub(super) agent_turn_running: bool,
    pub(super) running_from_history: bool,
    pub(super) elapsed_at_idle: Option<(String, std::time::Duration)>,
    pub(super) last_turn_id: Option<String>,
    /// Model responses observed since the last compaction.
    ///
    /// The provider's session limit counts model turns, not Codex user turns.
    pub(super) model_turn_count: usize,
    /// Last cumulative token total observed for the current provider session.
    pub(super) last_model_turn_total: Option<i64>,
    /// Whether the count came from core rather than the token-usage fallback.
    pub(super) has_exact_model_turn_count: bool,
    /// Cumulative token totals observed for the active turn, used for status-line step counts.
    pub(super) step_usage_totals: HashSet<i64>,
    /// Whether model output was observed since the last recorded step.
    pub(super) saw_model_output: bool,
    pub(super) steer_hint: SteerHint,
    /// A live or restored turn makes the parent available for side-chat creation.
    pub(super) has_turn_history: bool,
    /// Cloud confirmed admission to a turn whose live start we have yet to process.
    pub(super) admitted_turn_id: Option<String>,
    pub(super) budget_limited_turn_ids: HashSet<String>,
    /// False records an untimed turn boundary that may still receive a completion label.
    pub(super) rendered_completion_turn_ids: HashMap<String, bool>,
    pub(super) generated_images: crate::history_cell::PendingGeneratedImages,
    pub(super) goal_status_active_turn_started_at: Option<Instant>,
}

impl TurnLifecycleState {
    pub(super) fn new(prevent_idle_sleep: bool) -> Self {
        Self {
            sleep_inhibitor: SleepInhibitor::new(prevent_idle_sleep),
            agent_turn_running: false,
            running_from_history: false,
            elapsed_at_idle: None,
            last_turn_id: None,
            model_turn_count: 0,
            last_model_turn_total: None,
            has_exact_model_turn_count: false,
            step_usage_totals: HashSet::new(),
            saw_model_output: false,
            steer_hint: SteerHint::Hidden,
            has_turn_history: false,
            admitted_turn_id: None,
            budget_limited_turn_ids: HashSet::new(),
            rendered_completion_turn_ids: HashMap::new(),
            generated_images: Default::default(),
            goal_status_active_turn_started_at: None,
        }
    }

    /// Records one completed model response for the provider's model-turn count.
    ///
    /// The cumulative token total increases with every successful model response, so a
    /// strictly increasing total identifies a new model turn. Replayed rate-limit and
    /// compaction refreshes repeat the same total and are ignored.
    pub(super) fn record_model_turn(&mut self, total_tokens: i64) {
        if self.has_exact_model_turn_count {
            return;
        }
        if total_tokens > 0
            && self
                .last_model_turn_total
                .is_none_or(|last| total_tokens > last)
        {
            self.last_model_turn_total = Some(total_tokens);
            self.model_turn_count = self.model_turn_count.saturating_add(1);
        }
    }

    /// Stores the authoritative count reported by core.
    pub(super) fn set_model_turn_count(&mut self, count: i64) {
        self.model_turn_count = usize::try_from(count).unwrap_or(usize::MAX);
        self.has_exact_model_turn_count = true;
    }

    /// Number of model turns since the last compaction.
    pub(super) fn model_turn_count(&self) -> usize {
        self.model_turn_count
    }

    /// Resets the model-turn counter when the provider starts a new session.
    pub(super) fn reset_model_turns(&mut self) {
        self.model_turn_count = 0;
        self.last_model_turn_total = None;
        self.has_exact_model_turn_count = false;
    }

    /// Marks that the model produced output for the active turn.
    pub(super) fn mark_model_output(&mut self, turn_id: &str) {
        if self.last_turn_id.as_deref() == Some(turn_id) {
            self.saw_model_output = true;
        }
    }

    /// Records the cumulative usage of one completed model response for the active turn.
    ///
    /// The cumulative total grows with every model response, so using it as the key
    /// deduplicates rate-limit/compaction refreshes without needing response IDs.
    /// Only usage that follows model output consumes a step; usage-only refreshes do not.
    pub(super) fn record_step_usage(&mut self, turn_id: &str, total_tokens: i64) {
        if self.saw_model_output
            && total_tokens > 0
            && self.last_turn_id.as_deref() == Some(turn_id)
        {
            self.saw_model_output = false;
            self.step_usage_totals.insert(total_tokens);
        }
    }

    /// Number of model steps completed in the current turn.
    pub(super) fn step_count(&self) -> usize {
        self.step_usage_totals.len()
    }

    pub(super) fn start(&mut self, now: Instant) {
        self.step_usage_totals.clear();
        self.saw_model_output = false;
        self.steer_hint = SteerHint::Hidden;
        self.agent_turn_running = true;
        self.running_from_history = false;
        self.goal_status_active_turn_started_at = Some(now);
        self.sleep_inhibitor.set_turn_running(/*turn_running*/ true);
    }

    pub(super) fn finish(&mut self) {
        self.steer_hint = SteerHint::Hidden;
        self.agent_turn_running = false;
        self.running_from_history = false;
        self.goal_status_active_turn_started_at = None;
        self.sleep_inhibitor
            .set_turn_running(/*turn_running*/ false);
    }

    pub(super) fn is_running_or_admitted(&self) -> bool {
        self.agent_turn_running || self.admitted_turn_id.is_some()
    }

    pub(super) fn restore_running(&mut self, running: bool, now: Instant) {
        self.steer_hint = SteerHint::Hidden;
        self.agent_turn_running = running;
        self.goal_status_active_turn_started_at = running.then_some(now);
        self.sleep_inhibitor.set_turn_running(running);
    }

    pub(super) fn reset_thread(&mut self) {
        self.finish();
        self.last_turn_id = None;
        self.reset_model_turns();
        self.step_usage_totals.clear();
        self.saw_model_output = false;
        self.elapsed_at_idle = None;
        self.has_turn_history = false;
        self.admitted_turn_id = None;
        self.budget_limited_turn_ids.clear();
        self.rendered_completion_turn_ids.clear();
        self.generated_images = Default::default();
    }

    pub(super) fn set_prevent_idle_sleep(&mut self, enabled: bool) {
        self.sleep_inhibitor = SleepInhibitor::new(enabled);
        self.sleep_inhibitor
            .set_turn_running(self.agent_turn_running);
    }

    pub(super) fn mark_budget_limited(&mut self, turn_id: String) {
        self.budget_limited_turn_ids.insert(turn_id);
    }

    pub(super) fn take_budget_limited(&mut self, turn_id: &str) -> bool {
        self.budget_limited_turn_ids.remove(turn_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_and_finish_update_running_state() {
        let mut state = TurnLifecycleState::new(/*prevent_idle_sleep*/ false);

        state.start(Instant::now());
        assert!(state.agent_turn_running);
        assert!(state.goal_status_active_turn_started_at.is_some());
        assert!(state.sleep_inhibitor.is_turn_running());

        state.finish();
        assert!(!state.agent_turn_running);
        assert!(state.goal_status_active_turn_started_at.is_none());
        assert!(!state.sleep_inhibitor.is_turn_running());
    }

    #[test]
    fn budget_limited_turn_ids_are_consumed() {
        let mut state = TurnLifecycleState::new(/*prevent_idle_sleep*/ false);

        state.mark_budget_limited("turn-1".to_string());

        assert!(state.take_budget_limited("turn-1"));
        assert!(!state.take_budget_limited("turn-1"));
    }

    #[test]
    fn model_turns_increase_only_on_new_cumulative_usage() {
        let mut state = TurnLifecycleState::new(/*prevent_idle_sleep*/ false);

        state.record_model_turn(100);
        state.record_model_turn(100);
        state.record_model_turn(200);
        assert_eq!(state.model_turn_count(), 2);

        state.reset_model_turns();
        assert_eq!(state.model_turn_count(), 0);

        state.record_model_turn(300);
        assert_eq!(state.model_turn_count(), 1);
    }

    #[test]
    fn step_count_requires_output_and_deduplicates_usage() {
        let mut state = TurnLifecycleState::new(/*prevent_idle_sleep*/ false);
        state.start(Instant::now());
        state.last_turn_id = Some("turn-1".to_string());

        // Usage refreshes without model output do not consume a step.
        state.record_step_usage("turn-1", 100);
        assert_eq!(state.step_count(), 0);

        state.mark_model_output("turn-1");
        state.record_step_usage("turn-1", 100);
        assert_eq!(state.step_count(), 1);

        // A duplicate refresh with the same cumulative total is ignored.
        state.record_step_usage("turn-1", 100);
        assert_eq!(state.step_count(), 1);

        state.mark_model_output("turn-1");
        state.record_step_usage("turn-1", 200);
        assert_eq!(state.step_count(), 2);

        // Output from another turn cannot advance this turn's step count.
        state.mark_model_output("turn-2");
        state.record_step_usage("turn-1", 300);
        assert_eq!(state.step_count(), 2);
    }
}
