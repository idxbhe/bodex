//! Configured inputs retained independently of future thread settings.

use crate::config::Constrained;
use crate::config::ConstraintError;
use crate::config::ConstraintResult;
use codex_config::ConfigRequirements;
use codex_features::Features;
use codex_models_manager::ModelsManagerConfig;
use codex_models_manager::manager::ModelsManager;
use codex_otel::SessionTelemetry;
use codex_protocol::RequestCountry;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::Personality;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::config_types::SERVICE_TIER_DEFAULT_REQUEST_VALUE;
use codex_protocol::config_types::ServiceTier;
use codex_protocol::openai_models::CatalogModel;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::SpawnServiceTierOverride;
use codex_protocol::protocol::TurnContextItem;
use std::sync::Arc;

/// Model and execution settings selected for an individual model step within
/// a turn. A turn may contain several steps, each using its own captured settings.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StepSettings {
    /// Trusted host country captured for requests issued with these settings.
    pub(crate) request_country: RequestCountry,
    pub(crate) collaboration_mode: CollaborationMode,
    /// Only thread updates and resume checkpoints use this value. A turn-only
    /// model switch inherits the active effort like any other turn update.
    /// The inner `None` means the thread was using the model default.
    pub(super) effort_before_override: Option<Option<ReasoningEffort>>,
    /// `None` follows the pinned model's default.
    pub(crate) reasoning_summary: Option<ReasoningSummary>,
    /// Normalized requested tier; resolution filters it against the pinned model.
    pub(crate) service_tier: Option<String>,
    /// Present when this child owns its tier. Descendants inherit the saved preference.
    pub(crate) spawn_service_tier_override: Option<SpawnServiceTierOverride>,
    pub(crate) personality: Option<Personality>,
    pub(crate) approval_policy: Constrained<AskForApproval>,
    pub(crate) approvals_reviewer: ApprovalsReviewer,
}

/// Immutable configured choices, pinned model metadata, and effective request values.
///
/// One snapshot may produce several fresh `StepContext`s. Replacing the
/// snapshot does not change steps or actions that have already captured it.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedStepSettings {
    pub(crate) auto_reasoning: Option<AutoReasoningState>,
    /// Inputs for later sparse patches. Unset defaults and unsupported requested
    /// tiers must not be reconstructed from the effective values below.
    selected: Arc<StepSettings>,
    pub(crate) model_info: Arc<CatalogModel>,
    /// Effective request summary: the configured value or the pinned model's default.
    pub(crate) reasoning_summary: ReasoningSummary,
    /// Tier sent on requests, filtered by feature and model support.
    pub(crate) service_tier: Option<String>,
    /// MCP historically follows refreshed thread defaults. Preserve that behavior
    /// for older clients until this turn receives an explicit live reviewer update.
    pub(crate) mcp_approvals_reviewer_override: Option<ApprovalsReviewer>,
}

#[derive(Clone, Debug)]
pub(crate) struct AutoReasoningState {
    pending: Arc<std::sync::Mutex<AutoReasoningPending>>,
    pub(crate) settings_generation: u64,
    pub(crate) starting_effort: Option<ReasoningEffort>,
    pub(crate) active_effort: Option<ReasoningEffort>,
    pub(crate) changes: usize,
    pub(crate) reason: Option<String>,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
enum AutoReasoningPending {
    #[default]
    Empty,
    Selected(ReasoningEffort, String),
    Conflict,
}

impl ResolvedStepSettings {
    pub(crate) fn auto_reasoning_checkpoint(&self) -> Option<serde_json::Value> {
        let auto = self.auto_reasoning.as_ref()?;
        let pending = auto.pending.lock().ok()?;
        Some(serde_json::json!({
            "mode": "auto",
            "model": self.model_info.slug,
            "starting_effort": auto.starting_effort,
            "effort": auto.active_effort,
            "changes": auto.changes,
            "reason": auto.reason,
            "pending_selection": &*pending,
            "effective_from": "next_request",
        }))
    }

