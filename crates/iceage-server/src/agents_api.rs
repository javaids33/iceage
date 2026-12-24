//! HTTP API for the experimental agents (see `iceage_ops::agents`). Locked until an admin picks a
//! model provider and gives a key; `ICEAGE_AGENTS=off` forbids them outright.

use std::collections::BTreeMap;
use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use iceage_cicd::alerts::{AlertCategory, AlertSeverity, NewAlert};
use iceage_cicd::input_pins;
use iceage_cicd::pr::{open_pr, CicdContext, OpenPrRequest};
use iceage_core::bundle::Bundle;
use iceage_core::keyring::sign_bundle;
use iceage_core::rbac::Role;
use iceage_core::security::redact_secrets;
use iceage_core::IceAgeError;
use iceage_ops::agents::{
    self, aliases_reading, coordinate_input, direct_dependents, explain_input, extract_json,
    impact_floor, input_sha256, load_skills, parse_coordination, rewrite_sql_bundle,
    skill_dirs_from_env, skill_for, validate_explanation, AgentConfig, AgentConfigUpdate,
    DependentFacts, Impact, Skill, CONFIG_KEY, JOB_COORDINATE, JOB_EXPLAIN,
};
use iceage_storage::agent_store::AgentRunRecord;
use iceage_storage::iceberg::find_code;

use crate::auth::{record_audit, AuthenticatedUser};
use crate::error::ApiResult;
use crate::state::AppState;

/// Author of the fix PRs the coordinator opens. Not a token: it can never approve or merge.
pub const COORDINATOR_AUTHOR: &str = "agent:coordinate-downstream";

const LOCKED: &str = "Agents are experimental and locked. An admin unlocks them under Settings > \
    Agents by choosing a model provider and giving IceAge an API key for it.";

fn skills() -> Vec<Skill> {
    load_skills(&skill_dirs_from_env())
}

fn stored_config(state: &AppState) -> ApiResult<Option<AgentConfig>> {
    Ok(state
        .db
        .get_kv(CONFIG_KEY)?
        .and_then(|v| serde_json::from_value(v).ok()))
}

/// The configuration and key to use, or why agents cannot run now.
fn ready(state: &AppState) -> ApiResult<(AgentConfig, Option<String>)> {
    if agents::agents_forbidden() {
        return Err(IceAgeError::Conflict(
            "agents are turned off on this server (ICEAGE_AGENTS=off)".into(),
        )
        .into());
    }
    let cfg = stored_config(state)?
        .filter(|c| c.enabled)
        .ok_or_else(|| IceAgeError::Conflict(LOCKED.into()))?;
    let key = cfg.resolve_key()?;
    if cfg.daily_token_limit > 0 {
        let used = state.db.agent_tokens_today()?;
        if used >= cfg.daily_token_limit {
            return Err(IceAgeError::Conflict(format!(
                "the agents' daily token limit is used up ({used} of {}); it resets at midnight UTC",
                cfg.daily_token_limit
            ))
            .into());
        }
    }
    Ok((cfg, key))
}

#[allow(clippy::too_many_arguments)]
fn record_run(
    state: &AppState,
    cfg: &AgentConfig,
    skill: &Skill,
    job: &str,
    subject: (&str, &str),
    sha: &str,
    started: Instant,
    tokens: (i64, i64),
    output: Value,
    error: Option<String>,
    by: &str,
) -> ApiResult<AgentRunRecord> {
    let run = new_run(
        cfg, skill, job, subject, sha, started, tokens, output, error, by,
    );
    // An unrecorded run's tokens would escape the daily limit: fail the request instead.
    state
        .db
        .insert_agent_run(&run)
        .map_err(|e| IceAgeError::Storage(format!("the model call was not recorded: {e}")))?;
    Ok(run)
}

