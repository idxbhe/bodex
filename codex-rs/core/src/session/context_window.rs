use super::session::Session;
use super::turn_context::TurnContext;
use crate::config::AutoCompactOnLimitError;
use crate::config::Config;
use codex_analytics::CompactionReason;
use codex_protocol::config_types::AutoCompactTokenLimitScope;
use codex_protocol::openai_models::ModelInfo;

#[derive(Debug)]
pub(crate) struct ContextWindowTokenStatus {
    // Full active context usage, independent of the configured auto-compact scope.
    pub(crate) active_context_tokens: i64,
    // Usage counted against `model_auto_compact_token_limit` for the current scope.
    pub(crate) auto_compact_scope_tokens: i64,
    pub(crate) auto_compact_scope_limit: Option<i64>,
    pub(crate) full_context_window_limit: Option<i64>,
    pub(crate) base_window_tokens_remaining: Option<i64>,
    pub(crate) auto_compact_window_prefill_tokens: Option<i64>,
    pub(crate) full_context_window_limit_reached: bool,
    pub(crate) token_limit_reached: bool,
    pub(crate) turn_end_compaction_threshold_reached: bool,
    /// Whether the configurable auto-compaction policy requests compaction.
    pub(crate) auto_compact_needed: bool,
    /// Reason selected by the auto-compaction policy.
    pub(crate) auto_compact_reason: Option<CompactionReason>,
    /// Model responses completed since the last compaction.
    pub(crate) model_turns_since_compact: i64,
    /// Configured model-turn limit, when any.
    pub(crate) model_turn_limit: Option<i64>,
}

fn tokens_remaining(limit: Option<i64>, used: i64) -> Option<i64> {
    limit.map(|limit| limit.saturating_sub(used).max(0))
}

pub(crate) async fn context_window_token_status(
    sess: &Session,
    turn_context: &TurnContext,
) -> ContextWindowTokenStatus {
    context_window_token_status_with_config(
        sess,
        turn_context.config.as_ref(),
        turn_context.model_info().as_ref(),
    )
    .await
}

pub(crate) async fn context_window_token_status_for_model(
    sess: &Session,
    config: &Config,
    actor_turn: Option<&TurnContext>,
    model_info: &ModelInfo,
) -> ContextWindowTokenStatus {
    let Some(actor_turn) = actor_turn else {
        return context_window_token_status_with_config(sess, config, model_info).await;
    };
    let mut config = config.clone();
    config.token_budget = super::token_budget::resolve_token_budget(
        actor_turn.configured_token_budget.as_ref(),
        actor_turn.use_model_token_budget_defaults,
        model_info,
    );
    context_window_token_status_with_config(sess, &config, model_info).await
}

