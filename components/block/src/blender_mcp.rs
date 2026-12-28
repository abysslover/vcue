use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;
use thiserror::Error;

const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 8192;

/// Wire protocol used when talking to `ahujasid__mcp-for-blender` over loopback TCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlenderWireProtocol {
    /// Newline-delimited JSON-RPC 2.0 (default for backward compatibility).
    #[default]
    JsonRpc2,
    /// Native `ahujasid/blender-mcp` addon TCP wire format:
    /// request `{"type": "<command>", "params": {...}}`,
    /// response `{"status": "success", "result": ...}` or `{"status": "error", "message": "..."}`.
    AhujasidNative,
}

/// Allowed high-level render passes requested from Blender MCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderPassKind {
    Color,
    ObjectIdMask,
    Depth,
    TopDown,
}

/// Deterministic allow-listed high-level commands for `ahujasid__mcp-for-blender`.
/// Raw arbitrary script execution (`execute_blender_code`) is intentionally excluded by contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum BlenderCommand {
    GetAddonInfo {},
    GetSceneInfo {},
    GetObjectInfo {
        name: String,
    },
    GetViewportScreenshot {
        max_size: u32,
    },
    PlaceMannequin {
        character_id: String,
        stage_id: String,
        pos_m: [f32; 3],
        yaw_deg: f32,
        pose_name: String,
        height_m: f32,
    },
    SetCamera {
        camera_id: String,
        pos_m: [f32; 3],
        target_m: [f32; 3],
        focal_mm: f32,
        width: u32,
        height: u32,
    },
    SetSun {
        azimuth_deg: f32,
        elevation_deg: f32,
    },
    RenderBlockingPass {
        shot_id: String,
        out_dir: String,
        passes: Vec<RenderPassKind>,
    },
    QueryObjectBounds {
        object_ids: Vec<String>,
    },
}

impl BlenderCommand {
    pub fn method_name(&self) -> &'static str {
        match self {
            Self::GetAddonInfo {} => "get_addon_info",
            Self::GetSceneInfo {} => "get_scene_info",
            Self::GetObjectInfo { .. } => "get_object_info",
            Self::GetViewportScreenshot { .. } => "get_viewport_screenshot",
            Self::PlaceMannequin { .. } => "place_mannequin",
            Self::SetCamera { .. } => "set_camera",
            Self::SetSun { .. } => "set_sun",
            Self::RenderBlockingPass { .. } => "render_blocking_pass",
            Self::QueryObjectBounds { .. } => "query_object_bounds",
        }
    }
}

/// Native `ahujasid/blender-mcp` addon request envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AhujasidRequest {
    #[serde(rename = "type")]
    pub command_type: String,
    pub params: serde_json::Value,
}

/// Native `ahujasid/blender-mcp` addon response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AhujasidResponse {
    pub status: String,
    #[serde(default)]
    pub result: Option<serde_json::Value>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(default)]
    pub result: Option<serde_json::Value>,
    #[serde(default)]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Error)]
pub enum BlenderMcpError {
    #[error("forbidden Blender MCP method '{0}': raw code execution is disallowed")]
    ForbiddenMethod(String),
    #[error("non-loopback Blender MCP address '{0}' refused (loopback only)")]
    NonLoopbackAddress(SocketAddr),
    #[error("TCP IO error talking to Blender MCP: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization/parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Blender MCP RPC error {code}: {message}")]
    Rpc { code: i64, message: String },
    #[error("Blender MCP native error: {message}")]
    Native { message: String },
    #[error("Blender MCP returned empty response or mismatched id (expected {expected}, got {got})")]
    ProtocolMismatch { expected: u64, got: u64 },
}

/// Strictly deny any raw code-execution tool name on the Blender MCP surface.
pub fn validate_method_allowed(method: &str) -> Result<(), BlenderMcpError> {
    let lower = method.trim().to_ascii_lowercase();
    let forbidden = [
        "execute_blender_code",
        "execute_code",
        "exec",
        "eval",
        "python",
        "run_script",
        "shell",
    ];
    if forbidden.iter().any(|bad| lower.contains(bad)) {
        return Err(BlenderMcpError::ForbiddenMethod(method.to_string()));
    }
    let allowed = [
        "get_addon_info",
        "get_scene_info",
        "get_object_info",
        "get_viewport_screenshot",
        "place_mannequin",
        "set_camera",
        "set_sun",
        "render_blocking_pass",
        "query_object_bounds",
    ];
    if !allowed.contains(&lower.as_str()) {
        return Err(BlenderMcpError::ForbiddenMethod(method.to_string()));
    }
    Ok(())
}

/// Pure-std loopback TCP client for `ahujasid__mcp-for-blender` (JSON-RPC 2.0 or native TCP).
pub struct BlenderMcpClient {
    addr: SocketAddr,
    timeout: Duration,
    next_id: u64,
    protocol: BlenderWireProtocol,
}

impl BlenderMcpClient {
    /// Construct a client targeting a loopback address (`127.0.0.1` or `::1`),
    /// defaulting to `BlenderWireProtocol::JsonRpc2`.
    pub fn new(addr: SocketAddr, timeout: Duration) -> Result<Self, BlenderMcpError> {
        Self::new_with_protocol(addr, timeout, BlenderWireProtocol::JsonRpc2)
    }

