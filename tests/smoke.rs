//! End-to-end smoke test for vterm-mcp by launching the binary as an MCP
//! client sees it: spawn the binary, talk JSON-RPC over stdio, drive a
//! trivial TUI.

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::Duration,
};

struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpClient {
    fn spawn() -> Self {
        let bin = env!("CARGO_BIN_EXE_vterm-mcp");
        let mut cmd = Command::new(bin);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        let mut child = cmd.spawn().expect("spawn binary");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdin, stdout, next_id: 1 }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        writeln!(self.stdin, "{}", req).unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            let n = self.stdout.read_line(&mut line).unwrap();
            assert!(n > 0, "EOF reading response");
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                return v;
            }
            // skip notifications
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        writeln!(self.stdin, "{}", msg).unwrap();
        self.stdin.flush().unwrap();
    }

    fn call_tool(&mut self, name: &str, args: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": args }),
        )
    }

    fn text_content(resp: &Value) -> String {
        resp["result"]["content"][0]["text"].as_str().unwrap().to_string()
    }

    /// Spawn the binary and complete the MCP initialize handshake.
    fn connect() -> Self {
        let mut cli = Self::spawn();
        let init = cli.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "smoke", "version": "0" }
            }),
        );
        assert!(init["result"].is_object(), "initialize failed: {init}");
        cli.notify("notifications/initialized", json!({}));
        cli
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn spawn_read_send_keys_stop() {
    let mut cli = McpClient::connect();

    // Start a session running `sh -c 'echo BANNER; cat'`.
    let r = cli.call_tool(
        "start_session",
        json!({
            "command": "sh",
            "args": ["-c", "echo BANNER; cat"],
            "cols": 80,
            "rows": 24
        }),
    );
    let body: Value = serde_json::from_str(&McpClient::text_content(&r)).unwrap();
    let sid = body["session_id"].as_str().unwrap().to_string();

    // Wait for BANNER to appear.
    let w = cli.call_tool(
        "wait_for_text",
        json!({ "session_id": sid, "pattern": "BANNER", "timeout_ms": 3000 }),
    );
    let m: Value = serde_json::from_str(&McpClient::text_content(&w)).unwrap();
    assert_eq!(m["match"].as_str(), Some("BANNER"));

    // Send text; the child `cat` will echo it back.
    cli.call_tool(
        "send_keys",
        json!({ "session_id": sid, "text": "hello-world\n" }),
    );
    let w2 = cli.call_tool(
        "wait_for_text",
        json!({ "session_id": sid, "pattern": "hello-world", "timeout_ms": 3000 }),
    );
    let m2: Value = serde_json::from_str(&McpClient::text_content(&w2)).unwrap();
    assert_eq!(m2["match"].as_str(), Some("hello-world"));

    // get_screen returns cursor + lines.
    let s = cli.call_tool("get_screen", json!({ "session_id": sid }));
    let dump: Value = serde_json::from_str(&McpClient::text_content(&s)).unwrap();
    assert_eq!(dump["cols"].as_u64(), Some(80));
    assert!(dump["lines"].as_array().unwrap().iter()
        .any(|l| l.as_str().unwrap_or("").contains("BANNER")));

    // Clean up.
    cli.call_tool("stop_session", json!({ "session_id": sid }));
    std::thread::sleep(Duration::from_millis(100));
}

/// Encode raw RGBA pixels as a PNG.
fn make_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(rgba).unwrap();
    out
}

/// Decode a PNG into (width, height, color type, pixels).
fn read_png(bytes: &[u8]) -> (u32, u32, png::ColorType, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    buf.truncate(info.buffer_size());
    (info.width, info.height, info.color_type, buf)
}

/// Start a session that emits `payload` (a kitty APC body) followed by a
/// marker line, then idles. Returns the session id once the marker shows.
fn start_with_kitty_image(cli: &mut McpClient, payload: &str) -> String {
    // printf %b expands the \033 escapes; the payload is plain ASCII.
    let script = format!("printf '\\033_G{payload}\\033\\\\'; echo; echo IMG-DONE; cat");
    let r = cli.call_tool(
        "start_session",
        json!({ "command": "sh", "args": ["-c", script], "cols": 40, "rows": 12 }),
    );
    let body: Value = serde_json::from_str(&McpClient::text_content(&r)).unwrap();
    let sid = body["session_id"].as_str().unwrap().to_string();
    let w = cli.call_tool(
        "wait_for_text",
        json!({ "session_id": sid, "pattern": "IMG-DONE", "timeout_ms": 3000 }),
    );
    assert!(w["result"].is_object(), "wait failed: {w}");
    sid
}

