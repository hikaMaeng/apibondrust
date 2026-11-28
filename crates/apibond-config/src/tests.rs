use super::*;
use serde_json::Value;
use std::collections::HashMap;

fn example() -> Value {
    serde_json::from_str(include_str!("../../../apibond.example.json")).unwrap()
}

/// Ported from the original `configuration_failures_are_explicit`.
#[test]
fn configuration_failures_are_explicit() {
    let original = example();
    let mut bad = original.clone();
    bad.as_object_mut().unwrap().remove("inbound_auth");
    assert!(serde_json::from_value::<Config>(bad).is_err());
    let mut cfg: Config = serde_json::from_value(original).unwrap();
    cfg.validate().unwrap();
    cfg.models.get_mut("bonded-model").unwrap().allow_raw = true;
    cfg.models.get_mut("bonded-model").unwrap().backends[1].model = "different".into();
    assert!(cfg.validate().is_err());
    cfg.models.get_mut("bonded-model").unwrap().allow_raw = false;
    cfg.backends.get_mut("server-a").unwrap().headers.insert("X-Api-Key".into(), "leak".into());
    assert!(cfg.validate().is_err());
}

/// Ported from the original `json_input_idle_configuration_defaults_null_and_zero`.
#[test]
fn json_input_idle_configuration_defaults_null_and_zero() {
    let mut value = example();
    value["transport"].as_object_mut().unwrap().remove("json_body_idle_timeout_ms");
    let config: Config = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(config.transport.json_body_idle_timeout_ms, Some(60_000));
    for idle in [0u64, 1, 60_000] {
        value["transport"]["json_body_idle_timeout_ms"] = idle.into();
        let config: Config = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(config.validate().is_ok(), idle != 0);
    }
    value["transport"]["json_body_idle_timeout_ms"] = Value::Null;
    let config: Config = serde_json::from_value(value).unwrap();
    assert_eq!(config.transport.json_body_idle_timeout_ms, None);
}

/// The original sets no inference deadline (`docs/usage.md`: "Do not set short
/// inference deadlines for long prefill/non-streaming reasoning"), so the
/// answer idle limit is off unless configured; zero is invalid.
#[test]
fn answer_idle_defaults_to_no_limit_and_zero_is_invalid() {
    let mut value = example();
    value["events"].as_object_mut().unwrap().remove("answer_idle_ms");
    let config: Config = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(config.events.answer_idle_ms, None);
    config.validate().unwrap();
    value["events"]["answer_idle_ms"] = 0u64.into();
    let config: Config = serde_json::from_value(value).unwrap();
    assert!(config.validate().is_err());
}

#[test]
fn secrets_come_from_the_given_environment() {
    let mut cfg: Config = serde_json::from_value(example()).unwrap();
    cfg.inbound_auth = InboundAuth::Keys { key_envs: vec!["FRONT".into()] };
    cfg.events.token_env = Some("EVENTS".into());
    let mut env = HashMap::new();
    assert!(cfg.validate_with(&env).is_err());
    env.insert("FRONT".to_owned(), "front-key".to_owned());
    assert!(cfg.validate_with(&env).is_err(), "the event token is required too");
    env.insert("EVENTS".to_owned(), "token".to_owned());
    cfg.validate_with(&env).unwrap();
}

#[test]
fn event_sizes_must_fit_one_event() {
    let mut cfg: Config = serde_json::from_value(example()).unwrap();
    cfg.events.part_bytes = 16 * 1024 * 1024;
    assert!(cfg.validate().is_err());
    cfg.events.part_bytes = 4 * 1024 * 1024;
    cfg.events.servers.clear();
    assert!(cfg.validate().is_err());
}