#[allow(clippy::too_many_arguments)]
fn new_run(
    cfg: &AgentConfig,
    skill: &Skill,
    job: &str,
    subject: (&str, &str),
    sha: &str,
    started: Instant,
    tokens: (i64, i64),
    output: Value,
    error: Option<String>,
    by: &str,
) -> AgentRunRecord {
    AgentRunRecord {
        id: uuid::Uuid::new_v4().to_string(),
        job: job.to_string(),
        skill_id: skill.manifest.id.clone(),
        skill_version: skill.manifest.version.clone(),
        subject_kind: subject.0.to_string(),
        subject_id: subject.1.to_string(),
        provider: cfg.provider.clone(),
        model: cfg.model.clone(),
        status: if error.is_none() { "ok" } else { "error" }.into(),
        input_tokens: tokens.0,
        output_tokens: tokens.1,
        duration_ms: started.elapsed().as_millis() as i64,
        input_sha256: sha.to_string(),
        output_json: output,
        error,
        created_by: by.to_string(),
        created_at: Utc::now().to_rfc3339(),
    }
}

/// One model call, made while holding the server's single call slot and only if its largest
/// possible cost fits in what is left of the daily token limit. Keep the returned guard until the
/// run is recorded, so two calls that each fit cannot together overrun the limit.
async fn call_model(
    state: &AppState,
    cfg: &AgentConfig,
    key: Option<&str>,
    system: &str,
    user: &str,
) -> ApiResult<(
    tokio::sync::MutexGuard<'static, ()>,
    iceage_core::Result<agents::LlmReply>,
    (i64, i64),
)> {
    let slot = agents::call_slot().await;
    if cfg.daily_token_limit > 0 {
        let used = state.db.agent_tokens_today()?;
        let need = agents::call_reservation(cfg, system, user);
        if used + need > cfg.daily_token_limit {
            return Err(IceAgeError::Conflict(format!(
                "this call could use up to {need} tokens and {used} of the agents' daily limit of {} \
                 are used; it resets at midnight UTC",
                cfg.daily_token_limit
            ))
            .into());
        }
    }
    let (reply, tokens) = agents::complete_counted(cfg, key, system, user).await;
    Ok((slot, reply, tokens))
}

/// A run recorded as `running` that this request has not finished yet. If the request ends early
/// (an error returned with `?`, or the client disconnecting, which drops the handler), the run is
/// recorded as an error instead of staying `running`. Its tokens were counted when it was inserted.
struct UnfinishedRun {
    state: AppState,
    run: AgentRunRecord,
    started: Instant,
    armed: bool,
}

impl Drop for UnfinishedRun {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.run.status = "error".into();
        self.run.duration_ms = self.started.elapsed().as_millis() as i64;
        self.run.error = Some(
            "the request ended before this run finished (an error, or the client disconnected); \
             notices and fix PRs opened before that point stay"
                .into(),
        );
        if let Err(e) = self.state.db.finish_agent_run(&self.run) {
            tracing::warn!("agent run {} was left running: {e}", self.run.id);
        }
    }
}

/// Text a model wrote, marked as such wherever it is shown or sent on (webhooks included).
fn model_written(text: &str) -> String {
    format!("[model-written, unverified] {text}")
}

fn run_view(r: &AgentRunRecord) -> Value {
    json!({
        "id": r.id,
        "job": r.job,
        "skill": format!("{}@{}", r.skill_id, r.skill_version),
        "subject_kind": r.subject_kind,
        "subject_id": r.subject_id,
        "provider": r.provider,
        "model": r.model,
        "status": r.status,
        "input_tokens": r.input_tokens,
        "output_tokens": r.output_tokens,
        "duration_ms": r.duration_ms,
        "error": r.error,
        "created_by": r.created_by,
        "created_at": r.created_at,
    })
}

// ---- configuration ---------------------------------------------------------------------------

pub async fn get_agents_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> ApiResult<Json<Value>> {
    user.require(Role::Viewer, "agents.get")?;
    let cfg = stored_config(&state)?;
    let forbidden = agents::agents_forbidden();
    Ok(Json(json!({
        "experimental": true,
        "forbidden": forbidden,
        "unlocked": !forbidden && cfg.as_ref().is_some_and(|c| c.enabled),
        "config": cfg.as_ref().map(AgentConfig::view),
        "providers": agents::PROVIDERS,
        "jobs": agents::JOBS,
        "skills": skills(),
        "tokens_today": state.db.agent_tokens_today()?,
    })))
}

