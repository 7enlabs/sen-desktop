// Embedded zencore run path (embed plan step 3, zencore issue #659).
//
// Same contract as the subprocess bridge: one turn in, SenEvents out
// through `emit`, one TurnResult back. The default path is still the
// `zen` CLI subprocess; this module's runner is compiled only with
// the `embedded` Cargo feature and chosen only when the operator
// also sets SEN_DESKTOP_EMBEDDED=1. Both switches, never one: a
// build that happens to carry the feature must not change behavior,
// and the env var alone cannot conjure code that was not compiled.
//
// SenEvents and the session commands are unchanged (step 3 rule:
// same SenEvents, same session commands); AgentEvents from the core
// are translated into the existing SenEvent variants, and anything
// without a variant becomes SenEvent::Unknown, never dropped.
//
// Known step-3 limits, stated plainly: each embedded turn builds a
// fresh Agent, so conversation history does not carry across turns
// yet (session-store convergence is a later embed step), and
// non-read-only tools are denied because there is no approval
// prompter on this path yet. The API key is read from the
// environment per turn and goes to the backend only: never into an
// event, a log line, or argv.
#[cfg(not(feature = "embedded"))]
use std::time::Duration;

#[cfg(not(feature = "embedded"))]
use super::cli_spawn::{BridgeError, TurnResult};
#[cfg(not(feature = "embedded"))]
use super::stream_json::SenEvent;

/// Which engine runs a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunPath {
    /// Spawn the `zen` CLI as a subprocess (default).
    Subprocess,
    /// Run the zencore agent loop in-process (needs the `embedded`
    /// feature and `SEN_DESKTOP_EMBEDDED=1`).
    Embedded,
}

/// Pure chooser: the embedded path needs both the Cargo feature and
/// the env switch set to exactly `1`.
pub fn select_run_path(feature_enabled: bool, env_value: Option<&str>) -> RunPath {
    if feature_enabled && env_value == Some("1") {
        RunPath::Embedded
    } else {
        RunPath::Subprocess
    }
}

/// Path chosen for this process (feature + `SEN_DESKTOP_EMBEDDED`).
pub fn current_run_path() -> RunPath {
    let env = std::env::var("SEN_DESKTOP_EMBEDDED").ok();
    select_run_path(cfg!(feature = "embedded"), env.as_deref())
}

/// Run one turn on the embedded path. Without the feature this is
/// unreachable through `current_run_path`; it still fails typed
/// rather than pretending, so a wiring mistake is loud.
#[cfg(not(feature = "embedded"))]
pub fn run_embedded_turn(
    _session_id: &str,
    _model: &str,
    _base_url: Option<&str>,
    _kind: &str,
    _text: &str,
    _timeout: Duration,
    _emit: &mut dyn FnMut(SenEvent),
) -> Result<TurnResult, BridgeError> {
    Err(BridgeError::new(
        ERR_EMBEDDED_NOT_COMPILED,
        "embedded path selected but this build has no `embedded` feature, FAIL",
    ))
}

/// The embedded path was selected in a build without the feature.
pub const ERR_EMBEDDED_NOT_COMPILED: &str = "EMBEDDED_NOT_COMPILED";
/// The embedded turn panicked; the panic is caught at the seam so
/// the app process survives (embed plan condition: catch panics at
/// the seam boundary, with a test locking it).
pub const ERR_EMBEDDED_PANIC: &str = "EMBEDDED_PANIC";
/// The embedded turn produced no result (backend error or timeout).
pub const ERR_EMBEDDED_TURN_FAILED: &str = "EMBEDDED_TURN_FAILED";

#[cfg(feature = "embedded")]
pub use embedded::run_embedded_turn;

#[cfg(feature = "embedded")]
mod embedded {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use serde_json::Value;
    use zen_agent::{Agent, AgentConfig};
    use zen_core::{
        AgentEvent, EventSink, LlmBackend, NoHooks, PermissionChecker, PermissionDecision,
        ToolContext, ToolRegistry,
    };

