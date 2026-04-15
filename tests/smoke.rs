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
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn spawn_read_send_keys_stop() {
    let mut cli = McpClient::spawn();

    // Initialize handshake.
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
