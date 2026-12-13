# Configuration

For local automatic reasoning selection, see [Auto reasoning](auto-reasoning.md).

For basic configuration instructions, see [this documentation](https://developers.openai.com/codex/config-basic).

For advanced configuration instructions, see [this documentation](https://developers.openai.com/codex/config-advanced).

For a full configuration reference, see [this documentation](https://developers.openai.com/codex/config-reference).

## Lifecycle hooks

Admins can set top-level `allow_managed_hooks_only = true` in
`requirements.toml` to ignore user, project, and session hook configs while
still allowing managed hooks from requirements and managed config layers. This
setting is only supported in `requirements.toml`; putting it in `config.toml`
does not enable managed-hooks-only mode.

## Automatic compaction

```toml
[auto_compact]
enabled = true
# Context guard: 0 disables it.
context_threshold_percent = 85
# Model-turn guard; compact before the provider's limit.
model_turn_limit = 100
model_turn_safety_margin = 10
# Soft predictive guard and guardrails against compaction loops.
predictive = true
min_model_turns_between_compactions = 5
cooldown_seconds = 60
# off | warn | compact_and_retry
on_limit_error = "compact_and_retry"

[auto_compact.providers.xingchiapi]
model_turn_limit = 100
model_turn_safety_margin = 12

[auto_compact.models."gpt-6.1-sol"]
context_threshold_percent = 80
```

Model overrides take precedence over provider overrides, which take precedence
over the global values.