    use super::super::cli_spawn::{BridgeError, TurnResult};
    use super::super::stream_json::{SenEvent, TurnUsage};
    use super::{ERR_EMBEDDED_PANIC, ERR_EMBEDDED_TURN_FAILED};

    /// Total time the HTTP backend may spend retrying one model call.
    const MAX_TOTAL_WAIT_MS: u64 = 120_000;

    /// Translate one core event into the existing SenEvent shape.
    /// `AgentEvent` is `#[non_exhaustive]`: an event this table does
    /// not know becomes `Unknown`, the same rule the stream-json
    /// path applies to unknown records.
    pub fn translate_event(session_id: &str, ev: &AgentEvent) -> SenEvent {
        let sid = session_id.to_string();
        match ev {
            AgentEvent::Assistant { message, .. } => {
                let text = message
                    .content
                    .as_ref()
                    .map(|c| c.text())
                    .unwrap_or_default();
                let tool_calls = message.tool_calls.as_ref().map(|calls| {
                    Value::Array(
                        calls
                            .iter()
                            .map(|tc| {
                                serde_json::json!({
                                    "id": tc.id,
                                    "name": tc.function.name,
                                    "arguments": tc.function.arguments,
                                })
                            })
                            .collect(),
                    )
                });
                SenEvent::Message {
                    session_id: sid,
                    text,
                    tool_calls,
                }
            }
            AgentEvent::ToolResult {
                tool_use_id,
                content,
                is_error,
                ..
            } => SenEvent::ToolResult {
                session_id: sid,
                tool_use_id: tool_use_id.clone(),
                content: Value::String(content.clone()),
                is_error: *is_error,
            },
            AgentEvent::TextDelta { text } => SenEvent::MessageUpdate {
                session_id: sid,
                delta: text.clone(),
            },
            AgentEvent::ToolProgress { .. } => SenEvent::System {
                session_id: sid,
                subtype: "tool_progress".to_string(),
            },
            AgentEvent::ApiRetry { .. } => SenEvent::System {
                session_id: sid,
                subtype: "api_retry".to_string(),
            },
            AgentEvent::CompactBoundary { .. } => SenEvent::System {
                session_id: sid,
                subtype: "compact_boundary".to_string(),
            },
            AgentEvent::Pruned { .. } => SenEvent::System {
                session_id: sid,
                subtype: "prune".to_string(),
            },
            AgentEvent::PermissionDenied(_) => SenEvent::System {
                session_id: sid,
                subtype: "permission_denied".to_string(),
            },
            AgentEvent::SystemMessage { event, .. } => SenEvent::System {
                session_id: sid,
                subtype: event.clone(),
            },
            #[allow(unreachable_patterns)]
            _ => SenEvent::Unknown {
                session_id: sid,
                record_type: "agent_event".to_string(),
                subtype: None,
            },
        }
    }

    /// EventSink that queues translated events; the blocking runner
    /// drains the queue into `emit` after the turn. (Live streaming
    /// needs the emit callback to cross threads; step 3 keeps the
    /// seam synchronous and honest about it.)
    struct QueueSink {
        session_id: String,
        queue: Arc<Mutex<Vec<SenEvent>>>,
    }

    impl EventSink for QueueSink {
        fn emit(&self, ev: AgentEvent) {
            if let Ok(mut q) = self.queue.lock() {
                q.push(translate_event(&self.session_id, &ev));
            }
        }
    }

    /// Interim permission policy, same as zen-desktop step 2:
    /// read-only tools run; anything else is denied because there
    /// is no approval prompter on this path yet.
    struct SenPermissions;

