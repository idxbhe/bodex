//! Model-owned effort normalization shared by native requests and configuration update items.
//!
//! UI aliases resolve through the same model defaults and fallbacks in both paths.

use super::ModelInfo;
use super::ReasoningEffort;

impl ModelInfo {
    pub fn auto_reasoning_levels(
        &self,
    ) -> impl Iterator<Item = &super::ReasoningEffortPreset> + Clone {
        self.supported_reasoning_levels.iter().filter(|preset| {
            !matches!(
                preset.effort,
                ReasoningEffort::Auto | ReasoningEffort::Ultra | ReasoningEffort::Persistent
            )
        })
    }

    pub fn auto_reasoning_start(
        &self,
        requested: Option<&ReasoningEffort>,
    ) -> Result<Option<ReasoningEffort>, String> {
        if let Some(requested) = requested {
            super::ensure_reasoning_effort_supported(
                &self.slug,
                self.auto_reasoning_levels().map(|preset| &preset.effort),
                requested,
            )?;
            return Ok(Some(requested.clone()));
        }
        Ok(self
            .default_reasoning_level
            .as_ref()
            .filter(|default| {
                self.auto_reasoning_levels()
                    .any(|preset| &preset.effort == *default)
            })
            .cloned()
            .or_else(|| {
                self.auto_reasoning_levels()
                    .next()
                    .map(|preset| preset.effort.clone())
            }))
    }

    /// Resolves a selected effort to the value sent in an ordinary inference request.
    pub fn resolve_reasoning_effort(&self, effort: ReasoningEffort) -> ReasoningEffort {
        match effort {
            ReasoningEffort::Auto => self
                .auto_reasoning_start(None)
                .ok()
                .flatten()
                .unwrap_or(ReasoningEffort::None),
            ReasoningEffort::Ultra => self
                .multi_agent_reasoning_effort
                .as_ref()
                .filter(|effort| {
                    *effort != &ReasoningEffort::Ultra
                        && self
                            .supported_reasoning_levels
                            .iter()
                            .any(|preset| &preset.effort == *effort)
                })
                .cloned()
                .or_else(|| {
                    self.supported_reasoning_levels
                        .iter()
                        .find(|preset| preset.effort == ReasoningEffort::Max)
                        .or_else(|| {
                            self.supported_reasoning_levels
                                .iter()
                                .rev()
                                .find(|preset| preset.effort != ReasoningEffort::Ultra)
                        })
                        .map(|preset| preset.effort.clone())
                })
                .unwrap_or(ReasoningEffort::Medium),
            // Keep "persistent" in local settings; the Responses API calls it "disabled".
            ReasoningEffort::Persistent => ReasoningEffort::Custom("disabled".to_string()),
            effort => effort,
        }
    }
}
#[cfg(test)]
#[path = "reasoning_effort_tests.rs"]
mod tests;
