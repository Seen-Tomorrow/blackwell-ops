//! Standalone zero-Tauri headless CLI host for `bw-agent` (`bw-cli`).
//!
//! Proves B2B standalone extraction from day 1 and powers 2-second headless
//! single-agent & multi-engine swarm benchmarking directly against live
//! `llama-server` ports without touching or restarting `blackwell-ops`.
//!
//! Example:
//!   bw-cli --brain http://127.0.0.1:8080 --worker http://127.0.0.1:8081 \
//!          --workspace C:\path\to\repo --policy ask --approve auto-allow \
//!          --prompt "Inspect Cargo.toml and summarize crates" \
//!          --metrics-out tmp/bench.json --verify-audit

use bw_agent::events::{AgentEvent, EventEnvelope, EventSink};
use bw_agent::llm::llama::LlamaServerClient;
use bw_agent::llm::ModelClient;
use bw_agent::policy::audit::{verify_audit_chain, AuditLog};
use bw_agent::policy::{
    ApprovalGate, AutoAllowGate, AutoDenyGate, PolicyMode, SecurityPolicy, ToolPackPolicy,
    WorkspacePolicy,
};
use bw_agent::runtime::prompt::{build_system_prompt, PromptContext};
use bw_agent::runtime::{
    AgentRuntime, BenchmarkCollector, CheckpointManager, FileLockMap, RunTurnConfig, SessionStore,
};
use bw_agent::swarm::coordinator::default_llama_client_factory;
use bw_agent::swarm::{SeatSpec, SlotLeasePool, SwarmCoordinator, SwarmMode};
use bw_agent::tools::cache::{FileReadCache, ReadTracker};
use bw_agent::tools::ToolRegistry;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct CliArgs {
    brain_url: String,
    worker_urls: Vec<String>,
    workspace: PathBuf,
    policy_mode: PolicyMode,
    swarm_mode: SwarmMode,
    auto_approve: bool,
    reasoning_effort: Option<String>,
    prompt: String,
    data_dir: Option<PathBuf>,
    metrics_out: Option<PathBuf>,
    verify_audit: bool,
    quiet: bool,
    disable_swarm: bool,
    max_steps: u32,
}

fn parse_args() -> Result<CliArgs, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        return Err(usage());
    }

    let mut brain_url = String::new();
    let mut worker_urls = Vec::new();
    let mut workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut policy_mode = PolicyMode::Ask;
    let mut swarm_mode = SwarmMode::Tiered;
    let mut auto_approve = false;
    let mut reasoning_effort = None;
    let mut prompt = String::new();
    let mut prompt_file: Option<PathBuf> = None;
    let mut data_dir = None;
    let mut metrics_out = None;
    let mut verify_audit = false;
    let mut quiet = false;
    let mut disable_swarm = false;
    let mut max_steps = 32u32;

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: usize, name: &str| -> Result<String, String> {
            args.get(idx + 1)
                .cloned()
                .ok_or_else(|| format!("Missing value for {name}"))
        };
        match flag {
            "--brain" | "--engine" | "--engine-url" => {
                brain_url = next_val(i, flag)?;
                i += 2;
            }
            "--worker" => {
                worker_urls.push(next_val(i, flag)?);
                i += 2;
            }
            "--workspace" | "--cwd" => {
                workspace = PathBuf::from(next_val(i, flag)?);
                i += 2;
            }
            "--policy" => {
                policy_mode = PolicyMode::parse(&next_val(i, flag)?);
                i += 2;
            }
            "--swarm-mode" => {
                swarm_mode = SwarmMode::parse(&next_val(i, flag)?);
                i += 2;
            }
            "--approve" => {
                let v = next_val(i, flag)?.to_ascii_lowercase();
                auto_approve = matches!(v.as_str(), "auto-allow" | "allow" | "yes" | "true");
                i += 2;
            }
            "--reasoning" => {
                reasoning_effort = Some(next_val(i, flag)?);
                i += 2;
            }
            "--prompt" => {
                prompt = next_val(i, flag)?;
                i += 2;
            }
            "--prompt-file" => {
                prompt_file = Some(PathBuf::from(next_val(i, flag)?));
                i += 2;
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_val(i, flag)?));
                i += 2;
            }
            "--metrics-out" => {
                metrics_out = Some(PathBuf::from(next_val(i, flag)?));
                i += 2;
            }
            "--max-steps" => {
                max_steps = next_val(i, flag)?
                    .parse::<u32>()
                    .map_err(|_| "Invalid --max-steps integer".to_string())?;
                i += 2;
            }
            "--verify-audit" => {
                verify_audit = true;
                i += 1;
            }
            "--quiet" => {
                quiet = true;
                i += 1;
            }
            "--no-swarm" => {
                disable_swarm = true;
                i += 1;
            }
            other => return Err(format!("Unknown argument: {other}\n\n{}", usage())),
        }
    }

    if let Some(pf) = prompt_file {
        prompt = std::fs::read_to_string(&pf)
            .map_err(|e| format!("Cannot read --prompt-file {}: {e}", pf.display()))?;
    }
    if brain_url.trim().is_empty() {
        return Err(format!("--brain <url> is required\n\n{}", usage()));
    }
    if prompt.trim().is_empty() {
        return Err(format!("--prompt or --prompt-file is required\n\n{}", usage()));
    }

    Ok(CliArgs {
        brain_url,
        worker_urls,
        workspace,
        policy_mode,
        swarm_mode,
        auto_approve,
        reasoning_effort,
        prompt,
        data_dir,
        metrics_out,
        verify_audit,
        quiet,
        disable_swarm,
        max_steps,
    })
}

