//! Inbound authentication at the gateway, credential replacement at the
//! worker, and ownership per credential scope (the original
//! `actual_binary_authentication_scope_and_upstream_credential_replacement`,
//! run in process with the secrets given through an environment map).

mod support;

use apibond_config::{AdminConfig, AuthScheme, BackendAuth, InboundAuth};
use apibond_gateway::Gateway;
use apibond_testkit::serve::serve;
use apibond_testkit::stack::scratch;
use serde_json::{Value, json};
use std::collections::HashMap;
use support::Fixture;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authentication_scope_and_upstream_credential_replacement() {
    let env: HashMap<String, String> =
        [("APIBOND_TEST_FRONT", "front-key"), ("APIBOND_TEST_OTHER", "other-key"), ("APIBOND_TEST_BACK", "backend-key")].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let f = Fixture::build(
        |config| {
            config.inbound_auth = InboundAuth::Keys { key_envs: vec!["APIBOND_TEST_FRONT".into(), "APIBOND_TEST_OTHER".into()] };
            for b in config.backends.values_mut() {
                b.auth = BackendAuth { scheme: AuthScheme::Auto, env: Some("APIBOND_TEST_BACK".into()) };
            }
        },
        env,
        1,
    )
    .await;
    let base = f.url().to_owned();
    let proxy = serve(apibond_gateway::ingress::router(f.stack.gateway.clone(), "127.0.0.1".parse().unwrap())).await;
    let via_proxy = || f.client().get(format!("{}/v1/models", proxy.url)).header("x-apibond-domain", "1");
    assert_eq!(via_proxy().send().await.unwrap().status(), 401);
    assert_eq!(via_proxy().bearer_auth("front-key").send().await.unwrap().status(), 200);
    let auth_request =
        |credential: &str| f.client().post(format!("{base}/v1/chat/completions")).header("content-type", "application/json").header("authorization", credential).body(r#"{"model":"bonded-model"}"#);
    for scheme in ["Bearer", "bearer", "BEARER"] {
        let response = auth_request(&format!("{scheme} front-key")).send().await.unwrap();
        assert_eq!(response.status(), 200, "scheme {scheme}");
        response.bytes().await.unwrap();
    }
    for credential in ["Bearer Front-key", "bearer wrong-key", "Bearer", "Bearerfront-key", "Basic front-key"] {
        let response = auth_request(credential).send().await.unwrap();
        assert_eq!(response.status(), 401, "invalid credential {credential}");
    }
    assert_eq!(auth_request("Bearer front-key").header("authorization", "bearer front-key").send().await.unwrap().status(), 401);
    assert_eq!(auth_request("Bearer front-key").header("x-api-key", "front-key").send().await.unwrap().status(), 401);
    let make = |path: &str| f.client().post(format!("{base}{path}")).header("content-type", "application/json").body(r#"{"model":"bonded-model"}"#);
    assert_eq!(make("/v1/messages").send().await.unwrap().status(), 401);
    let response = make("/v1/messages").header("x-api-key", "front-key").send().await.unwrap();
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    let seen = f.seen().pop().unwrap();
    assert_eq!(seen.headers["x-api-key"], "backend-key");
    assert!(!seen.headers.contains_key("authorization"));
    let response = make("/v1/responses").header("authorization", "Bearer front-key").send().await.unwrap();
    assert_eq!(response.status(), 200);
    let id: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    let seen = f.seen().pop().unwrap();
    assert_eq!(seen.headers["authorization"], "Bearer backend-key");
    assert!(!seen.headers.contains_key("x-api-key"));
    let response = f
        .client()
        .post(format!("{base}/v1/responses"))
        .header("authorization", "Bearer other-key")
        .header("content-type", "application/json")
        .body(json!({"model":"bonded-model","previous_response_id":id["id"]}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 409, "another credential's state is unknown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn managed_tokens_apply_live_and_survive_gateway_restart() {
    const ADMIN: &str = "token-management-test";
    let env = [("APIBOND_ADMIN_TOKEN".into(), ADMIN.into())].into();
    let f = Fixture::build(
        |config| {
            config.models.insert("restricted-model".into(), config.models["bonded-model"].clone());
        },
        env,
        1,
    )
    .await;
    let dir = scratch("managed-tokens");
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("apibond.json");
    let start = async || {
        let stack = &f.stack;
        let gw = Gateway::start_with_config_path(stack.gateway.config.clone(), &stack.env, stack.local.clone(), &stack.servers, "", &path).unwrap();
        let admin = AdminConfig::from_env(path.clone(), &stack.env).unwrap();
        let server = serve(apibond_gateway::router_with_admin(gw.clone(), admin)).await;
        support::wait_for(|| gw.observing() == 1).await;
        (server, gw)
    };
    let change = async |url: &str, body: Value, expected| {
        let response = f.client().post(format!("{url}/admin/tokens")).bearer_auth(ADMIN).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(response.headers()["cache-control"], "no-store");
        serde_json::from_str::<Value>(&response.text().await.unwrap()).unwrap()
    };
    let models = |url: &str| f.client().get(format!("{url}/v1/models")).header("host", "api.example");
    let request = |url: &str, path: &str, body: Value| f.client().post(format!("{url}{path}")).header("host", "api.example").header("content-type", "application/json").body(body.to_string());
    let (server, gw) = start().await;
    let url = &server.url;
    let proxy = serve(apibond_gateway::ingress::router(gw.clone(), "127.0.0.1".parse().unwrap())).await;
    let proxied = |base: &str, path: &str| f.client().get(format!("{base}{path}")).header("x-apibond-domain", "1");
    assert_eq!(proxied(&proxy.url, "/v1/models").send().await.unwrap().status(), 200);
    assert_eq!(models(url).send().await.unwrap().status(), 200);
    assert_eq!(models(url).bearer_auth("unused").send().await.unwrap().status(), 200);
    assert_eq!(f.client().get(format!("{url}/admin/tokens")).send().await.unwrap().status(), 401);
    let first = change(url, json!({"action":"issue"}), 200).await;
    assert_eq!(first["settings"]["enabled"], true);
    let docker = |path: &str| f.client().get(format!("{url}{path}")).header("host", "host.docker.internal:18180");
    assert_eq!(docker("/v1/models").send().await.unwrap().status(), 200);
    assert_eq!(docker("/v1/models").header("x-apibond-domain", "1").send().await.unwrap().status(), 401);
    assert_eq!(docker("/admin/healthz").send().await.unwrap().status(), 401);
    assert_eq!(models(url).header("x-forwarded-for", "192.168.0.5").header("x-real-ip", "192.168.0.5").send().await.unwrap().status(), 401);
    let second = change(url, json!({"action":"issue"}), 200).await;
    assert_eq!(first["settings"]["tokens"][0]["header"], "authorization");
    assert_eq!(first["settings"]["tokens"][0]["disabled_models"], json!([]));
    assert_eq!(second["settings"]["tokens"].as_array().unwrap().len(), 2);
    let id = first["issued"]["id"].as_str().unwrap();
    let token = first["issued"]["secret"].as_str().unwrap();
    let other = second["issued"]["secret"].as_str().unwrap();
    assert_ne!(token, other);

    let enabled = &second;
    assert_eq!(f.client().get(format!("{url}/healthz")).header("host", "api.example").send().await.unwrap().status(), 401);
    assert_eq!(f.client().get(format!("{url}/healthz")).header("host", "api.example").bearer_auth(token).send().await.unwrap().status(), 200);
    assert_eq!(f.client().get(format!("{url}/admin/healthz")).bearer_auth(ADMIN).send().await.unwrap().status(), 200);
    for credential in [None, Some(ADMIN), Some("invalid")] {
        let mut request = models(url);
        if let Some(credential) = credential {
            request = request.bearer_auth(credential);
        }
        assert_eq!(request.send().await.unwrap().status(), 401);
    }
    assert_eq!(models(url).bearer_auth(token).send().await.unwrap().status(), 200);
    // A real proxy socket must not inherit the direct LAN exemption, even
    // when the request uses a numeric Host. Admin routes stay off this socket.
    let incorrect = serve(apibond_gateway::ingress::router(gw, "192.168.0.6".parse().unwrap())).await;
    let unmarked = || f.client().get(format!("{}/v1/models", proxy.url));
    assert_eq!(unmarked().send().await.unwrap().status(), 403);
    assert_eq!(unmarked().bearer_auth(token).send().await.unwrap().status(), 403);
    assert_eq!(unmarked().header("x-apibond-domain", "0").bearer_auth(token).send().await.unwrap().status(), 403);
    assert_eq!(proxied(&proxy.url, "/v1/models").header("x-apibond-domain", "1").bearer_auth(token).send().await.unwrap().status(), 400);
    assert_eq!(proxied(&incorrect.url, "/v1/models").bearer_auth(token).send().await.unwrap().status(), 403);
    assert_eq!(proxied(&proxy.url, "/admin/healthz").bearer_auth(ADMIN).send().await.unwrap().status(), 403);
    assert_eq!(proxied(&proxy.url, "/v1/models").send().await.unwrap().status(), 401);
    assert_eq!(proxied(&proxy.url, "/v1/models").bearer_auth(token).send().await.unwrap().status(), 200);
    for host in ["127.0.0.1:18180", "192.168.0.128:18180", "host.docker.internal", "api.example"] {
        let spoofed = || {
            proxied(&proxy.url, "/v1/models")
                .header("host", host)
                .header("x-apibond-peer", "192.168.0.4")
                .header("x-apibond-lan-proof", "ignored")
                .header("x-forwarded-for", "192.168.0.4")
                .header("x-real-ip", "192.168.0.4")
        };
        assert_eq!(spoofed().send().await.unwrap().status(), 401);
        assert_eq!(spoofed().bearer_auth(token).send().await.unwrap().status(), 200);
    }
    assert_eq!(proxied(url, "/v1/models").send().await.unwrap().status(), 401);
    assert_eq!(proxied(url, "/v1/models").bearer_auth(token).send().await.unwrap().status(), 200);
    drop(incorrect);
    let direct = f.client().get(format!("{url}/v1/models"));
    assert_eq!(direct.try_clone().unwrap().send().await.unwrap().status(), 200);
    assert_eq!(direct.bearer_auth("invalid").send().await.unwrap().status(), 200);
    let denied_before = f.seen().len();
    let batch = json!({"requests":[{"custom_id":"a","params":{"model":"bonded-model"}},{"custom_id":"b","params":{"model":"restricted-model"}}]});
    let changed = change(
        url,
        json!({"action":"update","revision":enabled["settings"]["revision"],"id":id,
        "header":"X-Bond-Token","disabled_models":["restricted-model"]}),
        200,
    )
    .await;
    change(
        url,
        json!({"action":"update","revision":enabled["settings"]["revision"],"id":id,
        "header":"authorization","disabled_models":[]}),
        409,
    )
    .await;
    assert_eq!(models(url).bearer_auth(token).send().await.unwrap().status(), 401);
    let response = models(url).header("x-bond-token", token).send().await.unwrap();
    let listed: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert!(listed["data"].as_array().unwrap().iter().all(|entry| entry["id"] != "restricted-model"));
    assert_eq!(request(url, "/v1/chat/completions", json!({"model":"restricted-model"})).header("x-bond-token", token).send().await.unwrap().status(), 403);
    let restricted = request(&proxy.url, "/v1/chat/completions", json!({"model":"restricted-model"})).header("x-apibond-domain", "1").header("x-bond-token", token);
    assert_eq!(restricted.send().await.unwrap().status(), 403);
    drop(proxy);
    assert_eq!(request(url, "/v1/messages/batches", batch).header("x-bond-token", token).send().await.unwrap().status(), 403);
    assert_eq!(
        request(url, "/v1/chat/completions", json!({"model":"restricted-model"}))
            .header("x-bond-token", token)
            .header("x-apibond-model", "bonded-model")
            .header("x-apibond-raw", "true")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(request(url, "/v1/responses", json!({"input":"no explicit model"})).header("x-bond-token", token).send().await.unwrap().status(), 403);
    assert_eq!(f.seen().len(), denied_before);
    let direct =
        f.client().post(format!("{url}/v1/chat/completions")).header("content-type", "application/json").header("x-bond-token", token).body(r#"{"model":"restricted-model"}"#).send().await.unwrap();
    assert_eq!(direct.status(), 200);
    direct.bytes().await.unwrap();
    assert!(!f.seen().last().unwrap().headers.contains_key("x-bond-token"));
    let response = request(url, "/v1/chat/completions", json!({"model":"bonded-model"})).header("x-bond-token", token).send().await.unwrap();
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    let upstream = f.seen().pop().unwrap();
    assert!(!upstream.headers.contains_key("x-bond-token"));
    assert_eq!(serde_json::from_slice::<Value>(&upstream.body).unwrap(), json!({"model":"actual-model"}));
    let response = request(url, "/v1/chat/completions", json!({"model":"restricted-model"})).bearer_auth(other).send().await.unwrap();
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    assert_eq!(f.client().get(format!("{url}/admin/status")).bearer_auth(ADMIN).send().await.unwrap().status(), 200);
    let on_disk = std::fs::read_to_string(dir.join(".apibond/tokens.json")).unwrap();
    assert!(!on_disk.contains(token) && !on_disk.contains(other));
    assert!(!changed["settings"].to_string().contains(token));
    let drain = f.client().post(format!("{url}/admin/telemetry/drain")).bearer_auth(ADMIN).send().await.unwrap();
    let stats: Value = serde_json::from_str(&drain.text().await.unwrap()).unwrap();
    assert!(stats["records"].as_array().unwrap().iter().any(|r| r["token_id"] == id && r["model"] == "bonded-model"));
    assert!(!stats.to_string().contains(token));
    std::fs::write(dir.join(".apibond/tokens.json"), on_disk.replace("\"enabled\": true", "\"enabled\": false")).unwrap();
    drop(server);

    let (restarted, _) = start().await;
    let url = &restarted.url;
    assert_eq!(models(url).send().await.unwrap().status(), 401);
    assert_eq!(models(url).header("x-bond-token", token).send().await.unwrap().status(), 200);
    change(url, json!({"action":"delete","id":id}), 200).await;
    assert_eq!(models(url).header("x-bond-token", token).send().await.unwrap().status(), 401);
    assert_eq!(models(url).bearer_auth(other).send().await.unwrap().status(), 200);
    assert_eq!(models(url).send().await.unwrap().status(), 401);
    let last = change(url, json!({"action":"delete","id":second["issued"]["id"]}), 200).await;
    assert_eq!(last["settings"]["enabled"], false);
    assert_eq!(models(url).send().await.unwrap().status(), 200);
    let response = request(url, "/v1/chat/completions", json!({"model":"bonded-model"})).header("x-bond-token", token).send().await.unwrap();
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    assert!(!f.seen().last().unwrap().headers.contains_key("x-bond-token"));
    drop(restarted);
    std::fs::remove_dir_all(dir).unwrap();
}