pub async fn put_agents_config_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Json(req): Json<AgentConfigUpdate>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Admin, "agents.configure")?;
    let prev = stored_config(&state)?;
    let cfg = AgentConfig::apply_update(prev.as_ref(), req, user.subject());
    cfg.validate(&skills())?;
    state.db.put_kv(
        CONFIG_KEY,
        &serde_json::to_value(&cfg).map_err(|e| IceAgeError::Storage(e.to_string()))?,
    )?;
    Ok(Json(json!({ "config": cfg.view() })))
}

/// One small request to the provider, to show the key and model work.
pub async fn test_agents_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
) -> ApiResult<Json<Value>> {
    user.require(Role::Admin, "agents.test")?;
    let (cfg, key) = ready(&state)?;
    let t0 = Instant::now();
    let (_slot, reply, tokens) = call_model(
        &state,
        &cfg,
        key.as_deref(),
        "You check that a connection works. Reply with the JSON object {\"ok\": true} and nothing else.",
        "Connection check.",
    )
    .await?;
    let ok = reply
        .as_ref()
        .ok()
        .and_then(|r| extract_json(&r.text).ok())
        .and_then(|v| v.get("ok").and_then(Value::as_bool))
        .unwrap_or(false);
    let probe = Skill {
        manifest: agents::SkillManifest {
            id: "connection-test".into(),
            version: "1".into(),
            title: "Connection test".into(),
            job: "test".into(),
            optimized_for: String::new(),
            evidence: vec![],
            sends: String::new(),
            never: vec![],
            licence: None,
            publisher: None,
        },
        source: "built-in".into(),
        instructions: String::new(),
    };
    record_run(
        &state,
        &cfg,
        &probe,
        "test",
        ("config", "agents"),
        "",
        t0,
        tokens,
        json!({ "followed_format": ok }),
        reply.as_ref().err().map(|e| e.to_string()),
        user.subject(),
    )?;
    let reply = reply?;
    Ok(Json(json!({
        "ok": true,
        "followed_format": ok,
        "model": cfg.model,
        "input_tokens": reply.input_tokens,
        "output_tokens": reply.output_tokens,
        "duration_ms": t0.elapsed().as_millis() as i64,
    })))
}

#[derive(Debug, Deserialize)]
pub struct RunsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn list_agent_runs_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Query(q): Query<RunsQuery>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Viewer, "agents.runs")?;
    let runs = state.db.list_agent_runs(q.limit.unwrap_or(50))?;
    Ok(Json(json!({
        "runs": runs.iter().map(run_view).collect::<Vec<_>>(),
        "tokens_today": state.db.agent_tokens_today()?,
    })))
}

// ---- job 1: explain a hold -------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct ExplainInput {
    /// Ask the model again even when this exact question was answered before.
    #[serde(default)]
    pub refresh: bool,
}