fn usage() -> String {
    "bw-cli — Standalone Windows-Native Local LLM Agent Runtime (zero Tauri)\n\
     Usage:\n\
       bw-cli --brain http://127.0.0.1:8080 [--worker http://127.0.0.1:8081 ...]\n\
              --workspace <DIR> --prompt <TEXT> | --prompt-file <FILE>\n\
              [--policy readonly|ask|block|allow] [--approve auto-allow|auto-deny]\n\
              [--swarm-mode worker_pool|tiered|brain_first] [--no-swarm]\n\
              [--reasoning low|medium|high] [--max-steps 32]\n\
              [--data-dir <DIR>] [--metrics-out <FILE.json>] [--verify-audit] [--quiet]"
        .to_string()
}

fn parse_port_from_url(url: &str) -> Result<u16, String> {
    let stripped = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
        .unwrap_or(url.trim());
    let host_port = stripped.split('/').next().unwrap_or("");
    let port_str = host_port
        .rsplit_once(':')
        .map(|(_, p)| p)
        .ok_or_else(|| format!("URL must include explicit port: {url}"))?;
    port_str
        .parse::<u16>()
        .map_err(|_| format!("Invalid port in URL: {url}"))
}

async fn probe_seat(
    url: &str,
    seat_id: String,
    alias: String,
    role: &str,
) -> Result<(LlamaServerClient, SeatSpec), String> {
    let port = parse_port_from_url(url)?;
    let client = LlamaServerClient::probe_and_connect(url, false)
        .await
        .map_err(|e| format!("Failed connecting to {alias} ({url}): {e}"))?;
    let slots = client.probe_slots().await.unwrap_or_default();
    let parallel = slots.len().max(1);
    let props = client.probe_props().await.ok();
    let model_name = props
        .as_ref()
        .and_then(|p| p.model_alias.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| alias.clone());
    let caps = client.capabilities();

    let spec = SeatSpec {
        seat_id,
        alias,
        role: role.to_string(),
        port,
        model_name,
        parallel,
        slot_ctx: caps.max_ctx,
        reasoning_levels: caps.reasoning_levels,
        vision: caps.vision,
        video: caps.video,
        audio: caps.audio,
    };
    Ok((client, spec))
}

#[tokio::main]
async fn main() {
    let cli = match parse_args() {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };

    if let Err(e) = run_cli(cli).await {
        eprintln!("[bw-cli] ERROR: {e}");
        std::process::exit(1);
    }
}

