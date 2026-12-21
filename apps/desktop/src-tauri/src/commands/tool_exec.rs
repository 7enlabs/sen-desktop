// Wired tool execution, option A (read-only + drafts only).
// The approval gate in registry.rs decides whether a call may run;
// this module only runs tools the gate already allowed. Option A
// wires the auto tier except search_web (out of scope) and
// read_memory (served by sen_memory_read state, wired by caller
// context when available). Every other tool returns the typed
// TOOL_NOT_IMPLEMENTED error: gate permission is not execution.
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

use super::registry::{CommandError, ERR_INVALID_CONTRACT};

pub const ERR_TOOL_NOT_IMPLEMENTED: &str = "TOOL_NOT_IMPLEMENTED";
pub const ERR_TOOL_NOT_CONFIGURED: &str = "TOOL_NOT_CONFIGURED";
pub const ERR_TOOL_PATH_DENIED: &str = "TOOL_PATH_DENIED";
pub const MAX_ARGS_BYTES: usize = 64 * 1024;
pub const MAX_READ_BYTES: u64 = 1024 * 1024;
pub const MAX_SEARCH_RESULTS: usize = 200;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub tool: String,
    pub output: serde_json::Value,
}

/// Everything execution may touch. Built by the Registry per call so
/// this module holds no state of its own.
pub struct ToolContext {
    pub root: Option<PathBuf>,
    pub drafts_dir: Option<PathBuf>,
    pub session_ids: Vec<String>,
    pub memory: Option<serde_json::Value>,
}

pub fn args_hash(args: &serde_json::Value) -> String {
    let text = serde_json::to_string(args).unwrap_or_default();
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{:02x}", b)).collect()
}

fn err(code: &str, message: &str) -> CommandError {
    CommandError::new(code, message)
}

fn arg_str<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, CommandError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            err(
                ERR_INVALID_CONTRACT,
                &format!("args.{} must be a non-empty string, FAIL", key),
            )
        })
}

fn is_secret_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == ".env"
        || lower.starts_with(".env.")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.starts_with("id_rsa")
        || lower.starts_with("id_ed25519")
        || lower.contains("credentials")
        || lower.contains("secret")
}

/// Resolve a user-supplied relative path inside the configured root.
/// Absolute paths, traversal, symlinks escaping the root, and secret
/// file names are all refused before any read.
fn resolve_in_root(root: &Path, rel: &str) -> Result<PathBuf, CommandError> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(err(
            ERR_TOOL_PATH_DENIED,
            "path escapes the tool root, FAIL",
        ));
    }
    if rel_path
        .components()
        .any(|c| is_secret_name(&c.as_os_str().to_string_lossy()))
    {
        return Err(err(
            ERR_TOOL_PATH_DENIED,
            "secret file names are never readable, FAIL",
        ));
    }
    let canonical_root = root.canonicalize().map_err(|e| {
        err(
            ERR_TOOL_NOT_CONFIGURED,
            &format!("tool root is not readable: {}", e),
        )
    })?;
    let joined = canonical_root.join(rel_path);
    let canonical = joined.canonicalize().map_err(|e| {
        err(
            ERR_TOOL_PATH_DENIED,
            &format!("path is not readable: {}", e),
        )
    })?;
    if !canonical.starts_with(&canonical_root) {
        return Err(err(
            ERR_TOOL_PATH_DENIED,
            "path escapes the tool root, FAIL",
        ));
    }
    Ok(canonical)
}

fn require_root(ctx: &ToolContext) -> Result<&Path, CommandError> {
    ctx.root.as_deref().ok_or_else(|| {
        err(
            ERR_TOOL_NOT_CONFIGURED,
            "no tool root configured in Settings, FAIL",
        )
    })
}

