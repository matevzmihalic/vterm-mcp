use crate::{
    keys,
    registry::SessionRegistry,
    session::{SessionInfo, StartParams, spawn_session},
};
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Content, ServerCapabilities, ServerInfo},
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

#[derive(Clone)]
pub struct VtermServer {
    registry: SessionRegistry,
    tool_router: ToolRouter<VtermServer>,
}

impl VtermServer {
    pub fn new() -> Self {
        Self {
            registry: SessionRegistry::new(),
            tool_router: Self::tool_router(),
        }
    }
}

fn err_to_mcp(e: impl std::fmt::Display) -> McpError {
    McpError::internal_error(e.to_string(), None)
}

fn ok_json<T: Serialize>(v: &T) -> Result<CallToolResult, McpError> {
    let s = serde_json::to_string_pretty(v).map_err(err_to_mcp)?;
    Ok(CallToolResult::success(vec![Content::text(s)]))
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StartSessionArgs {
    /// Command to execute (e.g. "bash", "htop", "vim").
    pub command: String,
    /// Arguments passed to the command.
    #[serde(default)]
    pub args: Vec<String>,
    /// Working directory for the child process.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Extra environment variables.
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// Terminal width in columns. Default 80.
    #[serde(default)]
    pub cols: Option<u16>,
    /// Terminal height in rows. Default 24.
    #[serde(default)]
    pub rows: Option<u16>,
    /// If set, record the session as an asciinema .cast at this path.
    #[serde(default)]
    pub record_cast: Option<String>,
    /// Optional explicit session id. If omitted, a UUID is generated.
    #[serde(default)]
    pub id: Option<String>,
}

#[derive(Debug, Serialize)]
struct StartSessionReply {
    session_id: String,
    mirror_path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionIdArg {
    pub session_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetScreenArgs {
    pub session_id: String,
    /// If true, include per-cell fg/bg colors in the response.
    #[serde(default)]
    pub include_styles: bool,
    /// If true, attach the pixels of each visible kitty-graphics placement
    /// as PNG image content (cropped to the placement's source rect).
    /// Placement metadata is always returned in `images`.
    #[serde(default)]
    pub include_images: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetImageArgs {
    pub session_id: String,
    /// Kitty-graphics image id (from `images[].image_id` in `get_screen`).
    pub image_id: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SendKeysArgs {
    pub session_id: String,
    /// Named keys in key notation: "Enter", "C-c", "M-x", "Up", "F1", single chars.
    #[serde(default)]
    pub keys: Vec<String>,
    /// Raw text to type (sent byte-for-byte, after keys).
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WaitForTextArgs {
    pub session_id: String,
    /// Substring or regex to look for on the current screen.
    pub pattern: String,
    /// If true, `pattern` is a regex.
    #[serde(default)]
    pub regex: bool,
    /// Timeout in milliseconds. Default 5000.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[tool_router]
impl VtermServer {
    #[tool(description = "Spawn a TUI on a pseudo-terminal. Returns the session_id.")]
    async fn start_session(
        &self,
        Parameters(args): Parameters<StartSessionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let id = args.id.unwrap_or_else(|| Uuid::new_v4().to_string());
        let params = StartParams {
            id: id.clone(),
            command: args.command,
            args: args.args,
            cwd: args.cwd.map(PathBuf::from),
            env: args.env,
            cols: args.cols.unwrap_or(80),
            rows: args.rows.unwrap_or(24),
            record_cast: args.record_cast.map(PathBuf::from),
        };
        let handle = spawn_session(params).map_err(err_to_mcp)?;
        let mirror_path = handle.mirror_path.clone();
        self.registry.insert(handle);
        ok_json(&StartSessionReply { session_id: id, mirror_path })
    }

    #[tool(description = "Terminate a session and reap the child process.")]
    async fn stop_session(
        &self,
        Parameters(args): Parameters<SessionIdArg>,
    ) -> Result<CallToolResult, McpError> {
        match self.registry.remove(&args.session_id) {
            Some(h) => {
                h.shutdown().await;
                ok_json(&serde_json::json!({"stopped": args.session_id}))
            }
            None => Err(McpError::invalid_params(
                format!("no such session: {}", args.session_id),
                None,
            )),
        }
    }

    #[tool(description = "List all active sessions.")]
    async fn list_sessions(&self) -> Result<CallToolResult, McpError> {
        let mut out: Vec<SessionInfo> = Vec::new();
        for h in self.registry.values() {
            match h.info().await {
                Ok(info) => out.push(info),
                Err(_) => {}
            }
        }
        ok_json(&out)
    }

    #[tool(
        description = "Snapshot the current screen of a session (text grid + cursor). Kitty-graphics image placements are listed in `images`; set `include_images` to also receive their pixels as PNG image content."
    )]
    async fn get_screen(
        &self,
        Parameters(args): Parameters<GetScreenArgs>,
    ) -> Result<CallToolResult, McpError> {
        let h = self.registry.get(&args.session_id).map_err(err_to_mcp)?;
        let mut dump = h
            .get_screen(args.include_styles, args.include_images)
            .await
            .map_err(err_to_mcp)?;
        let image_data = std::mem::take(&mut dump.image_data);
        let mut content = vec![Content::text(
            serde_json::to_string_pretty(&dump).map_err(err_to_mcp)?,
        )];
        for img in image_data {
            content.push(Content::text(format!(
                "image_id={} placement_id={}",
                img.image_id, img.placement_id
            )));
            content.push(Content::image(BASE64.encode(&img.png), "image/png"));
        }
        Ok(CallToolResult::success(content))
    }

    #[tool(
        description = "Fetch a kitty-graphics image stored in a session's terminal as a full, uncropped PNG. Get ids from `images[].image_id` in `get_screen`."
    )]
    async fn get_image(
        &self,
        Parameters(args): Parameters<GetImageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let h = self.registry.get(&args.session_id).map_err(err_to_mcp)?;
        let (info, png) = h.get_image(args.image_id).await.map_err(err_to_mcp)?;
        Ok(CallToolResult::success(vec![
            Content::text(serde_json::to_string_pretty(&info).map_err(err_to_mcp)?),
            Content::image(BASE64.encode(&png), "image/png"),
        ]))
    }

    #[tool(
        description = "Send keystrokes and/or raw text to a session. Key notation: \"Enter\", \"C-c\", \"M-x\", \"Up\", \"F1\", single chars. Both `keys` and `text` may be supplied; `keys` are sent first."
    )]
    async fn send_keys(
        &self,
        Parameters(args): Parameters<SendKeysArgs>,
    ) -> Result<CallToolResult, McpError> {
        let h = self.registry.get(&args.session_id).map_err(err_to_mcp)?;
        if !args.keys.is_empty() {
            let mut parsed = Vec::with_capacity(args.keys.len());
            for k in &args.keys {
                parsed.push(keys::parse(k).map_err(err_to_mcp)?);
            }
            h.send_keys(parsed).await.map_err(err_to_mcp)?;
        }
        if let Some(text) = args.text {
            h.send_text(text).await.map_err(err_to_mcp)?;
        }
        ok_json(&serde_json::json!({"ok": true}))
    }

    #[tool(
        description = "Block until `pattern` appears on the screen or `timeout_ms` elapses. Returns the row/col of the match."
    )]
    async fn wait_for_text(
        &self,
        Parameters(args): Parameters<WaitForTextArgs>,
    ) -> Result<CallToolResult, McpError> {
        let h = self.registry.get(&args.session_id).map_err(err_to_mcp)?;
        let timeout = Duration::from_millis(args.timeout_ms.unwrap_or(5000));
        let m = h
            .wait_for_text(args.pattern, args.regex, timeout)
            .await
            .map_err(err_to_mcp)?;
        ok_json(&serde_json::json!({
            "row": m.row,
            "col": m.col,
            "match": m.matched,
        }))
    }
}

#[tool_handler]
impl ServerHandler for VtermServer {
    fn get_info(&self) -> ServerInfo {
        let mut info = ServerInfo::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some(
            "Drive and test TUI applications via a libghostty-powered PTY. \
             Start with `start_session`, then use `get_screen`, `send_keys`, \
             and `wait_for_text` to interact. Call `stop_session` when done."
                .into(),
        );
        info
    }
}

impl Default for VtermServer {
    fn default() -> Self {
        Self::new()
    }
}

// Keep RequestContext symbol used so `use` is not flagged when routes don't need it.
#[allow(dead_code)]
fn _unused(_ctx: RequestContext<rmcp::RoleServer>) {}