    pub(crate) fn restore_auto_reasoning(&mut self, saved: &serde_json::Value) {
        let Some(auto) = &mut self.auto_reasoning else {
            return;
        };
        if saved["model"].as_str() != Some(self.model_info.slug.as_str())
            || serde_json::to_value(&auto.starting_effort).ok().as_ref()
                != saved.get("starting_effort")
        {
            return;
        }
        let Some(active) = saved
            .get("effort")
            .cloned()
            .and_then(|value| serde_json::from_value::<Option<ReasoningEffort>>(value).ok())
        else {
            return;
        };
        if self.model_info.auto_reasoning_start(active.as_ref()).ok() != Some(active.clone()) {
            return;
        }
        auto.active_effort = active;
        auto.changes = saved["changes"].as_u64().unwrap_or(0).min(8) as usize;
        auto.reason = saved["reason"].as_str().map(str::to_string);
        if let Some(pending) = saved
            .get("pending_selection")
            .cloned()
            .and_then(|value| serde_json::from_value::<AutoReasoningPending>(value).ok())
        {
            let valid = match &pending {
                AutoReasoningPending::Selected(effort, _) => {
                    self.model_info.auto_reasoning_start(Some(effort)).is_ok()
                        && (auto.active_effort.as_ref() == Some(effort) || auto.changes < 8)
                }
                _ => true,
            };
            if valid {
                auto.pending = Arc::new(std::sync::Mutex::new(pending));
            }
        }
    }

    pub(crate) fn spawn_service_tier_override(&self) -> Option<&SpawnServiceTierOverride> {
        self.selected.spawn_service_tier_override.as_ref()
    }

    pub(crate) fn request_country(&self) -> &RequestCountry {
        &self.selected.request_country
    }

    /// Derives request values from selected settings and pinned metadata.
    pub(crate) fn new(
        selected: Arc<StepSettings>,
        mut model_info: Arc<CatalogModel>,
        features: &Features,
    ) -> Self {
        if selected.collaboration_mode.settings.reasoning_effort == Some(ReasoningEffort::Auto)
            && model_info.auto_reasoning_levels().next().is_none()
        {
            Arc::make_mut(&mut Arc::make_mut(&mut model_info).model).default_reasoning_level = None;
        }
        let reasoning_summary = selected
            .reasoning_summary
            .unwrap_or(model_info.default_reasoning_summary);
        let service_tier =
            super::get_service_tier(selected.service_tier.clone(), features, &model_info);
        Self {
            auto_reasoning: (selected.collaboration_mode.settings.reasoning_effort
                == Some(ReasoningEffort::Auto))
            .then(|| {
                let effort = model_info.auto_reasoning_start(None).ok().flatten();
                AutoReasoningState {
                    pending: Arc::default(),
                    settings_generation: 0,
                    starting_effort: effort.clone(),
                    active_effort: effort,
                    changes: 0,
                    reason: None,
                }
            }),
            selected,
            model_info,
            reasoning_summary,
            service_tier,
            mcp_approvals_reviewer_override: None,
        }
    }

    pub(crate) fn reasoning_effort(&self) -> Option<&ReasoningEffort> {
        if let Some(auto) = &self.auto_reasoning {
            return auto.active_effort.as_ref();
        }
        self.selected
            .collaboration_mode
            .settings
            .reasoning_effort
            .as_ref()
    }

    pub(crate) fn same_auto_request(&self, other: &Self) -> bool {
        self.model_info.slug == other.model_info.slug
            && self
                .auto_reasoning
                .as_ref()
                .zip(other.auto_reasoning.as_ref())
                .is_some_and(|(left, right)| Arc::ptr_eq(&left.pending, &right.pending))
    }

    pub(crate) fn effective_reasoning_effort(&self) -> Option<ReasoningEffort> {
        if let Some(auto) = &self.auto_reasoning {
            return auto.active_effort.clone();
        }
        self.reasoning_effort()
            .or(self.model_info.default_reasoning_level.as_ref())
            .cloned()
    }

    pub(crate) fn initialize_auto_reasoning(
        &mut self,
        starting_effort: Option<&ReasoningEffort>,
    ) -> Result<(), String> {
        if let Some(auto) = &mut self.auto_reasoning {
            let effort = match self.model_info.auto_reasoning_start(starting_effort) {
                Ok(effort) => effort,
                Err(error) => {
                    auto.active_effort = starting_effort.cloned();
                    return Err(error);
                }
            };
            auto.starting_effort = effort.clone();
            auto.active_effort = effort;
        }
        Ok(())
    }

    pub(crate) fn validate_auto_reasoning(&self) -> Result<(), String> {
        if let Some(auto) = &self.auto_reasoning
            && let Some(effort) = &auto.active_effort
        {
            self.model_info.auto_reasoning_start(Some(effort))?;
        }
        Ok(())
    }

    pub(crate) fn validate_auto_reasoning_catalog(
        &self,
        model: &codex_protocol::openai_models::ModelInfo,
    ) -> Result<(), String> {
        if let Some(auto) = &self.auto_reasoning {
            let pending = auto
                .pending
                .lock()
                .map_err(|_| "Auto reasoning state unavailable.")?;
            let effort = match &*pending {
                AutoReasoningPending::Selected(effort, _) => Some(effort),
                _ => auto.active_effort.as_ref(),
            };
            if let Some(effort) = effort {
                model.auto_reasoning_start(Some(effort))?;
            }
        }
        Ok(())
    }