    impl PermissionChecker for SenPermissions {
        fn check(
            &self,
            tool_name: &str,
            _input: &Value,
            read_only: bool,
            _ctx: &ToolContext,
        ) -> PermissionDecision {
            if read_only {
                PermissionDecision::Allow
            } else {
                PermissionDecision::Deny(format!(
                    "tool {tool_name} needs approval; not available on the embedded path yet"
                ))
            }
        }
    }

    fn default_registry() -> ToolRegistry {
        let mut registry = ToolRegistry::new();
        for t in zen_tools::builtin_tools() {
            registry.register(t);
        }
        for t in zen_tools::job_tools() {
            registry.register(t);
        }
        registry
    }

    /// One embedded turn with an injected backend (tests script it;
    /// production builds it with `zen_agent::make_backend`).
    pub fn run_embedded_turn_with(
        session_id: &str,
        model: &str,
        kind: &str,
        text: &str,
        timeout: Duration,
        backend: Arc<dyn LlmBackend>,
        emit: &mut dyn FnMut(SenEvent),
    ) -> Result<TurnResult, BridgeError> {
        run_embedded_turn_queued(
            session_id,
            model,
            kind,
            text,
            timeout,
            backend,
            Arc::new(Mutex::new(Vec::new())),
            emit,
        )
    }

