use super::parse_arguments;
use crate::function_tool::FunctionCallError::RespondToModel;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use codex_protocol::openai_models::ReasoningEffort;
use codex_tools::JsonSchema;
use codex_tools::JsonToolOutput;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolExecutorFuture;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) struct AutoReasoningHandler {
    pub(crate) efforts: Vec<ReasoningEffort>,
    pub(crate) current: Option<ReasoningEffort>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    effort: ReasoningEffort,
    reason: String,
}

impl ToolExecutor<ToolInvocation> for AutoReasoningHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("set_reasoning_effort")
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Function(ResponsesApiTool {
            name: "set_reasoning_effort".into(),
            description: format!("Auto mode: change this thread's reasoning effort starting with the next model request. Current effort: {}. Use more reasoning for deeper analysis and less for routine work. No user confirmation is needed. Do substantive work between changes; at most 8 changes per turn. Choose one effort per request: conflicting choices discard all pending changes.", self.current.as_ref().map_or("provider default", ReasoningEffort::as_str)),
            strict: true,
            defer_loading: None,
            parameters: JsonSchema::object(
                BTreeMap::from([
                    ("effort".into(), JsonSchema::string_enum(
                        self.efforts.iter().map(|effort| json!(effort)).collect(),
                        Some("A concrete effort supported by the active model.".into()),
                    )),
                    ("reason".into(), JsonSchema::string(Some("Brief operational reason for the change; do not provide private reasoning.".into()))),
                ]),
                Some(vec!["effort".into(), "reason".into()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn handle(&self, invocation: ToolInvocation) -> ToolExecutorFuture<'_> {
        Box::pin(async move {
            let ToolPayload::Function { arguments } = &invocation.payload else {
                return Err(RespondToModel("Expected function arguments.".into()));
            };
            let args: Arguments = parse_arguments(arguments)?;
            if args.reason.trim().is_empty() || args.reason.len() > 500 {
                return Err(RespondToModel(
                    "Provide a brief reason between 1 and 500 bytes.".into(),
                ));
            }
            if invocation.cancellation_token.is_cancelled() {
                return Err(RespondToModel("This call was cancelled.".into()));
            }
            let target = invocation
                .session
                .live_turn_settings(&invocation.turn.sub_id)
                .await
                .filter(|target| Arc::ptr_eq(&target.turn, &invocation.turn))
                .ok_or_else(|| RespondToModel("This turn is no longer active.".into()))?;
            if !target
                .current
                .same_auto_request(&invocation.step_context.settings)
            {
                return Err(RespondToModel("Settings changed since this request. Use the next request to reassess reasoning.".into()));
            }
            let previous = target.current.effective_reasoning_effort();
            let changed = previous.as_ref() != Some(&args.effort);
            invocation
                .session
                .apply_auto_reasoning_effort(&target, args.effort.clone(), args.reason.clone())
                .await
                .map_err(RespondToModel)?;
            tracing::info!(effort = %args.effort, reason = %args.reason, "Auto reasoning effort selected");
            Ok(boxed_tool_output(JsonToolOutput::new(json!({
                "previous_effort": previous,
                "selected_effort": args.effort,
                "changed": changed,
                "effective_from": "next_request",
                "pending": true,
                "reason": args.reason,
            }))))
        })
    }
}

impl CoreToolRuntime for AutoReasoningHandler {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_advertises_custom_capabilities_and_arguments_are_strict() {
        let handler = AutoReasoningHandler {
            efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Custom("provider-deep".into()),
            ],
            current: Some(ReasoningEffort::Low),
        };
        let schema = serde_json::to_value(handler.spec()).unwrap();
        let parameters = &schema["parameters"];
        assert_eq!(
            parameters["properties"]["effort"]["enum"],
            json!(["low", "provider-deep"])
        );
        assert_eq!(parameters["additionalProperties"], false);
        assert!(serde_json::from_value::<Arguments>(json!({"effort":"high"})).is_err());
        assert!(
            serde_json::from_value::<Arguments>(
                json!({"effort":"high", "reason":"analysis", "model":"other"})
            )
            .is_err()
        );
    }
}
