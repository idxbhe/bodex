use super::super::ReasoningEffortPreset;
use super::super::tests::test_model;
use super::ReasoningEffort;
use pretty_assertions::assert_eq;

#[test]
fn auto_start_validates_custom_efforts_and_excludes_execution_modes() {
    let mut model = test_model(None);
    let custom = ReasoningEffort::Custom("provider-deep".into());
    model.supported_reasoning_levels = [
        ReasoningEffort::Low,
        custom.clone(),
        ReasoningEffort::Ultra,
        ReasoningEffort::Persistent,
        ReasoningEffort::Auto,
    ]
    .into_iter()
    .map(|effort| ReasoningEffortPreset {
        effort,
        description: String::new(),
    })
    .collect();
    model.default_reasoning_level = Some(custom.clone());
    assert_eq!(
        model.auto_reasoning_start(None).unwrap(),
        Some(custom.clone())
    );
    assert_eq!(
        model.auto_reasoning_start(Some(&custom)).unwrap(),
        Some(custom)
    );
    for invalid in [
        ReasoningEffort::High,
        ReasoningEffort::Auto,
        ReasoningEffort::Ultra,
        ReasoningEffort::Persistent,
    ] {
        assert!(model.auto_reasoning_start(Some(&invalid)).is_err());
    }
    assert_eq!(model.auto_reasoning_levels().count(), 2);
}

#[test]
fn auto_without_advertised_efforts_uses_provider_default() {
    let mut model = test_model(None);
    model.supported_reasoning_levels.clear();
    model.default_reasoning_level = Some(ReasoningEffort::Medium);
    assert_eq!(model.auto_reasoning_start(None).unwrap(), None);
    assert!(
        model
            .auto_reasoning_start(Some(&ReasoningEffort::Medium))
            .is_err()
    );
    assert_ne!(
        model.resolve_reasoning_effort(ReasoningEffort::Auto),
        ReasoningEffort::Auto
    );
}

#[test]
fn resolves_ultra_using_model_override_and_supported_fallbacks() {
    use ReasoningEffort::High;
    use ReasoningEffort::Low;
    use ReasoningEffort::Max;
    use ReasoningEffort::Medium;
    use ReasoningEffort::Ultra;
    use ReasoningEffort::XHigh;

    for (supported, multi_agent_effort, expected) in [
        (vec![High, Max, Ultra], Some(High), High),
        (vec![High, Max, Ultra], None, Max),
        (vec![High, XHigh, Ultra], None, XHigh),
        (vec![High, XHigh, Ultra], Some(Ultra), XHigh),
        (vec![High, XHigh, Ultra], Some(Low), XHigh),
        (vec![], None, Medium),
    ] {
        let mut model = test_model(/*spec*/ None);
        model.supported_reasoning_levels = supported
            .into_iter()
            .map(|effort| ReasoningEffortPreset {
                effort,
                description: String::new(),
            })
            .collect();
        model.multi_agent_reasoning_effort = multi_agent_effort;
        assert_eq!(model.resolve_reasoning_effort(Ultra), expected);
    }
}

#[test]
fn preserves_native_efforts_and_translates_persistent_mode() {
    let model = test_model(/*spec*/ None);
    for effort in [
        ReasoningEffort::Low,
        ReasoningEffort::Medium,
        ReasoningEffort::High,
        ReasoningEffort::Max,
        ReasoningEffort::Custom("future-effort".to_string()),
    ] {
        assert_eq!(model.resolve_reasoning_effort(effort.clone()), effort);
    }
    assert_eq!(
        model.resolve_reasoning_effort(ReasoningEffort::Persistent),
        ReasoningEffort::Custom("disabled".to_string()),
    );
}
