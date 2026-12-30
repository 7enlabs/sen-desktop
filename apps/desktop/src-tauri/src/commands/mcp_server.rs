//! MCP (Model Context Protocol) server over stdio for Sen Desktop.
//!
//! `sen-desktop --mcp-server` becomes an MCP server for other agents: it
//! speaks newline-delimited JSON-RPC 2.0 on stdin/stdout and never starts the
//! GUI. Tools are the Sen tool surface, every call goes through the P0-2
//! approval gate (`commands::approval_gate`) before anything runs:
//!
//!   never-tier    -> DENIED (no approval path)
//!   not in policy -> DENIED (default-deny; policy only from
//!                    `<real home>/.config/sen-desktop/mcp-policy.json`)
//!   ask-first     -> APPROVAL_REQUIRED until a live, single-use grant exists
//!                    for this session + tool + idempotency key
//!   auto          -> allowed once the policy names it
//!
//! Grants live in `<config>/approvals.json` (array of `Approval`, decoded by
//! the same struct the gate uses). An ask-first call spends its grant and the
//! file is rewritten without it, so the same approval can never be replayed.
//!
//! Permission granted is not execution: on an allowed `sen_tool_call` the
//! server returns the gate decision, and continues to say
//! TOOL_EXECUTION_NOT_WIRED for real side effects while the Sen execution
//! phase is not wired. It never pretends a tool ran.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;

use serde_json::{json, Value};

use super::approval_gate::{
    classify_tool, gate_tool_call, ActivityLog, Approval, ApprovalStore, ApprovalTier,
    GateDecision, ToolPolicy, ASK_FIRST_TOOLS, AUTO_TOOLS, NEVER_TOOLS,
};
use super::skill_registry::SkillRegistry;

const PROTOCOL_VERSION: &str = "2025-06-18";
const DEFAULT_SESSION: &str = "mcp-default";
const ERR_TOOL_EXECUTION_NOT_WIRED: &str = "TOOL_EXECUTION_NOT_WIRED";

pub struct McpState {
    pub policy: ToolPolicy,
    pub approvals: ApprovalStore,
    pub log: ActivityLog,
    pub skills_root: Option<PathBuf>,
}

fn config_dir_for(home: &str) -> PathBuf {
    PathBuf::from(home).join(".config").join("sen-desktop")
}

/// The home comes from the passwd entry of the effective user, never
/// from the environment. HOME, XDG_CONFIG_HOME and SEN_CONFIG_DIR are
/// all writable by whoever spawns this process, and an env var must
/// never choose where approvals are read from.
#[cfg(unix)]
fn config_dir() -> Option<PathBuf> {
    use std::ffi::CStr;
    let mut buf = vec![0u8; 4096];
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut pwd,
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
        return None;
    }
    let home = unsafe { CStr::from_ptr(pwd.pw_dir) }.to_str().ok()?;
    if home.trim().is_empty() {
        return None;
    }
    Some(config_dir_for(home))
}

/// ponytail: no known-folder lookup on Windows yet, so approvals stay
/// fail-closed there instead of trusting USERPROFILE. Add
/// SHGetKnownFolderPath when Sen ships on Windows.
#[cfg(not(unix))]
fn config_dir() -> Option<PathBuf> {
    None
}

impl McpState {
    pub fn from_env() -> McpState {
        let mut policy = ToolPolicy::new();
        if let Some(dir) = config_dir() {
            if let Ok(text) = std::fs::read_to_string(dir.join("mcp-policy.json")) {
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    if let Some(arr) = v.get("allow").and_then(|a| a.as_array()) {
                        for item in arr {
                            if let Some(name) = item.as_str() {
                                policy.allow_tool(name);
                            }
                        }
                    }
                }
            }
        }
        let skills_root = std::env::var("SEN_SKILLS_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| config_dir().map(|d| d.join("skills")));

        let mut state = McpState {
            policy,
            approvals: ApprovalStore::new(),
            log: ActivityLog::new(),
            skills_root,
        };
        state.load_grants();
        state
    }