async fn run_cli(cli: CliArgs) -> Result<(), String> {
    let (brain_client, brain_spec) =
        probe_seat(&cli.brain_url, "seat:0".into(), "BRAIN".into(), "brain").await?;
    let mut seats = vec![brain_spec.clone()];

    for (idx, w_url) in cli.worker_urls.iter().enumerate() {
        let (_, w_spec) = probe_seat(
            w_url,
            format!("seat:{}", idx + 1),
            format!("WORKER-{}", idx + 1),
            "worker",
        )
        .await?;
        seats.push(w_spec);
    }

    let data_dir = cli.data_dir.unwrap_or_else(|| {
        std::env::temp_dir().join(format!("bw-cli-run-{}", std::process::id()))
    });
    let guard_path = data_dir.join("native-harness-guard.json");
    let audit_path = data_dir.join("audit.jsonl");
    let sessions_dir = data_dir.join("sessions");

    let ws = WorkspacePolicy::single_root(&cli.workspace)
        .with_protected_path(audit_path.clone())
        .with_protected_path(guard_path.clone());
    let policy = Arc::new(SecurityPolicy::new(ws, Some(guard_path)));
    policy.set_mode(cli.policy_mode);
    if cli.disable_swarm {
        let mut packs = ToolPackPolicy::default();
        packs.swarm = false;
        policy.set_packs(packs);
    }

    let audit = Arc::new(AuditLog::open(&audit_path)?);
    let store = SessionStore::new(&sessions_dir)?;
    let read_cache = Arc::new(FileReadCache::new());
    let base_registry = Arc::new(ToolRegistry::with_standard_tools());
    let approval_gate: Arc<dyn ApprovalGate> = if cli.auto_approve {
        Arc::new(AutoAllowGate)
    } else {
        Arc::new(AutoDenyGate)
    };

    let session_id = format!("cli-{}", chrono::Utc::now().timestamp_millis());
    let collector = BenchmarkCollector::new(&session_id);
    let quiet = cli.quiet;
    let printer: EventSink = Arc::new(move |env: EventEnvelope| {
        if quiet {
            return;
        }
        match &env.event {
            AgentEvent::ToolExecutionStarted {
                tool_name, summary, ..
            } => {
                eprintln!("[{}] -> {} {}", env.agent_id, tool_name, summary);
            }
            AgentEvent::ToolExecutionFinished {
                tool_name,
                ok,
                duration_ms,
                guard_action,
                ..
            } => {
                let tag = guard_action
                    .as_deref()
                    .unwrap_or(if *ok { "ok" } else { "err" });
                eprintln!("[{}] <- {} ({tag}, {duration_ms}ms)", env.agent_id, tool_name);
            }
            AgentEvent::SubagentSpawned {
                name,
                role,
                seat_alias,
                slot_id,
                ..
            } => {
                eprintln!(
                    "[swarm] spawned {name} ({role}) on {seat_alias} S{}",
                    slot_id.unwrap_or(-1)
                );
            }
            AgentEvent::SubagentCompleted {
                name,
                status,
                elapsed_ms,
                ..
            } => {
                eprintln!("[swarm] finished {name} ({status}, {elapsed_ms}ms)");
            }
            AgentEvent::PlanUpdated { steps, .. } => {
                let done = steps
                    .iter()
                    .filter(|s| s.status == bw_agent::events::PlanStepStatus::Completed)
                    .count();
                eprintln!("[plan] {done}/{} completed", steps.len());
            }
            AgentEvent::TurnMetrics { metrics, .. } if env.agent_id == "root" => {
                eprintln!(
                    "[metrics] step={} kv={:.0}% prompt={} cached={} gen={} tps={:.1}",
                    metrics.turn_index,
                    metrics.cache_hit_pct,
                    metrics.prompt_tokens,
                    metrics.cached_tokens,
                    metrics.completion_tokens,
                    metrics.decode_tps.unwrap_or(0.0)
                );
            }
            _ => {}
        }
    });
    let event_sink = collector.wrap_sink(printer);

    let pool = Arc::new(SlotLeasePool::new(seats, cli.swarm_mode));
    let cap = pool.capacity_snapshot();
    let cancel = CancellationToken::new();
    let brave_key = std::env::var("BRAVE_SEARCH_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let checkpoints = Arc::new(CheckpointManager::new(&cli.workspace));
    let shared_file_locks: FileLockMap = Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new()));

    let coordinator = Arc::new(SwarmCoordinator::new(
        session_id.clone(),
        cli.workspace.clone(),
        pool,
        default_llama_client_factory(),
        base_registry.clone(),
        policy.clone(),
        approval_gate.clone(),
        Some(audit.clone()),
        read_cache.clone(),
        Some(store.clone()),
        None,
        brave_key.clone(),
        cli.reasoning_effort.clone(),
        Some(checkpoints.clone()),
        shared_file_locks.clone(),
        event_sink.clone(),
        cancel.clone(),
    ));

    let root_registry = Arc::new(
        base_registry
            .with_swarm_tools(coordinator.clone())
            .with_plan_tool(),
    );
    let runtime = AgentRuntime {
        registry: root_registry,
        policy: policy.clone(),
        approval_gate,
        audit_log: Some(audit),
        read_cache,
        read_tracker: Arc::new(ReadTracker::new()),
        session_store: Some(store.clone()),
        bundled_bin_dir: None,
        brave_api_key: brave_key,
        elevated_executor: None,
        checkpoints: Some(checkpoints),
        steer_queue: None,
        shared_file_locks: Some(shared_file_locks),
        event_sink,
    };

    let sys_prompt = build_system_prompt(&PromptContext {
        workspace_root: &cli.workspace,
        seat_alias: &brain_spec.alias,
        slot_ctx: brain_spec.slot_ctx,
        read_only: cli.policy_mode == PolicyMode::ReadOnly,
        swarm_capacity: if cli.disable_swarm { None } else { Some(cap) },
    });

    let mut session = store.create(
        session_id.clone(),
        "CLI Run".into(),
        cli.workspace.display().to_string(),
        brain_spec.seat_id.clone(),
        sys_prompt,
        brain_spec.slot_ctx,
    )?;

    let outcome = runtime
        .run_turn(
            &brain_client,
            &mut session,
            "root",
            "turn-cli-1".into(),
            cli.prompt,
            RunTurnConfig {
                model_name: brain_spec.model_name,
                seat_id: brain_spec.seat_id,
                id_slot: Some(0),
                reasoning_effort: cli.reasoning_effort,
                max_steps: cli.max_steps,
                ..Default::default()
            },
            cancel,
        )
        .await?;
    coordinator.cancel_all();

    let audit_res = if cli.verify_audit {
        Some(verify_audit_chain(&audit_path))
    } else {
        None
    };
    let summary = collector.snapshot(audit_res.clone());

    if let Some(ref out_path) = cli.metrics_out {
        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(&summary)
            .map_err(|e| format!("Failed serializing metrics: {e}"))?;
        std::fs::write(out_path, format!("{json}\n"))
            .map_err(|e| format!("Failed writing {}: {e}", out_path.display()))?;
    }

    if !cli.quiet {
        println!("{}", outcome.final_text);
        eprintln!(
            "\n[bw-cli] DONE: {}ms | steps={} | tools={}/{} ok ({:.0}%) | subagents={}/{} | kv={:.0}%",
            summary.wall_clock_ms,
            summary.root_steps,
            summary.tool_calls_ok,
            summary.tool_calls_total,
            summary.tool_first_try_success_pct,
            summary.subagent_completed,
            summary.subagent_count,
            summary.avg_cache_hit_pct
        );
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).unwrap_or_default()
        );
    }

    if let Some(Err(audit_err)) = audit_res {
        return Err(format!("Audit chain verification FAILED: {audit_err}"));
    }
    Ok(())
}