    fn run_embedded_turn_queued(
        session_id: &str,
        model: &str,
        kind: &str,
        text: &str,
        timeout: Duration,
        backend: Arc<dyn LlmBackend>,
        queue: Arc<Mutex<Vec<SenEvent>>>,
        emit: &mut dyn FnMut(SenEvent),
    ) -> Result<TurnResult, BridgeError> {
        let started = Instant::now();
        let sink: Arc<dyn EventSink> = Arc::new(QueueSink {
            session_id: session_id.to_string(),
            queue: queue.clone(),
        });
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let config = AgentConfig {
            model: model.to_string(),
            ..AgentConfig::default()
        };
        let mut agent = Agent::new(
            backend,
            default_registry(),
            Arc::new(SenPermissions),
            None,
            Arc::new(NoHooks),
            sink,
            ToolContext::new(cwd, session_id.to_string()),
            config,
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| {
                BridgeError::new(
                    ERR_EMBEDDED_TURN_FAILED,
                    &format!("embedded runtime failed to start: {e}"),
                )
            })?;
        // Panic boundary: a panic inside the core must not take the
        // app down with it.
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            runtime.block_on(async { tokio::time::timeout(timeout, agent.run_turn(text)).await })
        }));
        // Drain whatever events arrived, even on failure: the
        // frontend saw the subprocess path emit partial events too.
        if let Ok(mut q) = queue.lock() {
            for ev in q.drain(..) {
                emit(ev);
            }
        }
        let run = match outcome {
            Err(_) => {
                return Err(BridgeError::new(
                    ERR_EMBEDDED_PANIC,
                    "embedded turn panicked; caught at the seam, FAIL",
                ))
            }
            Ok(Err(_elapsed)) => {
                return Err(BridgeError::new(
                    ERR_EMBEDDED_TURN_FAILED,
                    "embedded turn timed out, FAIL",
                ))
            }
            Ok(Ok(run)) => run,
        };
        let duration_ms = started.elapsed().as_millis() as u64;
        let result = TurnResult {
            kind: kind.to_string(),
            session_id: session_id.to_string(),
            model: model.to_string(),
            subtype: run.subtype.clone(),
            is_error: run.is_error,
            text: run.result.clone(),
            num_turns: run.num_turns as u64,
            usage: TurnUsage {
                input_tokens: run.usage.input_tokens,
                output_tokens: run.usage.output_tokens,
                cache_read_input_tokens: run.usage.cache_read_input_tokens,
            },
            duration_ms,
            exit_code: Some(if run.is_error { 1 } else { 0 }),
            exit_code_label: "embedded".to_string(),
            records_seen: 0,
            unknown_records: 0,
            version_mismatches: 0,
        };
        emit(result.result_event());
        Ok(result)
    }

    pub fn run_embedded_turn(
        session_id: &str,
        model: &str,
        base_url: Option<&str>,
        kind: &str,
        text: &str,
        timeout: Duration,
        emit: &mut dyn FnMut(SenEvent),
    ) -> Result<TurnResult, BridgeError> {
        let queue: Arc<Mutex<Vec<SenEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let sink: Arc<dyn EventSink> = Arc::new(QueueSink {
            session_id: session_id.to_string(),
            queue: queue.clone(),
        });
        let api_key = std::env::var("ZEN_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .or_else(|| {
                std::env::var("OPENAI_API_KEY")
                    .ok()
                    .filter(|k| !k.trim().is_empty())
            });
        let backend = zen_agent::make_backend(
            base_url.unwrap_or("https://api.openai.com/v1").to_string(),
            api_key,
            sink,
            MAX_TOTAL_WAIT_MS,
        );
        // One queue for backend and agent events alike: ApiRetry
        // comes from the backend sink, the rest from the agent
        // sink, and both must reach `emit` (ZC Developer review
        // 22/12/2026).
        run_embedded_turn_queued(session_id, model, kind, text, timeout, backend, queue, emit)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::collections::VecDeque;
        use zen_core::{ChatMessage, ChatRequest, ChatResponse, Usage};

        struct Scripted {
            replies: Mutex<VecDeque<ChatResponse>>,
        }

        #[async_trait::async_trait]
        impl LlmBackend for Scripted {
            async fn chat(&self, _req: ChatRequest) -> anyhow::Result<ChatResponse> {
                self.replies
                    .lock()
                    .unwrap()
                    .pop_front()
                    .ok_or_else(|| anyhow::anyhow!("scripted: no replies left"))
            }
        }

        fn text_reply(t: &str) -> ChatResponse {
            ChatResponse {
                message: ChatMessage::assistant(Some(t.to_string()), None),
                usage: Usage::default(),
                finish_reason: None,
            }
        }

        #[test]
        fn scripted_turn_emits_message_then_result() {
            let backend: Arc<dyn LlmBackend> = Arc::new(Scripted {
                replies: Mutex::new(VecDeque::from(vec![text_reply("hello from core")])),
            });
            let mut events: Vec<SenEvent> = Vec::new();
            let turn = run_embedded_turn_with(
                "s1",
                "test-model",
                "steer",
                "hi",
                Duration::from_secs(10),
                backend,
                &mut |ev| events.push(ev),
            )
            .unwrap();
            assert!(!turn.is_error);
            assert_eq!(turn.text, "hello from core");
            assert!(matches!(events.last(), Some(SenEvent::Result { .. })));
        }

        struct Panicking;

        #[async_trait::async_trait]
        impl LlmBackend for Panicking {
            async fn chat(&self, _req: ChatRequest) -> anyhow::Result<ChatResponse> {
                panic!("scripted panic at the seam");
            }
        }

        #[test]
        fn panic_is_caught_at_the_seam() {
            let backend: Arc<dyn LlmBackend> = Arc::new(Panicking);
            let err = run_embedded_turn_with(
                "s1",
                "test-model",
                "steer",
                "hi",
                Duration::from_secs(10),
                backend,
                &mut |_| {},
            )
            .unwrap_err();
            assert_eq!(err.code, ERR_EMBEDDED_PANIC);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_subprocess() {
        assert_eq!(select_run_path(false, None), RunPath::Subprocess);
        assert_eq!(select_run_path(false, Some("1")), RunPath::Subprocess);
        assert_eq!(select_run_path(true, None), RunPath::Subprocess);
        assert_eq!(select_run_path(true, Some("0")), RunPath::Subprocess);
        assert_eq!(select_run_path(true, Some("true")), RunPath::Subprocess);
    }

    #[test]
    fn both_switches_pick_embedded() {
        assert_eq!(select_run_path(true, Some("1")), RunPath::Embedded);
    }
}
