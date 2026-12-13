# Auto reasoning

Auto lets Codex adjust reasoning effort while working on a task, without changing
the selected model or asking you to choose an effort for each step.

```toml
model_reasoning_effort = "auto"
auto_reasoning_start_effort = "medium"
```

These settings also work in a profile file such as `work.config.toml`, selected
with `--profile work`, and follow the existing configuration layer precedence.
The starting effort is optional:
Codex uses the model's supported default when omitted. An explicitly configured
starting effort must be advertised by the selected model. Auto is a reserved local
mode; a provider-specific effort with that name cannot be selected through this
setting.

Every new user turn starts at the configured starting effort. Codex supplies the
model with instructions and a `set_reasoning_effort` tool automatically, so your
prompt does not need to mention reasoning levels. The model can increase effort
for deeper analysis or decrease it for routine work. The change affects the next
model request, never the response already being generated. A turn allows up to
eight changes. Tool results include the previous effort, selected effort, and a
brief reason. Runtime adjustments do not rewrite your configuration.
Conflicting choices in a single request discard all pending changes. Repeated
choices of the same effort do not consume the change allowance.

Choose Auto in the reasoning picker or use `/model --reasoning=auto`. Select a
concrete effort to return to manual mode. Plan mode follows its own selected
reasoning preference; select Auto for Plan mode to enable adaptation there too.

The available concrete levels come from the active model catalog, including
provider-specific names. Codex does not send its local Auto value to the provider.
Models without advertised controllable efforts use the provider default and do
not receive the adjustment tool. Ultra and Persistent are separate Codex execution
modes and are excluded from automatic effort selection.
Workers inherit the parent request's concrete effort unless explicitly configured
for Auto; each Auto worker owns its adjustments and cannot change its parent.

Changing effort can affect latency, usage, and prompt caching. Auto does not
guarantee lower costs or better results than a fixed effort; compare it with your
usual setting on representative tasks.

Validation should compare fixed effort and Auto on routine edits, cross-module
debugging, and tasks whose complexity becomes clear during exploration. Record
correctness, elapsed time, input/output tokens, billed usage, effort changes, and
additional model requests. Include native configuration-update and ordinary
per-request providers, custom efforts, and models without controllable effort.
Catalog or provider errors remain visible; Auto does not repeatedly retry an
unsupported level or silently substitute a different one.
