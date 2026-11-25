//! `GET /v1/models`: the public aliases, computed from the configuration
//! (the gateway needs no event for it).

use apibond_config::Config;
use serde_json::{Value, json};
use std::collections::HashSet;

pub fn models(config: &Config, anthropic: bool) -> Value {
    let data = config
        .models
        .iter()
        .map(|(alias, m)| {
            let apis = m.backends.iter().flat_map(|b| config.backends[&b.backend].apis.iter().copied()).collect::<HashSet<_>>();
            let mut value = if anthropic {
                json!({"id":alias,"type":"model","display_name":alias,"created_at":"2026-11-11T00:00:00Z"})
            } else {
                json!({"id":alias,"object":"model","created":0,"owned_by":"apibond"})
            };
            let mut apis = apis.into_iter().map(|a| serde_json::to_value(a).expect("api serializes")).collect::<Vec<_>>();
            apis.sort_by_key(Value::to_string);
            value["apibond"] = json!({"apis":apis,"raw_enabled":m.allow_raw,"raw_upstream_model":if m.allow_raw {Some(&m.backends[0].model)} else {None}});
            value
        })
        .collect::<Vec<_>>();
    if anthropic { json!({"data":data,"has_more":false,"first_id":data.first().and_then(|v|v.get("id")),"last_id":data.last().and_then(|v|v.get("id"))}) } else { json!({"object":"list","data":data}) }
}