    /// Construct a client targeting a loopback address with an explicit wire protocol.
    pub fn new_with_protocol(
        addr: SocketAddr,
        timeout: Duration,
        protocol: BlenderWireProtocol,
    ) -> Result<Self, BlenderMcpError> {
        if !addr.ip().is_loopback() {
            return Err(BlenderMcpError::NonLoopbackAddress(addr));
        }
        Ok(Self {
            addr,
            timeout,
            next_id: 1,
            protocol,
        })
    }

    /// Override the wire protocol used by subsequent calls.
    pub fn with_protocol(mut self, protocol: BlenderWireProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    pub fn protocol(&self) -> BlenderWireProtocol {
        self.protocol
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Encode a high-level allow-listed command into a JSON-RPC 2.0 request.
    pub fn build_request(&mut self, cmd: &BlenderCommand) -> Result<JsonRpcRequest, BlenderMcpError> {
        let method = cmd.method_name();
        validate_method_allowed(method)?;
        let val = serde_json::to_value(cmd)?;
        let params = val
            .get("params")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        self.build_jsonrpc_request(method, params)
    }

    /// Encode a high-level allow-listed command into an `ahujasid` native request.
    pub fn build_ahujasid_request(
        &self,
        cmd: &BlenderCommand,
    ) -> Result<AhujasidRequest, BlenderMcpError> {
        let method = cmd.method_name();
        validate_method_allowed(method)?;
        let val = serde_json::to_value(cmd)?;
        let params = val
            .get("params")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        Ok(AhujasidRequest {
            command_type: method.to_string(),
            params,
        })
    }

    /// Send a single high-level command over loopback TCP using the configured wire protocol.
    pub fn call(&mut self, cmd: &BlenderCommand) -> Result<serde_json::Value, BlenderMcpError> {
        let method = cmd.method_name();
        let val = serde_json::to_value(cmd)?;
        let params = val
            .get("params")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        self.call_raw(method, params)
    }

    /// Validate `method` against the strict allow-list before opening any socket,
    /// then dispatch using the configured wire protocol.
    pub fn call_raw(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, BlenderMcpError> {
        validate_method_allowed(method)?;
        match self.protocol {
            BlenderWireProtocol::JsonRpc2 => self.call_jsonrpc2(method, params),
            BlenderWireProtocol::AhujasidNative => self.call_ahujasid_native(method, params),
        }
    }

    fn build_jsonrpc_request(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<JsonRpcRequest, BlenderMcpError> {
        validate_method_allowed(method)?;
        let id = self.next_id;
        self.next_id += 1;
        Ok(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.to_string(),
            params,
        })
    }

    fn connect_stream(&self) -> Result<TcpStream, BlenderMcpError> {
        let stream = TcpStream::connect_timeout(&self.addr, self.timeout)?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        Ok(stream)
    }

    fn call_jsonrpc2(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, BlenderMcpError> {
        let req = self.build_jsonrpc_request(method, params)?;
        let mut stream = self.connect_stream()?;

        let mut payload = serde_json::to_string(&req)?;
        payload.push('\n');
        stream.write_all(payload.as_bytes())?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let read_bytes = reader.read_line(&mut line)?;
        if read_bytes == 0 {
            return Err(BlenderMcpError::ProtocolMismatch {
                expected: req.id,
                got: 0,
            });
        }

        let resp: JsonRpcResponse = serde_json::from_str(line.trim())?;
        if resp.id != req.id {
            return Err(BlenderMcpError::ProtocolMismatch {
                expected: req.id,
                got: resp.id,
            });
        }
        if let Some(err) = resp.error {
            return Err(BlenderMcpError::Rpc {
                code: err.code,
                message: err.message,
            });
        }
        Ok(resp.result.unwrap_or(serde_json::Value::Null))
    }

    fn call_ahujasid_native(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, BlenderMcpError> {
        let req = AhujasidRequest {
            command_type: method.to_string(),
            params,
        };
        let mut stream = self.connect_stream()?;

        let payload = serde_json::to_vec(&req)?;
        stream.write_all(&payload)?;
        stream.flush()?;

        let raw = read_full_json_response(&mut stream)?;
        let resp: AhujasidResponse = serde_json::from_slice(&raw)?;
        match resp.status.as_str() {
            "success" => Ok(resp.result.unwrap_or_else(|| serde_json::json!({}))),
            "error" => Err(BlenderMcpError::Native {
                message: resp
                    .message
                    .unwrap_or_else(|| "Unknown error from Blender".to_string()),
            }),
            other => Err(BlenderMcpError::Native {
                message: format!("unexpected response status '{other}'"),
            }),
        }
    }
}

/// Read a complete UTF-8 JSON document from `stream` in chunks without requiring a trailing newline,
/// mirroring `ahujasid/blender-mcp`'s `receive_full_response`.
fn read_full_json_response(stream: &mut TcpStream) -> Result<Vec<u8>, BlenderMcpError> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; READ_CHUNK_BYTES];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            if buf.is_empty() {
                return Err(BlenderMcpError::Native {
                    message: "connection closed before receiving any data".to_string(),
                });
            }
            serde_json::from_slice::<serde_json::Value>(&buf)?;
            return Ok(buf);
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_RESPONSE_BYTES {
            return Err(BlenderMcpError::Native {
                message: format!("response exceeded {MAX_RESPONSE_BYTES} bytes"),
            });
        }
        match serde_json::from_slice::<serde_json::Value>(&buf) {
            Ok(_) => return Ok(buf),
            Err(err) if err.is_eof() => continue,
            Err(err) => return Err(BlenderMcpError::Json(err)),
        }
    }
}