    /// Read `<config>/approvals.json` into a fresh grant store. Expired grants
    /// are dropped on read by the gate itself.
    pub fn load_grants(&mut self) {
        self.approvals = ApprovalStore::new();
        let Some(dir) = config_dir() else { return };
        let Ok(text) = std::fs::read_to_string(dir.join("approvals.json")) else {
            return;
        };
        let Ok(list) = serde_json::from_str::<Vec<Approval>>(&text) else {
            return;
        };
        for a in list {
            self.approvals.grant_with_expiry(
                &a.tool_name,
                &a.idempotency_key,
                &a.granted_by,
                &a.session_id,
                a.expires_at_secs,
            );
        }
    }

    /// Rewrite the grant file from the live store (called after a grant was
    /// spent, so a single-use approval cannot come back on the next read).
    pub fn persist_grants(&mut self) {
        let Some(dir) = config_dir() else { return };
        let grants = self.approvals.list();
        if let Ok(text) = serde_json::to_string_pretty(&grants) {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("approvals.json"), text);
        }
    }

    fn skill_meta(&self, name: Option<&str>, query: Option<&str>) -> Result<String, String> {
        let Some(root) = &self.skills_root else {
            return Ok(json!({"skills": [], "note": "no skills root configured"}).to_string());
        };
        let mut reg = SkillRegistry::new();
        let report = reg.scan(root)?;
        if let Some(q) = query {
            if let Some(hit) = reg.match_skill(q) {
                return serde_json::to_string(&hit).map_err(|e| e.to_string());
            }
            return Ok(json!({"match": null, "reason": "no skill matched"}).to_string());
        }
        if let Some(n) = name {
            return match reg.get(n) {
                Some(meta) => serde_json::to_string(&meta).map_err(|e| e.to_string()),
                None => Ok(json!({"match": null, "reason": "unknown skill"}).to_string()),
            };
        }
        let mut out = json!({"skills": reg.list(), "scanned": report.loaded.len()});
        if !report.failed.is_empty() {
            out["failed"] = json!(report.failed);
        }
        Ok(out.to_string())
    }
}

fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "sen_list_skills",
            "description": "List installed Sen skills (name, description, triggers). Metadata only, never a skill body.",
            "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "additionalProperties": false}
        }),
        json!({
            "name": "sen_match_skill",
            "description": "Match one request against installed Sen skills by trigger.",
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string"}},
                "required": ["query"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "sen_gate_tiers",
            "description": "Show the approval-gate tier tables (auto / ask-first / never) and the active policy.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }),
        json!({
            "name": "sen_activity_log",
            "description": "Read the append-only approval-gate activity log of this process.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }),
        json!({
            "name": "sen_tool_call",
            "description": "Ask the Sen approval gate whether one tool call may run. Read-only tools are auto-tier, send/buy/sign/delete are ask-first and need an approval for this session + tool + idempotency_key.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tool_name": {"type": "string"},
                    "session_id": {"type": "string"},
                    "idempotency_key": {"type": "string"},
                    "actor": {"type": "string"}
                },
                "required": ["tool_name", "idempotency_key"],
                "additionalProperties": false
            }
        }),
    ]
}

pub fn handle_message(state: &mut McpState, msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let rid = msg.get("id").cloned()?;
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "sen-desktop", "version": env!("CARGO_PKG_VERSION")}
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tool_defs()})),
        "tools/call" => call_tool(state, &params),
        other => Err((-32601, format!("method not found: {other}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": rid, "result": r}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": rid, "error": {"code": code, "message": message}})
        }
    })
}

