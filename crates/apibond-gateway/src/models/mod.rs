//! `GET /v1/models`: the public aliases, computed from the configuration
//! (the gateway needs no event for it).

use apibond_config::Config;
use serde_json::{Value, json};

pub fn models(config: &Config, anthropic: bool) -> Value {
    let data = config
        .public_models()
        .into_iter()
        .map(|(alias, model)| {
            let mut value = if anthropic {
                json!({"id":alias,"type":"model","display_name":alias,"created_at":"2026-11-11T00:00:00Z"})
            } else {
                json!({"id":alias,"object":"model","created":0,"owned_by":"apibond"})
            };
            let mut apis = model.apis.into_iter().map(|a| serde_json::to_value(a).expect("api serializes")).collect::<Vec<_>>();
            apis.sort_by_key(Value::to_string);
            value["apibond"] = json!({"apis":apis,"raw_enabled":model.raw_upstream_model.is_some(),"raw_upstream_model":model.raw_upstream_model});
            value
        })
        .collect::<Vec<_>>();
    if anthropic { json!({"data":data,"has_more":false,"first_id":data.first().and_then(|v|v.get("id")),"last_id":data.last().and_then(|v|v.get("id"))}) } else { json!({"object":"list","data":data}) }
}
