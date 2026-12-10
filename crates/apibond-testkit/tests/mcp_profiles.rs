use apibond_config::Config;
use apibond_gateway::Gateway;
use apibond_testkit::serve::serve;
use apibond_testkit::stack::{Stack, scratch};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

#[derive(Default)]
struct Mcp {
    lists: AtomicUsize,
    calls: AtomicUsize,
}

async fn mcp(State(state): State<Arc<Mcp>>, headers: HeaderMap, Json(input): Json<Value>) -> Response {
    assert_eq!(headers["x-test-mcp-token"], "test-only");
    let result = match input["method"].as_str().unwrap() {
        "initialize" => json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}}),
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "tools/list" => {
            state.lists.fetch_add(1, Ordering::SeqCst);
            json!({"tools":[{"name":"lookup","description":"Look up a value by its key","inputSchema":{"type":"object","properties":{"key":{"type":"string"}},"required":["key"]}}]})
        }
        "tools/call" => {
            state.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(input["params"]["name"], "lookup");
            let key = input["params"]["arguments"]["key"].as_str().unwrap();
            json!({"content":[{"type":"text","text":format!("http-{key}")}]})
        }
        _ => panic!("unexpected MCP method {}", input["method"]),
    };
    Json(json!({"jsonrpc":"2.0","id":input["id"],"result":result})).into_response()
}

fn caller_tools(path: &str) -> Vec<Value> {
    ["caller", "caller_aux"]
        .into_iter()
        .map(|name| {
            let schema = json!({"type":"object","properties":{"key":{"type":"string","enum":["client-value"]}},"required":["key"],"additionalProperties":false});
            match path {
                "/v1/chat/completions" => json!({"type":"function","function":{"name":name,"description":"Client-owned tool","parameters":schema,"strict":true}}),
                "/v1/responses" => json!({"type":"function","name":name,"description":"Client-owned tool","parameters":schema,"strict":true}),
                "/v1/messages" => json!({"name":name,"description":"Client-owned tool","input_schema":schema}),
                _ => unreachable!(),
            }
        })
        .collect()
}