fn call_tool(state: &mut McpState, params: &Value) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(|n| n.as_str())
        .ok_or((-32602, "missing tool name".to_string()))?;
    let args = params.get("arguments").cloned().unwrap_or(json!({}));

    // Metadata tools are gated like everything else: no policy, no answer.
    let idem = args
        .get("idempotency_key")
        .and_then(|k| k.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("mcp-{}", std::process::id()));
    let session = args
        .get("session_id")
        .and_then(|s| s.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_SESSION)
        .to_string();
    let gated_tool = match name {
        "sen_tool_call" => args.get("tool_name").and_then(|t| t.as_str()).unwrap_or(""),
        other => other,
    };

    let ev = gate_tool_call(
        &state.policy,
        &mut state.approvals,
        &mut state.log,
        "mcp",
        gated_tool,
        &idem,
        &session,
    );
    let tier = ev.tier.as_str();
    match ev.decision {
        GateDecision::Deny => Ok(error_result(name, tier, &ev.reason)),
        GateDecision::AskFirst => Ok(json!({
            "content": [{"type": "text", "text": format!("APPROVAL_REQUIRED: {}", ev.reason)}],
            "isError": true
        })),
        GateDecision::Allow => {
            if ev.tier == ApprovalTier::AskFirst {
                state.persist_grants();
            }
            match run_tool(state, name, &args) {
                Ok(text) => {
                    Ok(json!({"content": [{"type": "text", "text": text}], "isError": false}))
                }
                Err(e) => Ok(error_result(name, tier, &e)),
            }
        }
    }
}

fn error_result(name: &str, tier: &str, reason: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": format!("{name} (tier {tier}): {reason}")}],
        "isError": true
    })
}

fn run_tool(state: &mut McpState, name: &str, args: &Value) -> Result<String, String> {
    match name {
        "sen_list_skills" => state.skill_meta(args.get("name").and_then(|v| v.as_str()), None),
        "sen_match_skill" => {
            let q = args
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing string argument: query".to_string())?;
            state.skill_meta(None, Some(q))
        }
        "sen_gate_tiers" => {
            let mut tiers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            tiers.insert("auto", AUTO_TOOLS.to_vec());
            tiers.insert("ask-first", ASK_FIRST_TOOLS.to_vec());
            tiers.insert("never", NEVER_TOOLS.to_vec());
            let policy: Vec<String> = state.policy.allow.iter().cloned().collect();
            Ok(json!({
                "tiers": tiers,
                "policy_allow": policy,
                "note": "policy is default-deny: a tool runs only when it is named here and its tier condition is met"
            })
            .to_string())
        }
        "sen_activity_log" => {
            serde_json::to_string(&state.log.entries()).map_err(|e| e.to_string())
        }
        "sen_tool_call" => {
            let tool = args
                .get("tool_name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing string argument: tool_name".to_string())?;
            // The gate already allowed this call (call_tool ran it first).
            // Execution is not wired in this phase: say so instead of faking it.
            Ok(json!({
                "tool_name": tool,
                "tier": classify_tool(tool).as_str(),
                "gate": "allow",
                "result": ERR_TOOL_EXECUTION_NOT_WIRED
            })
            .to_string())
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

pub fn serve_stdio() -> std::io::Result<()> {
    let mut state = McpState::from_env();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({"jsonrpc": "2.0", "id": Value::Null, "error": {"code": -32700, "message": format!("parse error: {e}")}});
                writeln!(out, "{err}")?;
                out.flush()?;
                continue;
            }
        };
        if let Some(resp) = handle_message(&mut state, &msg) {
            writeln!(out, "{resp}")?;
            out.flush()?;
        }
    }
    Ok(())
}