#[test]
fn kitty_png_image_roundtrip() {
    use base64::{Engine, engine::general_purpose::STANDARD as B64};
    let mut cli = McpClient::connect();

    // 4x2 image: distinct colour per pixel so crops/orientation are checked.
    let mut rgba = Vec::new();
    for i in 0..8u8 {
        rgba.extend_from_slice(&[i * 30, 255 - i * 30, i * 10, 255]);
    }
    let png = make_png(4, 2, &rgba);
    let sid = start_with_kitty_image(
        &mut cli,
        &format!("a=T,f=100,i=7,q=2;{}", B64.encode(&png)),
    );

    // Metadata only by default.
    let s = cli.call_tool("get_screen", json!({ "session_id": sid }));
    let content = s["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 1, "no image content unless requested: {s}");
    let dump: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    let images = dump["images"].as_array().expect("images listed");
    assert_eq!(images.len(), 1, "{dump}");
    let p = &images[0];
    assert_eq!(p["image_id"], 7);
    assert_eq!(p["image_width"], 4);
    assert_eq!(p["image_height"], 2);
    assert_eq!(p["visible"], true);
    assert_eq!(p["virtual"], false);
    assert_eq!(p["row"], 0);
    assert_eq!(p["col"], 0);

    // With pixels: label + PNG content block that decodes to the same image.
    let s = cli.call_tool(
        "get_screen",
        json!({ "session_id": sid, "include_images": true }),
    );
    let content = s["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 3, "{s}");
    assert!(content[1]["text"].as_str().unwrap().contains("image_id=7"));
    assert_eq!(content[2]["type"], "image");
    assert_eq!(content[2]["mimeType"], "image/png");
    let bytes = B64.decode(content[2]["data"].as_str().unwrap()).unwrap();
    let (w, h, ct, px) = read_png(&bytes);
    assert_eq!((w, h, ct), (4, 2, png::ColorType::Rgba));
    assert_eq!(px, rgba);

    // get_image returns the full image by id.
    let g = cli.call_tool("get_image", json!({ "session_id": sid, "image_id": 7 }));
    let content = g["result"]["content"].as_array().unwrap();
    let info: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(info["width"], 4);
    let bytes = B64.decode(content[1]["data"].as_str().unwrap()).unwrap();
    assert_eq!(read_png(&bytes).3, rgba);

    // Unknown id is an error, not a crash.
    let bad = cli.call_tool("get_image", json!({ "session_id": sid, "image_id": 99 }));
    assert!(bad["error"].is_object() || bad["result"]["isError"] == true, "{bad}");

    cli.call_tool("stop_session", json!({ "session_id": sid }));
}

#[test]
fn kitty_raw_rgb_image_cropped() {
    use base64::{Engine, engine::general_purpose::STANDARD as B64};
    let mut cli = McpClient::connect();

    // 3x2 raw RGB (f=24); show only the 2x1 source rect at x=1,y=1.
    let rgb: Vec<u8> = (0..18u8).map(|i| i * 10).collect();
    let sid = start_with_kitty_image(
        &mut cli,
        &format!("a=T,f=24,s=3,v=2,i=3,x=1,y=1,w=2,h=1,q=2;{}", B64.encode(&rgb)),
    );

    let s = cli.call_tool(
        "get_screen",
        json!({ "session_id": sid, "include_images": true }),
    );
    let content = s["result"]["content"].as_array().unwrap();
    let dump: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    let p = &dump["images"][0];
    assert_eq!(p["format"], "rgb", "{dump}");
    assert_eq!(p["source"], json!({ "x": 1, "y": 1, "width": 2, "height": 1 }));

    let bytes = B64.decode(content[2]["data"].as_str().unwrap()).unwrap();
    let (w, h, ct, px) = read_png(&bytes);
    assert_eq!((w, h, ct), (2, 1, png::ColorType::Rgb));
    // Row 1, pixels 1..3 of the source.
    assert_eq!(px, rgb[12..18].to_vec());

    cli.call_tool("stop_session", json!({ "session_id": sid }));
}