    pub(crate) fn with_auto_effort(&self, effort: ReasoningEffort) -> Result<Self, String> {
        let mut next = self.clone();
        let auto = next
            .auto_reasoning
            .as_mut()
            .ok_or("Auto reasoning is not active.")?;
        self.model_info.auto_reasoning_start(Some(&effort))?;
        auto.pending = Arc::default();
        if auto.active_effort.as_ref() != Some(&effort) {
            if auto.changes >= 8 {
                return Err("Auto reasoning has reached its limit of 8 changes for this turn. Continue with the current effort.".into());
            }
            auto.active_effort = Some(effort);
            auto.changes += 1;
        }
        Ok(next)
    }

    pub(crate) fn propose_auto_effort(
        &self,
        effort: ReasoningEffort,
        reason: String,
    ) -> Result<(), String> {
        self.with_auto_effort(effort.clone())?;
        let auto = self
            .auto_reasoning
            .as_ref()
            .ok_or("Auto reasoning is not active.")?;
        let mut pending = auto
            .pending
            .lock()
            .map_err(|_| "Auto reasoning state unavailable.")?;
        match &*pending {
            AutoReasoningPending::Empty => {
                *pending = AutoReasoningPending::Selected(effort, reason)
            }
            AutoReasoningPending::Selected(previous, _) if previous == &effort => {}
            _ => {
                *pending = AutoReasoningPending::Conflict;
                return Err("Conflicting reasoning choices in one request; all pending changes were discarded. Choose a single effort in the next request.".into());
            }
        }
        Ok(())
    }

    pub(crate) fn settle_auto_effort(&self) -> Result<Self, String> {
        let Some(auto) = &self.auto_reasoning else {
            return Ok(self.clone());
        };
        let mut pending = auto
            .pending
            .lock()
            .map_err(|_| "Auto reasoning state unavailable.")?;
        let next = match &*pending {
            AutoReasoningPending::Selected(effort, reason) => {
                let mut next = self.with_auto_effort(effort.clone())?;
                if let Some(auto) = &mut next.auto_reasoning {
                    auto.reason = Some(reason.clone());
                }
                next
            }
            _ => {
                let mut next = self.clone();
                if let Some(auto) = &mut next.auto_reasoning {
                    auto.pending = Arc::default();
                }
                next
            }
        };
        *pending = AutoReasoningPending::Empty;
        Ok(next)
    }

    pub(crate) fn auto_reasoning_instructions(&self) -> Option<String> {
        let auto = self.auto_reasoning.as_ref()?;
        let current = auto.active_effort.as_ref()?;
        let levels = self
            .model_info
            .auto_reasoning_levels()
            .map(|preset| format!("{}: {}", preset.effort, preset.description))
            .collect::<Vec<_>>()
            .join("; ");
        Some(format!(
            "\n\nAuto reasoning is enabled by the user. Starting effort: {}. Current effort: {current}. Available efforts: {levels}. Use set_reasoning_effort to adjust reasoning for the next model request without asking the user. Reassess when new complexity or uncertainty appears: increase effort for deeper analysis and decrease for routine work when appropriate. Changes cannot affect the response already being generated. Do substantive work between changes; do not call the tool on every step. At most 8 changes are allowed per turn. Give a brief operational reason, not private reasoning. Do not infer the order of custom efforts from their names or catalog order. A new user turn resets to the configured starting effort.",
            auto.starting_effort
                .as_ref()
                .map_or("provider default", ReasoningEffort::as_str)
        ))
    }

    /// Effort alone changes no derived settings or pinned model metadata.
    pub(super) fn with_effort(&self, effort: &ReasoningEffort) -> Self {
        let mut next = self.clone();
        next.auto_reasoning = None;
        let selected = Arc::make_mut(&mut next.selected);
        selected.collaboration_mode.settings.reasoning_effort = Some(effort.clone());
        next
    }

    pub(super) fn active_collaboration_mode(
        &self,
        previous: Option<&TurnContextItem>,
    ) -> Option<ModeKind> {
        let mode = self.selected.collaboration_mode.mode;
        (mode == ModeKind::Plan || previous.is_some_and(|item| item.collaboration_mode.is_some()))
            .then_some(mode)
    }

    pub(crate) fn effective_collaboration_mode(&self) -> CollaborationMode {
        let mut collaboration_mode = self.selected.collaboration_mode.clone();
        collaboration_mode.settings.model = self.model_info.slug.clone();
        collaboration_mode
    }