async fn context_window_token_status_with_config(
    sess: &Session,
    config: &Config,
    model_info: &ModelInfo,
) -> ContextWindowTokenStatus {
    let active_context_tokens = sess.get_total_token_usage().await;

    // Count either the full active context or only the tokens added after the initial prefix.
    let (auto_compact_scope_tokens, auto_compact_scope_limit, auto_compact_window_prefill_tokens) =
        match config.model_auto_compact_token_limit_scope {
            AutoCompactTokenLimitScope::Total => (
                active_context_tokens,
                model_info.auto_compact_token_limit(),
                None,
            ),
            AutoCompactTokenLimitScope::BodyAfterPrefix => {
                let window = sess.auto_compact_window_snapshot().await;
                let baseline = window.prefill_input_tokens.unwrap_or(active_context_tokens);

                let scope_limit = config
                    .model_auto_compact_token_limit
                    .or_else(|| model_info.auto_compact_token_limit());
                (
                    active_context_tokens.saturating_sub(baseline),
                    scope_limit,
                    window.prefill_input_tokens,
                )
            }
        };

    // The model's full context window is a hard cap, independent of the auto-compaction scope.
    let full_context_window_limit = model_info.resolved_context_window().map(|context_window| {
        context_window.saturating_mul(model_info.effective_context_window_percent) / 100
    });

    // Report remaining tokens against the base (unbuffered) window, capped by the full context.
    let base_window_tokens_remaining = [
        tokens_remaining(auto_compact_scope_limit, auto_compact_scope_tokens),
        tokens_remaining(full_context_window_limit, active_context_tokens),
    ]
    .into_iter()
    .flatten()
    .min();

    // Only reserve the fallback buffer when there is a fallback prompt to use it.
    let auto_compact_fallback_buffer_tokens = config
        .token_budget
        .as_ref()
        .map_or(0, crate::config::TokenBudgetConfig::fallback_buffer_tokens);
    let buffered_auto_compact_limit = auto_compact_scope_limit
        .map(|limit| limit.saturating_add(auto_compact_fallback_buffer_tokens));

    // Force compaction once the buffered window or the model's full context window is reached.
    let full_context_window_limit_reached =
        full_context_window_limit.is_some_and(|limit| active_context_tokens >= limit);
    let token_limit_reached = buffered_auto_compact_limit
        .is_some_and(|limit| auto_compact_scope_tokens >= limit)
        || full_context_window_limit_reached;
    let post_turn_percent = config.model_post_turn_compact_threshold_percent;
    let turn_end_compaction_threshold_reached = post_turn_percent > 0
        && (token_limit_reached
            || full_context_window_limit.is_some_and(|limit| {
                i128::from(active_context_tokens) * 100
                    >= i128::from(limit) * i128::from(post_turn_percent)
            }));

    let auto_config = config
        .auto_compact
        .resolve(&config.model_provider_id, &model_info.slug);
    let model_turns_since_compact = sess.model_turns_since_compact().await;
    let model_turn_limit = auto_config.model_turn_limit.map(i64::from);
    let last_usage_total = sess.last_token_usage_total().await;
    let projected_context_tokens = active_context_tokens.saturating_add(last_usage_total);
    let context_percent = |tokens: i64| {
        full_context_window_limit
            .filter(|limit| *limit > 0)
            .map(|limit| (i128::from(tokens) * 100 / i128::from(limit)) as i64)
            .unwrap_or(0)
    };
    let context_threshold = i64::from(auto_config.context_threshold_percent);
    let context_threshold_reached = auto_config.enabled
        && context_threshold > 0
        && full_context_window_limit.is_some()
        && context_percent(active_context_tokens) >= context_threshold;
    let predicted_context_threshold_reached = auto_config.enabled
        && auto_config.predictive
        && context_threshold > 0
        && full_context_window_limit.is_some()
        && context_percent(projected_context_tokens) >= context_threshold;
    let auto_compact_signals = super::auto_compact_policy::AutoCompactSignals {
        enabled: auto_config.enabled && sess.allows_auto_compaction(),
        token_limit_reached,
        context_threshold_reached,
        predicted_context_threshold_reached,
        model_turns_since_compact,
        model_turn_limit,
        model_turn_safety_margin: i64::from(auto_config.model_turn_safety_margin),
        provider_turn_limit_hit: sess.provider_turn_limit_hit().await,
        compact_on_limit_error: matches!(
            auto_config.on_limit_error,
            AutoCompactOnLimitError::CompactAndRetry
        ),
        last_compaction_at: sess.last_compaction_at().await,
        min_model_turns_between_compactions: i64::from(
            auto_config.min_model_turns_between_compactions,
        ),
        cooldown: std::time::Duration::from_secs(auto_config.cooldown_seconds),
    };
    let auto_compact_reason = super::auto_compact_policy::trigger(&auto_compact_signals);

    ContextWindowTokenStatus {
        active_context_tokens,
        auto_compact_scope_tokens,
        auto_compact_scope_limit,
        full_context_window_limit,
        base_window_tokens_remaining,
        auto_compact_window_prefill_tokens,
        full_context_window_limit_reached,
        token_limit_reached,
        turn_end_compaction_threshold_reached,
        auto_compact_needed: auto_compact_reason.is_some(),
        auto_compact_reason,
        model_turns_since_compact,
        model_turn_limit,
    }
}
