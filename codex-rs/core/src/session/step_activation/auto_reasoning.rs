use super::LiveTurn;
use super::Session;
use codex_protocol::openai_models::ReasoningEffort;
use std::sync::Arc;

impl Session {
    pub(crate) async fn emit_auto_reasoning_checkpoint(&self, turn: &Arc<super::TurnContext>) {
        let checkpoint_lock =
            { Arc::clone(&self.state.lock().await.auto_reasoning_checkpoint_lock) };
        let _checkpoint_guard = checkpoint_lock.lock().await;
        let settings = turn.next_settings();
        let Some(arguments) = settings.auto_reasoning_checkpoint() else {
            return;
        };
        {
            let state = self.state.lock().await;
            if settings
                .auto_reasoning
                .as_ref()
                .is_none_or(|auto| auto.settings_generation != state.reasoning_settings_generation)
            {
                return;
            }
            if state.auto_reasoning_checkpoints.get(&turn.sub_id) == Some(&arguments) {
                return;
            }
        }
        tracing::debug!(mode = "auto", checkpoint = %arguments, "Auto reasoning state");
        let timestamp = crate::session::now_unix_timestamp_ms();
        self.send_event(
            turn,
            codex_protocol::protocol::EventMsg::ItemCompleted(
                codex_protocol::protocol::ItemCompletedEvent {
                    thread_id: self.thread_id,
                    turn_id: turn.sub_id.clone(),
                    content_token_count: None,
                    started_at_ms: Some(timestamp),
                    completed_at_ms: timestamp,
                    item: codex_protocol::items::TurnItem::DynamicToolCall(
                        codex_protocol::items::DynamicToolCallItem {
                            id: format!("auto-reasoning-{}", uuid::Uuid::new_v4()),
                            namespace: Some("codex_auto_reasoning".into()),
                            tool: "set_reasoning_effort".into(),
                            arguments: arguments.clone(),
                            status: codex_protocol::items::DynamicToolCallStatus::Completed,
                            content_items: Some(Vec::new()),
                            success: Some(true),
                            error: None,
                            duration: None,
                        },
                    ),
                },
            ),
        )
        .await;
        let mut state = self.state.lock().await;
        state.auto_reasoning_checkpoints.clear();
        state
            .auto_reasoning_checkpoints
            .insert(turn.sub_id.clone(), arguments);
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "publish the effort under the active turn and session locks"
    )]
    pub(crate) async fn apply_auto_reasoning_effort(
        &self,
        target: &LiveTurn,
        effort: ReasoningEffort,
        reason: String,
    ) -> Result<(), String> {
        let active = self.active_turn.lock().await;
        if !active
            .as_ref()
            .and_then(|active| active.task.as_ref())
            .is_some_and(|task| target.matches(task))
        {
            return Err("This turn is no longer active.".into());
        }
        let current = target.turn.next_step_settings.load_full();
        if !Arc::ptr_eq(&target.current, &current) {
            return Err("Turn settings changed concurrently. Retry the update.".into());
        }
        let state = self.state.lock().await;
        if current
            .auto_reasoning
            .as_ref()
            .is_none_or(|auto| auto.settings_generation != state.reasoning_settings_generation)
        {
            return Err("Auto reasoning was disabled by the user.".into());
        }
        if let Some(catalog) = self.services.models_manager.refreshed_model_catalog()
            && let Some(model) = catalog
                .iter()
                .find(|model| model.slug == current.model_info.slug)
        {
            model.auto_reasoning_start(Some(&effort))?;
        }
        let next = current.with_auto_effort(effort)?;
        self.validate_active_step_settings(
            &target.turn,
            &next,
            &state.session_configuration,
            &self.services.turn_environments.selections(),
        )
        .map_err(|error| error.to_string())?;
        let result = current.propose_auto_effort(
            next.effective_reasoning_effort()
                .ok_or("No concrete effort selected.")?,
            reason,
        );
        drop(state);
        drop(active);
        self.emit_auto_reasoning_checkpoint(&target.turn).await;
        result
    }
}