    pub(crate) fn approval_policy(&self) -> AskForApproval {
        self.selected.approval_policy.value()
    }

    pub(crate) fn approvals_reviewer(&self) -> ApprovalsReviewer {
        self.selected.approvals_reviewer
    }

    /// Retained inputs for constructing a snapshot against different model metadata.
    pub(crate) fn selected(&self) -> &StepSettings {
        &self.selected
    }

    pub(super) fn selected_collaboration_mode(&self) -> &CollaborationMode {
        &self.selected.collaboration_mode
    }

    pub(crate) fn personality(&self) -> Option<Personality> {
        self.selected.personality
    }

    pub(super) fn constrained_approval_policy(&self) -> &Constrained<AskForApproval> {
        &self.selected.approval_policy
    }

    /// Applies sparse edits to the retained selection, preserving pinned metadata
    /// unless the model changes, then resolves request values.
    pub(super) async fn apply_update(
        &self,
        update: &StepSettingsUpdate,
        constraints: &StepSettingsConstraints<'_>,
        models_manager: &dyn ModelsManager,
        overrides: &ModelInfoOverrides,
        features: &Features,
    ) -> ConstraintResult<Self> {
        let selected = self.selected.apply(update, constraints)?;
        let model_info =
            if selected.collaboration_mode.model() == self.selected.collaboration_mode.model() {
                Arc::clone(&self.model_info)
            } else {
                Arc::new(selected.resolve_model_info(models_manager, overrides).await)
            };
        let mut next = Self::new(Arc::new(selected), model_info, features);
        if update.effort.is_none()
            && update.collaboration_mode.is_none()
            && next.model_info.slug == self.model_info.slug
        {
            next.auto_reasoning = self.auto_reasoning.clone();
        }
        next.mcp_approvals_reviewer_override = update
            .approvals_reviewer
            .or(self.mcp_approvals_reviewer_override);
        Ok(next)
    }

    /// Rechecks the retained selection against current managed constraints.
    pub(super) fn revalidate(
        &self,
        constraints: &StepSettingsConstraints<'_>,
    ) -> ConstraintResult<()> {
        // TODO: Revisit the split with StepSettings::validate, which does not
        // check inherited approval values against the supplied managed allow-lists.
        // Sharing these checks would also make ordinary settings updates stricter
        // after a requirements refresh.
        self.selected.validate(constraints)?;
        constraints
            .requirements
            .approval_policy
            .can_set(&self.approval_policy())?;
        constraints
            .requirements
            .approvals_reviewer
            .can_set(&self.approvals_reviewer())
    }

    pub(super) fn telemetry(&self, base: &SessionTelemetry) -> SessionTelemetry {
        base.clone().with_model(
            self.selected.collaboration_mode.model(),
            &self.model_info.slug,
        )
    }
}

/// Explicit startup overrides applied to catalog-derived model metadata.
/// Construct from `Config::to_models_manager_config()` so model-derived base
/// instructions are not mistaken for explicit overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModelInfoOverrides {
    pub(crate) context_window: Option<i64>,
    pub(crate) auto_compact_token_limit: Option<i64>,
    pub(crate) tool_output_token_limit: Option<usize>,
    pub(crate) base_instructions: Option<String>,
}

impl From<ModelsManagerConfig> for ModelInfoOverrides {
    fn from(config: ModelsManagerConfig) -> Self {
        Self {
            context_window: config.model_context_window,
            auto_compact_token_limit: config.model_auto_compact_token_limit,
            tool_output_token_limit: config.tool_output_token_limit,
            base_instructions: config.base_instructions,
        }
    }
}

impl ModelInfoOverrides {
    pub(crate) fn models_manager_config(
        &self,
        personality: Option<Personality>,
    ) -> ModelsManagerConfig {
        ModelsManagerConfig {
            model_context_window: self.context_window,
            model_auto_compact_token_limit: self.auto_compact_token_limit,
            tool_output_token_limit: self.tool_output_token_limit,
            base_instructions: self.base_instructions.clone(),
            personality,
            // The models manager already owns its catalog.
            model_catalog: None,
        }
    }
}

