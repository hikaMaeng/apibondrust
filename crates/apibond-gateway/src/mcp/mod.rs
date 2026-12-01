mod conversation;
mod profiles;

pub(crate) use conversation::{ManagedRequest, Protocol};
pub(crate) use profiles::Profiles;

use crate::errors::{ApiError, failure};
use axum::http::header::{HeaderName, HeaderValue};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, Tool};
use rmcp::service::{RoleClient, RunningService, ServiceError};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::Mutex;

const MCP_TIMEOUT: Duration = Duration::from_secs(20);
const TOOL_LIST_TTL: Duration = Duration::from_secs(30);
const MAX_TOOL_RESULT: usize = 256 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerConfig {
    #[serde(rename = "type")]
    transport: Option<String>,
    url: Option<String>,
    command: Option<String>,
    cwd: Option<PathBuf>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    disabled: bool,
}

impl ServerConfig {
    fn validate(&self) -> Result<(), &'static str> {
        match (&self.command, &self.url, self.transport.as_deref()) {
            (Some(command), None, None | Some("stdio")) if !command.is_empty() && self.headers.is_empty() => Ok(()),
            (None, Some(url), None | Some("http" | "streamable-http" | "streamableHttp")) if self.args.is_empty() && self.env.is_empty() && self.cwd.is_none() => {
                let url = reqwest::Url::parse(url).map_err(|_| "invalid MCP HTTP URL")?;
                if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
                    return Err("MCP URL must use HTTP(S) and carry no credentials or fragment");
                }
                for (name, value) in &self.headers {
                    let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "invalid MCP HTTP header name")?;
                    HeaderValue::from_str(value).map_err(|_| "invalid MCP HTTP header value")?;
                    if matches!(name.as_str(), "host" | "content-type" | "accept" | "content-length" | "mcp-protocol-version" | "mcp-session-id") {
                        return Err("MCP HTTP settings cannot override protocol headers");
                    }
                }
                Ok(())
            }
            _ => Err("an MCP server needs either a stdio command or a Streamable HTTP URL"),
        }
    }
}

type Service = RunningService<RoleClient, ()>;

struct Connection {
    identity: Arc<()>,
    service: Service,
    tools: Option<(Instant, Vec<Tool>)>,
}

struct Server {
    name: String,
    config: ServerConfig,
    directory: Arc<PathBuf>,
    client: reqwest::Client,
    connection: Mutex<Option<Connection>>,
}

impl Server {
    async fn connect(&self) -> Result<Service, String> {
        if let Some(program) = &self.config.command {
            let directory = self.config.cwd.as_ref().map_or_else(|| (*self.directory).clone(), |path| self.directory.join(path));
            let program = PathBuf::from(program);
            let program = if program.is_relative() && program.parent().is_some_and(|parent| !parent.as_os_str().is_empty()) { directory.join(program) } else { program };
            #[cfg(windows)]
            let mut command = rmcp::transport::which_command(&program).unwrap_or_else(|_| Command::new(program));
            #[cfg(not(windows))]
            let mut command = Command::new(program);
            command
                .current_dir(directory)
                .args(&self.config.args)
                .env_clear()
                .envs(std::env::vars_os().filter(|(key, _)| {
                    key.to_str().is_some_and(|key| {
                        matches!(
                            key.to_ascii_uppercase().as_str(),
                            "PATH" | "PATHEXT" | "HOME" | "USERPROFILE" | "SYSTEMROOT" | "WINDIR" | "TEMP" | "TMP" | "TMPDIR" | "APPDATA" | "LOCALAPPDATA" | "LANG"
                        )
                    })
                }))
                .envs(&self.config.env)
                .kill_on_drop(true);
            #[cfg(windows)]
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            let (transport, _) = TokioChildProcess::builder(command).stderr(Stdio::null()).spawn().map_err(|_| "cannot launch stdio command")?;
            return ().serve(transport).await.map_err(|_| "stdio initialization failed".to_string());
        }

        let url = self.config.url.as_deref().expect("validated HTTP MCP URL");
        let headers = self
            .config
            .headers
            .iter()
            .map(|(key, value)| {
                let name = HeaderName::from_bytes(key.as_bytes()).expect("validated MCP header name");
                let mut value = HeaderValue::from_str(value).expect("validated MCP header value");
                value.set_sensitive(true);
                (name, value)
            })
            .collect::<HashMap<_, _>>();
        let mut config = StreamableHttpClientTransportConfig::with_uri(url).custom_headers(headers);
        config.max_json_response_size = 1024 * 1024;
        config.max_sse_event_size = 1024 * 1024;
        config.max_error_response_size = 0;
        config.reinit_on_expired_session = false;
        let transport = StreamableHttpClientTransport::with_client(self.client.clone(), config);
        ().serve(transport).await.map_err(|_| "HTTP initialization failed".to_string())
    }