fn read_file(
    ctx: &ToolContext,
    args: &serde_json::Value,
) -> Result<serde_json::Value, CommandError> {
    let path = resolve_in_root(require_root(ctx)?, arg_str(args, "path")?)?;
    let meta = std::fs::metadata(&path)
        .map_err(|e| err(ERR_TOOL_PATH_DENIED, &format!("cannot stat file: {}", e)))?;
    if !meta.is_file() {
        return Err(err(ERR_TOOL_PATH_DENIED, "path is not a file, FAIL"));
    }
    if meta.len() > MAX_READ_BYTES {
        return Err(err(
            ERR_TOOL_PATH_DENIED,
            "file exceeds the 1 MiB read limit, FAIL",
        ));
    }
    let content = std::fs::read_to_string(&path).map_err(|e| {
        err(
            ERR_TOOL_PATH_DENIED,
            &format!("cannot read file as text: {}", e),
        )
    })?;
    Ok(serde_json::json!({ "path": arg_str(args, "path")?, "content": content }))
}

fn list_files(
    ctx: &ToolContext,
    args: &serde_json::Value,
) -> Result<serde_json::Value, CommandError> {
    let rel = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let dir = if rel == "." {
        require_root(ctx)?.canonicalize().map_err(|e| {
            err(
                ERR_TOOL_NOT_CONFIGURED,
                &format!("tool root is not readable: {}", e),
            )
        })?
    } else {
        resolve_in_root(require_root(ctx)?, rel)?
    };
    let mut names: Vec<String> = Vec::new();
    let entries = std::fs::read_dir(&dir).map_err(|e| {
        err(
            ERR_TOOL_PATH_DENIED,
            &format!("cannot list directory: {}", e),
        )
    })?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !is_secret_name(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(serde_json::json!({ "path": rel, "entries": names }))
}

fn search_files(
    ctx: &ToolContext,
    args: &serde_json::Value,
) -> Result<serde_json::Value, CommandError> {
    let query = arg_str(args, "query")?.to_string();
    let root = require_root(ctx)?.canonicalize().map_err(|e| {
        err(
            ERR_TOOL_NOT_CONFIGURED,
            &format!("tool root is not readable: {}", e),
        )
    })?;
    let mut hits: Vec<serde_json::Value> = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        if hits.len() >= MAX_SEARCH_RESULTS {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if hits.len() >= MAX_SEARCH_RESULTS {
                break;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if is_secret_name(&name) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                // Never follow symlinked directories out of the root.
                if path
                    .canonicalize()
                    .map(|c| c.starts_with(&root))
                    .unwrap_or(false)
                {
                    stack.push(path);
                }
            } else if meta.is_file() && meta.len() <= MAX_READ_BYTES {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    for (idx, line) in text.lines().enumerate() {
                        if line.contains(&query) && hits.len() < MAX_SEARCH_RESULTS {
                            hits.push(serde_json::json!({
                                "path": path.strip_prefix(&root).unwrap_or(&path).to_string_lossy(),
                                "line": idx + 1,
                                "text": line.chars().take(300).collect::<String>(),
                            }));
                        }
                    }
                }
            }
        }
    }
    Ok(serde_json::json!({ "query": query, "hits": hits }))
}

fn draft(
    ctx: &ToolContext,
    tool: &str,
    args: &serde_json::Value,
) -> Result<serde_json::Value, CommandError> {
    let text = arg_str(args, "text")?;
    let dir = ctx.drafts_dir.as_ref().ok_or_else(|| {
        err(
            ERR_TOOL_NOT_CONFIGURED,
            "no drafts directory configured, FAIL",
        )
    })?;
    std::fs::create_dir_all(dir).map_err(|e| {
        err(
            ERR_TOOL_NOT_CONFIGURED,
            &format!("cannot create drafts dir: {}", e),
        )
    })?;
    let id = format!("{}-{}", tool, uuid::Uuid::new_v4());
    let path = dir.join(format!("{}.txt", id));
    std::fs::write(&path, text).map_err(|e| {
        err(
            ERR_TOOL_NOT_CONFIGURED,
            &format!("cannot store draft: {}", e),
        )
    })?;
    Ok(serde_json::json!({ "draftId": id, "sent": false }))
}