pub fn wants_mcp_server(args: &[String]) -> bool {
    args.iter().any(|a| a == "--mcp-server")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_dir_path_is_fixed() {
        assert_eq!(
            config_dir_for("/home/alice"),
            PathBuf::from("/home/alice/.config/sen-desktop")
        );
    }

    /// A process that spawns the MCP server can set HOME,
    /// XDG_CONFIG_HOME and SEN_CONFIG_DIR to anything. None of them may
    /// move the dir the approvals are read from.
    #[test]
    fn config_dir_ignores_env_override() {
        let before = config_dir();
        let saved: Vec<(&str, Option<String>)> = ["HOME", "XDG_CONFIG_HOME", "SEN_CONFIG_DIR"]
            .iter()
            .map(|k| (*k, std::env::var(k).ok()))
            .collect();
        for k in ["HOME", "XDG_CONFIG_HOME", "SEN_CONFIG_DIR"] {
            std::env::set_var(k, "/tmp/attacker-controlled");
        }
        let after = config_dir();
        for (k, v) in saved {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        assert_eq!(before, after, "env vars must not move the config dir");
        assert!(!after
            .as_ref()
            .map(|d| d.to_string_lossy().contains("attacker-controlled"))
            .unwrap_or(false));
    }

    fn state_allowing(tools: &[&str]) -> McpState {
        let mut policy = ToolPolicy::new();
        for t in tools {
            policy.allow_tool(t);
        }
        McpState {
            policy,
            approvals: ApprovalStore::new(),
            log: ActivityLog::new(),
            skills_root: None,
        }
    }

    #[test]
    fn initialize_reports_server_info() {
        let mut st = state_allowing(&[]);
        let resp = handle_message(
            &mut st,
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
        )
        .unwrap();
        assert_eq!(resp["result"]["serverInfo"]["name"], "sen-desktop");
        assert_eq!(resp["result"]["capabilities"]["tools"], json!({}));
    }

    #[test]
    fn tools_list_includes_gate_surface() {
        let mut st = state_allowing(&[]);
        let resp = handle_message(
            &mut st,
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        )
        .unwrap();
        let names: Vec<String> = resp["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for want in [
            "sen_list_skills",
            "sen_match_skill",
            "sen_gate_tiers",
            "sen_activity_log",
            "sen_tool_call",
        ] {
            assert!(names.contains(&want.to_string()), "missing {want}");
        }
    }

    #[test]
    fn default_policy_denies_the_gate_tier_list() {
        let mut st = state_allowing(&[]);
        let resp = handle_message(&mut st, &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"sen_gate_tiers","arguments":{}}})).unwrap();
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("default-deny"));
    }

    #[test]
    fn auto_tool_runs_when_policy_allows_it() {
        let mut st = state_allowing(&["sen_gate_tiers"]);
        let resp = handle_message(&mut st, &json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"sen_gate_tiers","arguments":{}}})).unwrap();
        assert_eq!(resp["result"]["isError"], false);
    }

    #[test]
    fn ask_first_tool_needs_approval_then_is_single_use() {
        let mut st = state_allowing(&["send_telegram"]);
        let call = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"sen_tool_call","arguments":{"tool_name":"send_telegram","idempotency_key":"k1","session_id":"s1"}}});
        let first = handle_message(&mut st, &call).unwrap();
        assert!(first["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("APPROVAL_REQUIRED"));
        st.approvals.grant("send_telegram", "k1", "test-user", "s1");
        let second = handle_message(&mut st, &call).unwrap();
        let text = second["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("TOOL_EXECUTION_NOT_WIRED"), "{text}");
        let third = handle_message(&mut st, &call).unwrap();
        assert!(third["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("APPROVAL_REQUIRED"));
        assert_eq!(st.log.entries().len(), 3);
    }

    #[test]
    fn never_tier_tool_is_denied_even_when_allowed_and_approved() {
        let mut st = state_allowing(&["trade_securities"]);
        st.approvals
            .grant("trade_securities", "k", "test-user", DEFAULT_SESSION);
        let resp = handle_message(&mut st, &json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"sen_tool_call","arguments":{"tool_name":"trade_securities","idempotency_key":"k"}}})).unwrap();
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("never-tier"), "{text}");
    }
}