/// Sparse edits applied independently to each settings owner.
///
/// Do not materialize a partial update against one settings owner and reuse
/// that full value for another. Merge the requested edits with each target.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StepSettingsUpdate {
    /// Omission preserves the runtime country.
    pub(crate) request_country: Option<RequestCountry>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<Option<ReasoningEffort>>,
    /// A complete collaboration mode takes precedence over model and effort edits.
    pub(crate) collaboration_mode: Option<CollaborationMode>,
    pub(crate) reasoning_summary: Option<ReasoningSummary>,
    pub(crate) service_tier: Option<Option<String>>,
    pub(crate) personality: Option<Personality>,
    pub(crate) approval_policy: Option<AskForApproval>,
    pub(crate) approvals_reviewer: Option<ApprovalsReviewer>,
}

/// Constraints used when applying and validating a candidate settings version.
/// Each caller supplies the permissions of the target environment selection.
pub(crate) struct StepSettingsConstraints<'a> {
    pub(crate) requirements: &'a ConfigRequirements,
    pub(crate) guardian_approval_enabled: bool,
    pub(crate) trusted_guardian_reviewer: bool,
    // TODO(anp): Track full disk write access per environment when validating step settings.
    pub(crate) has_full_disk_write_access: bool,
}

impl StepSettings {
    pub(super) fn mode_on_resume(&self) -> CollaborationMode {
        self.collaboration_mode.with_updates(
            /*model*/ None,
            self.effort_before_override.clone(),
            /*developer_instructions*/ None,
        )
    }

    /// Resolves the selected model using the session's explicit startup overrides.
    pub(super) async fn resolve_model_info(
        &self,
        models_manager: &dyn ModelsManager,
        overrides: &ModelInfoOverrides,
    ) -> CatalogModel {
        let config = overrides.models_manager_config(self.personality);
        models_manager
            .get_model_info(self.collaboration_mode.model(), &config)
            .await
    }

    /// Applies edits and validates the result against the supplied constraints.
    /// Callers must supply the constraints of the proposed target environment.
    pub(crate) fn apply(
        &self,
        update: &StepSettingsUpdate,
        constraints: &StepSettingsConstraints<'_>,
    ) -> ConstraintResult<Self> {
        let mut next = self.clone();
        if let Some(request_country) = &update.request_country {
            next.request_country.clone_from(request_country);
        }
        next.collaboration_mode = update.collaboration_mode.clone().unwrap_or_else(|| {
            self.collaboration_mode.with_updates(
                update.model.clone(),
                update.effort.clone(),
                /*developer_instructions*/ None,
            )
        });
        if let Some(summary) = update.reasoning_summary {
            next.reasoning_summary = Some(summary);
        }
        if let Some(service_tier) = update.service_tier.clone() {
            // TODO(aibrahim): Remove once v2 clients no longer send the legacy
            // "fast" service tier value.
            next.service_tier = Some(match service_tier {
                Some(service_tier) => ServiceTier::from_request_value(&service_tier)
                    .map_or(service_tier, |service_tier| {
                        service_tier.request_value().to_string()
                    }),
                None => SERVICE_TIER_DEFAULT_REQUEST_VALUE.to_string(),
            });
        }
        if let Some(personality) = update.personality {
            next.personality = Some(personality);
        }
        if let Some(approval_policy) = update.approval_policy {
            next.approval_policy.set(approval_policy)?;
        }
        if let Some(approvals_reviewer) = update.approvals_reviewer {
            constraints
                .requirements
                .approvals_reviewer
                .can_set(&approvals_reviewer)?;
            next.approvals_reviewer = approvals_reviewer;
        }
        if !constraints.trusted_guardian_reviewer
            && self.collaboration_mode.model() != next.collaboration_mode.model()
            && constraints
                .requirements
                .auto_review_required_for_model(next.collaboration_mode.model())
            && update.approvals_reviewer.is_none()
        {
            constraints
                .requirements
                .approvals_reviewer
                .can_set(&ApprovalsReviewer::AutoReview)?;
            next.approvals_reviewer = ApprovalsReviewer::AutoReview;
        }
        next.validate(constraints)?;
        Ok(next)
    }

    /// Checks directly constructed settings or rechecks changed constraints.
    pub(super) fn validate(
        &self,
        constraints: &StepSettingsConstraints<'_>,
    ) -> ConstraintResult<()> {
        if constraints.trusted_guardian_reviewer {
            return Ok(());
        }

        let model = self.collaboration_mode.model();
        if !constraints
            .requirements
            .auto_review_required_for_model(model)
        {
            return Ok(());
        }

        if self.approvals_reviewer == ApprovalsReviewer::AutoReview
            && !constraints.has_full_disk_write_access
            && constraints.guardian_approval_enabled
        {
            return Ok(());
        }

        Err(ConstraintError::AutoReviewRequired {
            model: model.to_string(),
        })
    }
}

#[cfg(test)]
#[path = "step_settings_tests.rs"]
pub(super) mod tests;