pub fn execute(
    tool_name: &str,
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> Result<ToolResult, CommandError> {
    let args_text = serde_json::to_string(args).unwrap_or_default();
    if args_text.len() > MAX_ARGS_BYTES {
        return Err(err(
            ERR_INVALID_CONTRACT,
            "tool args exceed the 64 KiB limit, FAIL",
        ));
    }
    if !args.is_object() && !args.is_null() {
        return Err(err(
            ERR_INVALID_CONTRACT,
            "tool args must be a JSON object, FAIL",
        ));
    }
    let empty = serde_json::json!({});
    let args = if args.is_null() { &empty } else { args };
    let output = match tool_name {
        "read_file" => read_file(ctx, args)?,
        "list_files" => list_files(ctx, args)?,
        "search_files" => search_files(ctx, args)?,
        "read_status" | "get_status" => serde_json::json!({
            "sessions": ctx.session_ids.len(),
            "toolRootConfigured": ctx.root.is_some(),
        }),
        "list_sessions" => serde_json::json!({ "sessions": ctx.session_ids }),
        "read_memory" => ctx.memory.clone().ok_or_else(|| {
            err(
                ERR_TOOL_NOT_CONFIGURED,
                "memory store is not configured, FAIL",
            )
        })?,
        "draft_message" | "draft_email" | "draft_post" | "draft_note" => {
            draft(ctx, tool_name, args)?
        }
        _ => {
            return Err(err(
                ERR_TOOL_NOT_IMPLEMENTED,
                "tool is not wired in option A; the gate allowed it but no executor ran",
            ))
        }
    };
    Ok(ToolResult {
        tool: tool_name.to_string(),
        output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_with_root(root: &Path) -> ToolContext {
        ToolContext {
            root: Some(root.to_path_buf()),
            drafts_dir: Some(root.join("drafts")),
            session_ids: vec!["s1".to_string()],
            memory: None,
        }
    }

    fn temp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sen-tool-exec-{}-{}", tag, uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_file_inside_root_succeeds() {
        let root = temp_root("read");
        std::fs::write(root.join("note.txt"), "hello sen").unwrap();
        let result = execute(
            "read_file",
            &serde_json::json!({"path": "note.txt"}),
            &ctx_with_root(&root),
        )
        .unwrap();
        assert_eq!(result.output["content"], "hello sen");
    }

    #[test]
    fn traversal_and_secret_names_are_refused() {
        let root = temp_root("deny");
        std::fs::write(root.join(".env"), "KEY=value").unwrap();
        let ctx = ctx_with_root(&root);
        assert_eq!(
            execute(
                "read_file",
                &serde_json::json!({"path": "../outside.txt"}),
                &ctx
            )
            .unwrap_err()
            .code,
            ERR_TOOL_PATH_DENIED
        );
        assert_eq!(
            execute("read_file", &serde_json::json!({"path": ".env"}), &ctx)
                .unwrap_err()
                .code,
            ERR_TOOL_PATH_DENIED
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escaping_root_is_refused() {
        let root = temp_root("link");
        let outside = temp_root("outside");
        std::fs::write(outside.join("secret.txt"), "nope").unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("link.txt")).unwrap();
        assert_eq!(
            execute(
                "read_file",
                &serde_json::json!({"path": "link.txt"}),
                &ctx_with_root(&root)
            )
            .unwrap_err()
            .code,
            ERR_TOOL_PATH_DENIED
        );
    }

    #[test]
    fn unwired_tool_returns_typed_not_implemented() {
        let root = temp_root("unwired");
        assert_eq!(
            execute(
                "send_message",
                &serde_json::json!({}),
                &ctx_with_root(&root)
            )
            .unwrap_err()
            .code,
            ERR_TOOL_NOT_IMPLEMENTED
        );
    }

    #[test]
    fn oversized_args_are_refused() {
        let root = temp_root("big");
        let big = "x".repeat(MAX_ARGS_BYTES + 1);
        assert_eq!(
            execute(
                "draft_note",
                &serde_json::json!({"text": big}),
                &ctx_with_root(&root)
            )
            .unwrap_err()
            .code,
            ERR_INVALID_CONTRACT
        );
    }

    #[test]
    fn draft_is_stored_and_never_sent() {
        let root = temp_root("draft");
        let result = execute(
            "draft_note",
            &serde_json::json!({"text": "hi"}),
            &ctx_with_root(&root),
        )
        .unwrap();
        assert_eq!(result.output["sent"], false);
        let id = result.output["draftId"].as_str().unwrap();
        assert!(root.join("drafts").join(format!("{}.txt", id)).exists());
    }
}