pub async fn explain_watch_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
    body: Option<Json<ExplainInput>>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Engineer, "agent.explain")?;
    let refresh = body.map(|b| b.0.refresh).unwrap_or(false);
    let w = state
        .db
        .get_watched_table(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("watched table {id}")))?;
    let mut held: Vec<_> = state
        .db
        .list_watch_verdicts(&w.id, 50)?
        .into_iter()
        .filter(|v| v.decision == "HOLD" && v.accepted_by.is_none())
        .collect();
    held.sort_by_key(|v| std::cmp::Reverse(v.committed_at_ms));
    if held.is_empty() {
        return Err(IceAgeError::Conflict(format!(
            "{} has no held snapshot to explain",
            w.table_fqn
        ))
        .into());
    }
    let (cfg, key) = ready(&state)?;
    let all = skills();
    let skill = skill_for(&all, &cfg, JOB_EXPLAIN)?;
    let user_msg = serde_json::to_string_pretty(&explain_input(&w, &held))
        .map_err(|e| IceAgeError::Storage(e.to_string()))?;
    let sha = input_sha256(&cfg, skill, &user_msg);
    let verdict = json!({
        "decision": "HOLD",
        "decided_by": "IceAge metadata rules",
        "held_snapshots": held.iter().map(|v| v.snapshot_id.to_string()).collect::<Vec<_>>(),
        "pinned_snapshot_id": w.pinned_snapshot_id.map(|s| s.to_string()),
    });
    if !refresh {
        if let Some(prev) = state
            .db
            .find_agent_run(JOB_EXPLAIN, "watched_table", &w.id, &sha)?
        {
            return Ok(Json(json!({
                "cached": true,
                "verdict": verdict,
                "explanation": prev.output_json,
                "run": run_view(&prev),
            })));
        }
    }
    let t0 = Instant::now();
    let (_slot, reply, tokens) =
        call_model(&state, &cfg, key.as_deref(), &skill.instructions, &user_msg).await?;
    let result = reply
        .and_then(|r| extract_json(&r.text))
        .and_then(|v| validate_explanation(&v))
        .map_err(|e| e.to_string());
    let run = record_run(
        &state,
        &cfg,
        skill,
        JOB_EXPLAIN,
        ("watched_table", &w.id),
        &sha,
        t0,
        tokens,
        result.as_ref().cloned().unwrap_or(Value::Null),
        result.as_ref().err().cloned(),
        user.subject(),
    )?;
    let explanation = result.map_err(IceAgeError::Execution)?;
    Ok(Json(json!({
        "cached": false,
        "verdict": verdict,
        "explanation": explanation,
        "run": run_view(&run),
    })))
}

// ---- job 2: coordinate downstream before merge -----------------------------------------------

fn snapshot_of(v: &Value, fqn: &str) -> Option<i64> {
    v.get(fqn).and_then(|s| {
        s.as_i64()
            .or_else(|| s.as_str().and_then(|t| t.parse().ok()))
    })
}

/// The upstream changes to show the model: the PR's own diff for this target, without samples
/// when it is large.
fn upstream_changes(diff_summary: &Value, target: &str) -> Value {
    let d = diff_summary.get(target).cloned().unwrap_or(Value::Null);
    if d.to_string().len() <= 30_000 {
        return d;
    }
    let mut m = Map::new();
    for k in ["schema_diff", "code_diff"] {
        if let Some(v) = d.get(k) {
            m.insert(k.into(), v.clone());
        }
    }
    let m = Value::Object(m);
    if m.to_string().len() <= 30_000 {
        m
    } else {
        json!({ "schema_diff": d.get("schema_diff") })
    }
}