async fn inference(uri: Uri, Json(input): Json<Value>) -> Response {
    assert_eq!(input["model"], "upstream-model");
    let definitions = input["tools"].as_array().map_or(&[][..], Vec::as_slice);
    let caller = caller_tools(uri.path());
    assert!(definitions.starts_with(&caller), "client tool definitions or order changed: {definitions:?}");
    let hosted: Vec<_> = definitions.iter().filter_map(|tool| tool["name"].as_str().or_else(|| tool["function"]["name"].as_str())).filter(|name| name.starts_with("apibond_")).collect();
    let input_text = input.to_string();
    let second = input_text.contains("http-smoke") || input_text.contains("stdio-smoke");
    let state = if hosted.is_empty() {
        "plain"
    } else if second {
        "tool-result"
    } else {
        "tool-call"
    };
    assert!(matches!(hosted.len(), 0 | 2));
    assert_eq!(definitions.len(), caller.len() + hosted.len());
    if second && uri.path() == "/v1/responses" && input["store"] != false {
        assert_eq!(input["previous_response_id"], "resp_tool_round");
        assert_eq!(input["input"].as_array().unwrap().len(), 2);
    }
    let value = match (uri.path(), state) {
        ("/v1/responses", "tool-call") => {
            let output: Vec<_> = hosted
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    json!({
                        "type":"function_call","id":format!("fc_{i}"),"name":name,"call_id":format!("call_{i}"),"arguments":"{\"key\":\"smoke\"}"
                    })
                })
                .collect();
            json!({"id":"resp_tool_round","object":"response","status":"completed","output":output})
        }
        ("/v1/responses", _) => json!({"id":"resp_final","object":"response","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":state}]}]}),
        ("/v1/chat/completions", "tool-call") => {
            let calls: Vec<_> = hosted
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    json!({
                        "index":index,"type":"function","id":format!("call_{index}"),"function":{"name":name,"arguments":"{\"key\":\"smoke\"}"}
                    })
                })
                .collect();
            json!({"choices":[{"index":0,"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":calls}}]})
        }
        ("/v1/chat/completions", _) => json!({"choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":state}}]}),
        ("/v1/messages", "tool-call") => {
            let content: Vec<_> = hosted.iter().enumerate().map(|(i, name)| json!({"type":"tool_use","id":format!("call_{i}"),"name":name,"input":{"key":"smoke"}})).collect();
            json!({"type":"message","stop_reason":"tool_use","content":content})
        }
        ("/v1/messages", _) => json!({"type":"message","stop_reason":"end_turn","content":[{"type":"text","text":state}]}),
        _ => unreachable!(),
    };
    if input["stream"] != true {
        return Json(value).into_response();
    }
    let events = match uri.path() {
        "/v1/responses" => vec![json!({"type":"response.completed","response":value})],
        "/v1/chat/completions" => {
            let choice = &value["choices"][0];
            vec![json!({"choices":[{"index":0,"delta":choice["message"]}]}), json!({"choices":[{"index":0,"delta":{},"finish_reason":choice["finish_reason"]}]})]
        }
        "/v1/messages" => {
            let mut events: Vec<_> = value["content"].as_array().unwrap().iter().enumerate().map(|(i, block)| json!({"type":"content_block_start","index":i,"content_block":block})).collect();
            events.push(json!({"type":"message_delta","delta":{"stop_reason":value["stop_reason"]}}));
            events
        }
        _ => unreachable!(),
    };
    let body = events.iter().map(|event| format!("data: {event}\r\n\r\n")).collect::<String>();
    ([("content-type", "text/event-stream")], body).into_response()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn profiles_follow_files_and_host_tools_for_all_inference_protocols() {
    let inference = serve(Router::new().route("/v1/responses", post(inference)).route("/v1/chat/completions", post(inference)).route("/v1/messages", post(inference))).await;
    let mcp_state = Arc::new(Mcp::default());
    let tools = serve(Router::new().route("/mcp", post(mcp)).with_state(mcp_state.clone())).await;
    let config: Config = serde_json::from_value(json!({
        "schema_version":1,"listen":"127.0.0.1:0","inbound_auth":{"mode":"none"},
        "limits":{"max_open_requests":1},
        "backends":{"server":{"base_url":format!("{}/v1",inference.url),"apis":["responses","openai","anthropic"]}},
        "models":{
          "model":{"backends":[{"backend":"server","model":"upstream-model"}]},
          "other":{"backends":[{"backend":"server","model":"upstream-model"}]}
        }
    }))
    .unwrap();
    let stack = Stack::start(config.clone(), Default::default(), 1).await;
    let dir = scratch("mcp-profile");
    std::fs::create_dir(&dir).unwrap();
    let profile = dir.join("model.json");
    let gateway = Gateway::start_with_config_path(config, &stack.env, stack.local.clone(), &stack.servers, "", &dir.join("apibond.json")).unwrap();
    let proxy = serve(apibond_gateway::router(gateway.clone())).await;
    let chat = json!({"model":"model","messages":[{"role":"user","content":"lookup"}],"tools":caller_tools("/v1/chat/completions")});
    let responses = json!({"model":"model","input":"lookup","tools":caller_tools("/v1/responses")});
    let messages = json!({"model":"model","max_tokens":64,"messages":[{"role":"user","content":"lookup"}],"tools":caller_tools("/v1/messages")});
    let request = |path: &str, payload: Value| stack.client.post(format!("{}{path}", proxy.url)).header("content-type", "application/json").body(payload.to_string());
    let answer = request("/v1/responses", responses.clone()).send().await.unwrap().text().await.unwrap();
    assert!(answer.contains("plain"), "{answer}");
    let http = json!({"url":format!("{}/mcp",tools.url),"headers":{"x-test-mcp-token":"test-only"}});
    let python = std::env::var("APIBOND_TEST_MCP_PYTHON").ok();
    let script = dir.join("mcp_fixture.py");
    let second = python.as_ref().map_or_else(
        || http.clone(),
        |python| {
            std::fs::write(&script, STDIO_FIXTURE).unwrap();
            json!({"command":python,"args":["-u",script]})
        },
    );
    std::fs::write(&profile, json!({"mcpServers":{"http":http,"second":second}}).to_string()).unwrap();

    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let response = request("/v1/responses", responses.clone()).send().await.unwrap();
            let status = response.status();
            let body = response.text().await.unwrap();
            assert_eq!(status, 200, "{body}");
            if body.contains("tool-result") {
                break;
            }
            assert!(body.contains("plain"), "{body}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("new profile applied");
    for (path, payload) in [("/v1/responses", responses.clone()), ("/v1/chat/completions", chat), ("/v1/messages", messages)] {
        for stream in [false, true] {
            let mut payload = payload.clone();
            payload["stream"] = json!(stream);
            let response = request(path, payload).send().await.unwrap();
            let status = response.status();
            if stream {
                assert_eq!(response.headers()["content-type"], "text/event-stream");
            }
            assert!(response.headers().contains_key("x-apibond-session-id"));
            let body = response.text().await.unwrap();
            assert_eq!(status, 200, "{body}");
            assert!(body.contains("tool-result"), "{body}");
            assert!(!body.contains("apibond_"), "{body}");
        }
    }
    let mut stateless = responses.clone();
    stateless["store"] = json!(false);
    let response = request("/v1/responses", stateless).send().await.unwrap().text().await.unwrap();
    assert!(response.contains("tool-result"), "{response}");
    assert_eq!(mcp_state.lists.load(Ordering::SeqCst), if python.is_some() { 1 } else { 2 });
    assert_eq!(mcp_state.calls.load(Ordering::SeqCst), if python.is_some() { 8 } else { 16 });

    let mut other = responses.clone();
    other["model"] = json!("other");
    let answer = request("/v1/responses", other).send().await.unwrap().text().await.unwrap();
    assert!(answer.contains("plain"), "{answer}");

    std::fs::write(&profile, b"{").unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while request("/v1/responses", responses.clone()).send().await.unwrap().status() != 503 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("invalid profile detected");
    std::fs::remove_file(&profile).unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let response = request("/v1/responses", responses.clone()).send().await.unwrap();
            if response.text().await.unwrap().contains("plain") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("removed profile disabled");
    drop(proxy);
    drop(gateway);
    if python.is_some() {
        std::fs::remove_file(script).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}

const STDIO_FIXTURE: &str = r#"
import json, sys
for line in sys.stdin:
    req = json.loads(line)
    if 'id' not in req:
        continue
    method = req['method']
    if method == 'initialize':
        result = {'protocolVersion':'2025-11-25','capabilities':{'tools':{}},'serverInfo':{'name':'stdio fixture','version':'1'}}
    elif method == 'tools/list':
        result = {'tools':[{'name':'lookup','inputSchema':{'type':'object'}}]}
    elif method == 'tools/call':
        assert req['params']['name'] == 'lookup'
        result = {'content':[{'type':'text','text':'stdio-' + req['params']['arguments']['key']}]}
    else:
        raise RuntimeError(method)
    print(json.dumps({'jsonrpc':'2.0','id':req['id'],'result':result}), flush=True)
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires APIBOND_TEST_MCP_UPSTREAM and APIBOND_TEST_MCP_UPSTREAM_MODEL"]
async fn responses_with_a_live_upstream() {
    let upstream = std::env::var("APIBOND_TEST_MCP_UPSTREAM").expect("direct upstream base URL including /v1");
    let model = std::env::var("APIBOND_TEST_MCP_UPSTREAM_MODEL").expect("direct upstream model ID");
    let mcp_state = Arc::new(Mcp::default());
    let tools = serve(Router::new().route("/mcp", post(mcp)).with_state(mcp_state.clone())).await;
    let config: Config = serde_json::from_value(json!({
        "schema_version":1,"listen":"127.0.0.1:0","inbound_auth":{"mode":"none"},
        "limits":{"max_open_requests":1},
        "backends":{"upstream":{"base_url":upstream,"apis":["responses"]}},
        "models":{"model":{"backends":[{"backend":"upstream","model":model}]}}
    }))
    .unwrap();
    let stack = Stack::start(config.clone(), Default::default(), 1).await;
    let dir = scratch("mcp-live-profile");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("model.json");
    std::fs::write(&file, json!({"mcpServers":{"fixture":{"url":format!("{}/mcp",tools.url),"headers":{"x-test-mcp-token":"test-only"}}}}).to_string()).unwrap();
    let gateway = Gateway::start_with_config_path(config, &stack.env, stack.local.clone(), &stack.servers, "", &dir.join("apibond.json")).unwrap();
    let proxy = serve(apibond_gateway::router(gateway)).await;
    let request = |payload: Value| stack.client.post(format!("{}/v1/responses", proxy.url)).header("content-type", "application/json").body(payload.to_string()).timeout(Duration::from_secs(45));
    for stream in [false, true] {
        let response =
            request(json!({"model":"model","input":"Use the lookup tool with key smoke, then reply with only its exact result.","max_output_tokens":384,"stream":stream})).send().await.unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("http-smoke"), "{body}");
    }
    assert_eq!(mcp_state.calls.load(Ordering::SeqCst), 2);
    assert_eq!(mcp_state.lists.load(Ordering::SeqCst), 1);
    drop(proxy);
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
