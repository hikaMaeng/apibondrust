//! The original `tests/proxy.rs` fixture, over the in-process stack: two
//! fake inference servers `a` and `b` behind `server-a` and `server-b`.

#![allow(dead_code)]

use apibond_config::Config;
use apibond_testkit::mock::{Mock, Seen};
use apibond_testkit::serve::{Server, serve};
use apibond_testkit::stack::Stack;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

pub struct Fixture {
    pub stack: Stack,
    pub _a: Server,
    pub _b: Server,
    pub a: Mock,
    pub b: Mock,
}

pub fn example() -> Value {
    serde_json::from_str(include_str!("../../../../apibond.example.json")).unwrap()
}

pub fn config(a: &str, b: &str) -> Config {
    let mut v = example();
    v["backends"]["server-a"]["base_url"] = json!(format!("{a}/v1"));
    v["backends"]["server-b"]["base_url"] = json!(format!("{b}/v1"));
    v["backends"]["server-b"]["apis"] = json!(["openai", "anthropic", "responses"]);
    v["models"]["bonded-model"]["allow_raw"] = json!(true);
    serde_json::from_value(v).unwrap()
}

impl Fixture {
    pub async fn new() -> Self {
        Self::with(|_| {}).await
    }

    pub async fn with(change: impl FnOnce(&mut Config)) -> Self {
        Self::build(change, HashMap::new(), 1).await
    }

    pub async fn build(change: impl FnOnce(&mut Config), env: HashMap<String, String>, servers: usize) -> Self {
        let a = Mock::new("a");
        let b = Mock::new("b");
        let sa = serve(a.router()).await;
        let sb = serve(b.router()).await;
        let mut cfg = config(&sa.url, &sb.url);
        change(&mut cfg);
        let stack = Stack::start(cfg, env, servers).await;
        Self { stack, _a: sa, _b: sb, a, b }
    }

    pub fn url(&self) -> &str {
        &self.stack.proxy.url
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.stack.client
    }

    pub fn post(&self, path: &str, value: Value) -> reqwest::RequestBuilder {
        self.stack.post(path, value)
    }

    pub fn seen(&self) -> Vec<Seen> {
        let mut result = self.a.seen.lock().unwrap().clone();
        result.extend(self.b.seen.lock().unwrap().clone());
        result.sort_by_key(|s| s.at);
        result
    }

    pub async fn wait_idle(&self) {
        self.stack.wait_idle().await;
    }

    pub async fn sessions(&self) -> Value {
        self.stack.status().await["models"]["bonded-model"].clone()
    }
}

pub async fn wait_for(condition: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition not reached");
}