pub async fn coordinate_pr_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Engineer, "agent.coordinate")?;
    let pr = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("PR {id}")))?;
    if !iceage_core::pr_rules::is_open_status(&pr.status) {
        return Err(IceAgeError::Conflict(format!(
            "PR #{} is {}: only an open PR is coordinated before merge",
            pr.number, pr.status
        ))
        .into());
    }
    if iceage_core::guardrails::is_agent_author(&pr.author) {
        return Err(IceAgeError::Conflict(
            "this PR was opened by an agent; coordinate the upstream PR it answers instead".into(),
        )
        .into());
    }
    let targets: Vec<String> = pr
        .targets_json
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let deps = direct_dependents(&pr.blast_radius_json, &targets);
    let all = skills();
    let (cfg, key) = ready(&state)?;
    let skill = skill_for(&all, &cfg, JOB_COORDINATE)?;
    let t0 = Instant::now();
    if deps.is_empty() {
        let run = record_run(
            &state,
            &cfg,
            skill,
            JOB_COORDINATE,
            ("pull_request", &pr.id),
            "",
            t0,
            (0, 0),
            json!({"dependents": [], "note": "no downstream tables; the model was not called"}),
            None,
            user.subject(),
        )?;
        return Ok(Json(json!({
            "pr_number": pr.number,
            "dependents": [],
            "notices": [],
            "fix_prs": [],
            "summary_for_upstream": "No table in this catalog reads the PR's targets.",
            "run": run_view(&run),
        })));
    }

    let cat = state.catalog_record(&pr.catalog_id)?;
    let rest = state.rest_client(&cat);
    let router = state.router()?;
    let sail = state.sail_client(&cat)?;
    let keyring = state.keyring()?;
    let ctx = CicdContext {
        db: state.db.clone(),
        catalog_id: &cat.id,
        rest: &rest,
        router: &router,
        sail: sail.as_ref(),
        keyring: &keyring,
        plugins: Some(state.plugins.clone()),
        alerts: &state.alerts,
        hooks: &state.hooks,
        workflows: &state.workflows,
        polyglot: state.polyglot.clone(),
    };

    // 1. IceAge runs each dependent's own code against the PR's snapshot. No model involved.
    let mut facts: Vec<DependentFacts> = Vec::new();
    let mut bundles: BTreeMap<String, Bundle> = BTreeMap::new();
    // dependent -> (the upstream table it is reported against, its snapshot on the PR)
    let mut upstream_of: BTreeMap<String, (String, i64)> = BTreeMap::new();
    // dependent -> every alias of it that reads one of the PR's targets, pinned to the PR
    let mut pins_of: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
    for (target, dep) in &deps {
        let Some(head) = snapshot_of(&pr.head_snapshots_json, target) else {
            continue;
        };
        let loaded = match rest.load_table_fqn(dep).await {
            Ok(l) => l,
            Err(e) => {
                facts.push(unknown_dependent(
                    dep,
                    target,
                    "",
                    &format!("cannot load the table: {e}"),
                ));
                continue;
            }
        };
        let main = loaded.metadata.current_snapshot().map(|s| s.snapshot_id);
        let code = match find_code(&router, &loaded.metadata, main).await {
            Ok(Ok(c)) => c,
            Ok(Err(r)) => {
                facts.push(unknown_dependent(dep, target, "", &r.message()));
                continue;
            }
            Err(e) => {
                facts.push(unknown_dependent(dep, target, "", &e.to_string()));
                continue;
            }
        };
        let bundle = Bundle::unpack(&code.payload)?;
        let manifest = bundle.manifest()?;
        let Some(alias) = aliases_reading(&manifest.inputs, target).into_iter().next() else {
            continue;
        };
        let outputs = manifest.resolved_outputs().unwrap_or_default();
        let entrypoint =
            (manifest.kind == "sql" && outputs.len() == 1).then(|| outputs[0].entrypoint.clone());
        let sql = entrypoint
            .as_ref()
            .and_then(|e| bundle.files.get(e))
            .and_then(|b| String::from_utf8(b.clone()).ok());
        // A dependent that reads several of the PR's targets is tried on all of them at once.
        let mut pins = BTreeMap::new();
        for t in &targets {
            if let Some(h) = snapshot_of(&pr.head_snapshots_json, t) {
                for a in aliases_reading(&manifest.inputs, t) {
                    pins.insert(a, h);
                }
            }
        }
        let (canary, canary_error) =
            match iceage_cicd::canary::run_canary(&ctx, dep, &pins, &BTreeMap::new()).await {
                Ok(mut c) => {
                    c.build_error = c.build_error.map(|e| redact_secrets(&e));
                    c.control_error = c.control_error.map(|e| redact_secrets(&e));
                    (Some(c), None)
                }
                Err(e) => (None, Some(redact_secrets(&e.to_string()))),
            };
        let floor = canary.as_ref().map_or(Impact::Unclear, impact_floor);
        upstream_of.insert(dep.clone(), (target.clone(), head));
        pins_of.insert(dep.clone(), pins);
        bundles.insert(dep.clone(), bundle);
        facts.push(DependentFacts {
            fqn: dep.clone(),
            upstream_table: target.clone(),
            input_aliases: manifest.inputs.keys().cloned().collect(),
            alias,
            kind: manifest.kind.clone(),
            sql,
            entrypoint,
            canary,
            canary_error,
            floor,
        });
    }

    // 2. One call to the model with the facts: each upstream table the dependents read, with
    //    its own changes.
    let read: Vec<String> = deps
        .iter()
        .map(|(t, _)| t.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let changes = if read.len() == 1 {
        upstream_changes(&pr.diff_summary_json, &read[0])
    } else {
        Value::Object(
            read.iter()
                .map(|t| (t.clone(), upstream_changes(&pr.diff_summary_json, t)))
                .collect(),
        )
    };
    let input = coordinate_input(
        &read.join(", "),
        pr.number,
        &pr.title,
        &pr.description,
        &changes,
        &facts,
    );
    let user_msg =
        serde_json::to_string_pretty(&input).map_err(|e| IceAgeError::Storage(e.to_string()))?;
    let sha = input_sha256(&cfg, skill, &user_msg);
    let (slot, reply, tokens) =
        call_model(&state, &cfg, key.as_deref(), &skill.instructions, &user_msg).await?;
    // Count this call's tokens now and free the call slot: the PR builds below can take minutes
    // and must not stop every other agent call meanwhile. The run is finished further down.
    let mut run = new_run(
        &cfg,
        skill,
        JOB_COORDINATE,
        ("pull_request", &pr.id),
        &sha,
        t0,
        tokens,
        json!({"in_progress": true}),
        None,
        user.subject(),
    );
    run.status = "running".into();
    if let Err(e) = state.db.insert_agent_run(&run) {
        // Unrecorded tokens would escape the daily limit: stop before doing anything else.
        return Err(IceAgeError::Storage(format!("the model call was not recorded: {e}")).into());
    }
    drop(slot);
    let mut unfinished = UnfinishedRun {
        state: state.clone(),
        run: run.clone(),
        started: t0,
        armed: true,
    };
    let parsed = reply
        .and_then(|r| extract_json(&r.text))
        .map_err(|e| e.to_string());
    // Without a usable answer the canary still decides: notices go out with the canary's own
    // rating and words, and no fix is proposed.
    let (parsed, model_error) = match parsed {
        Ok(v) => (v, None),
        Err(e) => (json!({}), Some(e)),
    };
    let (assessments, summary) = parse_coordination(&parsed, &facts);

    // 3. Notices and fix PRs, under IceAge's rules: built on the upstream snapshot, gated, and
    //    approved by a person.
    let mut notices = Vec::new();
    let mut fix_prs = Vec::new();
    let mut fix_errors = Vec::new();
    let signing = state.load_signing_key(None);
    for a in assessments.iter().filter(|a| a.impact != Impact::None) {
        let f = facts.iter().find(|f| f.fqn == a.fqn);
        let canary_summary = f.and_then(|f| f.canary.as_ref()).map(|c| {
            json!({
                "ok": c.ok(),
                "build_error": c.build_error,
                "row_diff": c.row_diff.as_ref().map(|r| json!({
                    "base_rows": r.base_rows, "head_rows": r.head_rows,
                    "rows_differ": r.diff.symmetric_diff_count,
                })),
                "columns_used": c.columns_used,
            })
        });
        let alert = state.alerts.emit(NewAlert {
            severity: if a.impact == Impact::Breaks {
                AlertSeverity::Critical
            } else {
                AlertSeverity::Warning
            },
            category: AlertCategory::UpstreamChange,
            catalog_id: Some(cat.id.clone()),
            asset_fqn: Some(a.fqn.clone()),
            title: format!("Upstream PR #{} will affect {}", pr.number, a.fqn),
            // The canary's own words when the model gave none; the model's words are marked.
            message: match (a.notice.is_empty(), a.reason.is_empty()) {
                (false, _) => model_written(&a.notice),
                (true, false) => model_written(&a.reason),
                (true, true) => format!("IceAge's canary rates {} as {:?}", a.fqn, a.floor),
            },
            details_json: json!({
                // When the canary found the table affected (`holds`), the scheduler holds its
                // rebuilds once the upstream change merges, until the notice is resolved or a fix
                // merges. A model's rating alone warns but does not hold. If the upstream PR
                // closes without merging, the notice is released.
                "upstream": {
                    "instance": "this",
                    "table": upstream_of.get(&a.fqn).map(|(t, _)| t.clone()),
                    "pr": pr.number,
                    "pr_id": pr.id,
                    "snapshot_id": upstream_of.get(&a.fqn).map(|(_, h)| h.to_string()),
                },
                "holds": a.floor != Impact::None,
                "summary": a.reason,
                "impact": a.impact,
                "canary": canary_summary,
                "reported_by": COORDINATOR_AUTHOR,
                "skill": format!("{}@{}", skill.manifest.id, skill.manifest.version),
                "model": cfg.model,
            }),
        });
        let alert = match alert {
            Ok(a) => a,
            Err(e) => {
                run.status = "error".into();
                run.duration_ms = t0.elapsed().as_millis() as i64;
                run.error = Some(format!("a notice could not be raised: {e}"));
                let _ = state.db.finish_agent_run(&run);
                unfinished.armed = false;
                return Err(e.into());
            }
        };
        // A new coordination of the same upstream PR replaces the older notice about this table:
        // otherwise the old one would keep holding the table after this one's fix merged.
        let mut superseded = Vec::new();
        for old in state
            .db
            .list_unresolved_alerts_for(AlertCategory::UpstreamChange.as_str(), &a.fqn)?
        {
            if old.id != alert.id
                && old.catalog_id.as_deref() == Some(cat.id.as_str())
                && old.details_json["upstream"]["pr_id"].as_str() == Some(pr.id.as_str())
                && state.alerts.resolve_alert(&old.id).unwrap_or(false)
            {
                superseded.push(old.id);
            }
        }
        notices.push(
            json!({"fqn": a.fqn, "notice_id": alert.id, "impact": a.impact,
            "superseded": superseded}),
        );

        let (Some(sql), Some(f), Some(bundle)) = (&a.fix_sql, f, bundles.get(&a.fqn)) else {
            continue;
        };
        let Some(entrypoint) = &f.entrypoint else {
            continue;
        };
        let (Some(_), Some(pins_req)) = (upstream_of.get(&a.fqn), pins_of.get(&a.fqn)) else {
            continue;
        };
        let opened = async {
            let (_rec, key) = signing
                .as_ref()
                .map_err(|e| IceAgeError::Keyring(e.to_string()))?;
            let fixed = rewrite_sql_bundle(bundle, entrypoint, sql)?;
            let manifest = fixed.manifest()?;
            let pins = input_pins::with_current_pins(&rest, &manifest, pins_req).await?;
            let signed_props = sign_bundle(&fixed, key)?;
            // The pins are recorded under the branch before the PR exists, so the fix can never
            // be without the rule that keeps it from merging before the upstream change.
            let branch = format!(
                "pr_fix_{}",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            );
            input_pins::record_input_pins_for_branch(
                &state.db,
                &branch,
                pins_req,
                &manifest.inputs,
                Some(&pr.id),
            )?;
            // Whoever asked for the coordination cannot also be the person who approves its fix.
            input_pins::record_requested_by_branch(&state.db, &branch, &user.actor_name())?;
            let details = open_pr(
                &ctx,
                OpenPrRequest {
                    title: format!("Adapt {} to upstream PR #{}", a.fqn, pr.number),
                    description: format!(
                        "Proposed by the IceAge coordinator agent (experimental), skill {}@{} on \
                         {} {}. It is built on upstream PR #{}'s snapshot and cannot merge until \
                         that snapshot is on main (then run update-branch). A person must review \
                         and approve it.\n\nImpact: {:?} (canary floor {:?}, model said {:?}, \
                         confidence {}).\n\n{}",
                        skill.manifest.id,
                        skill.manifest.version,
                        cfg.provider,
                        cfg.model,
                        pr.number,
                        a.impact,
                        a.floor,
                        a.model_impact,
                        a.confidence,
                        a.reason
                    ),
                    author: COORDINATOR_AUTHOR.to_string(),
                    payload: fixed.pack()?,
                    signed_props,
                    branch_name: Some(branch.clone()),
                    git_repo_id: None,
                    git_ref: None,
                    git_commit_sha: None,
                    is_ab_trial: false,
                    check_reproduces: false,
                    lineage_override: None,
                    pins_override: Some(pins),
                },
            )
            .await;
            let details = match details {
                Ok(d) => d,
                Err(e) => {
                    // No PR came of it: nothing may attach to a later PR on this branch name.
                    let _ = state
                        .db
                        .delete_kv(&format!("{}{branch}", input_pins::BRANCH_PINS_PREFIX));
                    return Err(e);
                }
            };
            input_pins::record_input_pins(
                &state.db,
                &details.pr,
                pins_req,
                &manifest.inputs,
                Some(&pr.id),
            )?;
            // Whoever asked for the coordination cannot also be the person who approves its fix.
            input_pins::record_requested_by(&state.db, &details.pr.id, &user.actor_name())?;
            input_pins::link_fixed_notices(
                &state.db,
                &details.pr,
                std::slice::from_ref(&alert.id),
            )?;
            Ok::<_, IceAgeError>(details.pr)
        }
        .await;
        match opened {
            Ok(fix) => {
                record_audit(
                    &state,
                    &user,
                    "pr.open",
                    "pull_request",
                    Some(fix.id.clone()),
                    Some(cat.id.clone()),
                    "SUCCESS",
                    200,
                    json!({
                        "pr_number": fix.number,
                        "author": fix.author,
                        "opened_for": format!("upstream PR #{}", pr.number),
                        "fixes_notices": [alert.id],
                        "input_pins": pins_req.iter().map(|(a, h)| (a.clone(), h.to_string())).collect::<BTreeMap<_, _>>(),
                        "requested_by": user.subject(),
                    }),
                );
                fix_prs.push(json!({
                    "fqn": a.fqn, "pr_id": fix.id, "pr_number": fix.number, "status": fix.status,
                }));
            }
            Err(e) => {
                fix_errors.push(json!({"fqn": a.fqn, "error": redact_secrets(&e.to_string())}))
            }
        }
    }

    let mut extra = Map::new();
    if let Some(e) = &model_error {
        extra.insert("model_error".into(), json!(e));
    }
    extra.insert("notices".into(), json!(notices));
    extra.insert("fix_prs".into(), json!(fix_prs));
    extra.insert("fix_errors".into(), json!(fix_errors));
    let output = agents::run_output(&assessments, &summary, extra);
    run.status = if model_error.is_none() { "ok" } else { "error" }.into();
    run.duration_ms = t0.elapsed().as_millis() as i64;
    run.output_json = output.clone();
    run.error = model_error.clone();
    unfinished.armed = false;
    if let Err(e) = state.db.finish_agent_run(&run) {
        tracing::warn!("agent run {} result was not recorded: {e}", run.id);
    }
    let mut out = output;
    out["pr_number"] = json!(pr.number);
    out["run"] = run_view(&run);
    Ok(Json(out))
}

fn unknown_dependent(fqn: &str, upstream: &str, alias: &str, why: &str) -> DependentFacts {
    DependentFacts {
        fqn: fqn.to_string(),
        upstream_table: upstream.to_string(),
        alias: alias.to_string(),
        input_aliases: Vec::new(),
        kind: String::new(),
        sql: None,
        entrypoint: None,
        canary: None,
        canary_error: Some(redact_secrets(why)),
        floor: Impact::Unclear,
    }
}

/// The last coordination of a PR, for the PR page.
pub async fn get_pr_coordination_handler(
    State(state): State<AppState>,
    user: AuthenticatedUser,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    user.require(Role::Viewer, "agent.coordination_get")?;
    let pr = state
        .db
        .get_pull_request(&id)?
        .ok_or_else(|| IceAgeError::NotFound(format!("PR {id}")))?;
    let run = state
        .db
        .latest_agent_run(JOB_COORDINATE, "pull_request", &pr.id)?;
    Ok(Json(json!({
        "run": run.as_ref().map(run_view),
        "output": run.map(|r| r.output_json),
    })))
}