    async fn tools(self: &Arc<Self>) -> Result<Vec<HostedTool>, ApiError> {
        tokio::time::timeout(MCP_TIMEOUT, self.list()).await.map_err(|_| failure(504, format!("MCP server {} did not list tools in time", self.name)))?
    }

    async fn list(self: &Arc<Self>) -> Result<Vec<HostedTool>, ApiError> {
        let mut connection = self.connection.lock().await;
        if connection.as_ref().is_none_or(|connection| connection.service.is_closed()) {
            let service = self.connect().await.map_err(|error| failure(502, format!("MCP server {}: {error}", self.name)))?;
            *connection = Some(Connection { identity: Arc::new(()), service, tools: None });
        }
        let current = connection.as_mut().expect("connected");
        if current.tools.as_ref().is_none_or(|(expires, _)| Instant::now() >= *expires) {
            let result = if current.service.peer_info().is_some_and(|info| info.capabilities.tools.is_none()) {
                Ok(Vec::new())
            } else {
                current.service.list_all_tools_with_max_pages(8).await.map(|list| list.items)
            };
            let tools = match result {
                Ok(tools) => tools,
                Err(_) => {
                    *connection = None;
                    return Err(failure(502, format!("MCP server {} could not list tools", self.name)));
                }
            };
            current.tools = Some((Instant::now() + TOOL_LIST_TTL, tools));
        }
        let (_, tools) = current.tools.as_ref().expect("tools listed");
        Ok(tools.iter().cloned().map(|tool| HostedTool::new(self.clone(), tool)).collect())
    }
}

pub(super) struct HostedTool {
    server: Arc<Server>,
    pub(super) name: String,
    tool: Tool,
}

impl HostedTool {
    fn new(server: Arc<Server>, tool: Tool) -> Self {
        let key = serde_json::to_vec(&(&server.name, &tool.name)).expect("names serialize");
        let digest = Sha256::digest(key);
        let suffix: String = tool.name.chars().take(38).map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
        let name = format!("apibond_{:016x}_{suffix}", u64::from_be_bytes(digest[..8].try_into().unwrap()));
        Self { server, name, tool }
    }

    pub(super) fn definition(&self, protocol: Protocol) -> Value {
        let description = format!("{} / {}. {}", self.server.name, self.tool.name, self.tool.description.as_deref().unwrap_or(""));
        let schema = self.tool.input_schema.as_ref();
        match protocol {
            Protocol::Responses => json!({"type":"function","name":self.name,"description":description,"parameters":schema,"strict":false}),
            Protocol::Chat => json!({"type":"function","function":{"name":self.name,"description":description,"parameters":schema}}),
            Protocol::Messages => json!({"name":self.name,"description":description,"input_schema":schema}),
        }
    }

    pub(super) async fn call(&self, arguments: Map<String, Value>) -> (String, bool) {
        let peer = {
            let connection = self.server.connection.lock().await;
            connection.as_ref().map(|connection| (connection.service.peer().clone(), connection.identity.clone()))
        };
        let Some((peer, identity)) = peer else {
            return ("MCP server disconnected before tool invocation".into(), true);
        };
        let request = CallToolRequestParams::new(self.tool.name.clone()).with_arguments(arguments);
        let result = tokio::time::timeout(MCP_TIMEOUT, peer.call_tool(request)).await;
        match result {
            Ok(Ok(result)) => {
                let is_error = result.is_error.unwrap_or(false);
                let text = result.structured_content.map_or_else(
                    || {
                        if result.content.iter().all(|block| block.as_text().is_some()) {
                            result.content.iter().filter_map(|block| block.as_text().map(|text| text.text.as_str())).collect::<Vec<_>>().join("\n")
                        } else {
                            serde_json::to_string(&result.content).unwrap_or_default()
                        }
                    },
                    |structured| structured.to_string(),
                );
                if text.len() > MAX_TOOL_RESULT { ("MCP tool result exceeds the 256 KiB limit".into(), true) } else { (text, is_error) }
            }
            Ok(Err(error)) => {
                if matches!(error, ServiceError::TransportClosed | ServiceError::TransportSend(_)) {
                    let mut connection = self.server.connection.lock().await;
                    if connection.as_ref().is_some_and(|connection| Arc::ptr_eq(&connection.identity, &identity)) {
                        *connection = None;
                    }
                }
                ("MCP tool call failed".into(), true)
            }
            Err(_) => ("MCP tool call timed out; it may have run at the server".into(), true),
        }
    }
}
