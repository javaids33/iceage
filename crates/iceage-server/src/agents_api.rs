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
) -> AgentRunRecord {
    let run = AgentRunRecord {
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
    };
    if let Err(e) = state.db.insert_agent_run(&run) {
        tracing::warn!("agent run {} was not recorded: {e}", run.id);
    }
    run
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
    let reply = agents::complete(
        &cfg,
        key.as_deref(),
        "You check that a connection works. Reply with the JSON object {\"ok\": true} and nothing else.",
        "Connection check.",
    )
    .await?;
    let ok = extract_json(&reply.text)
        .ok()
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
        (reply.input_tokens, reply.output_tokens),
        json!({ "followed_format": ok }),
        None,
        user.subject(),
    );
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
    let reply = agents::complete(&cfg, key.as_deref(), &skill.instructions, &user_msg).await;
    let (tokens, result) = match reply {
        Ok(r) => (
            (r.input_tokens, r.output_tokens),
            extract_json(&r.text)
                .and_then(|v| validate_explanation(&v))
                .map_err(|e| e.to_string()),
        ),
        Err(e) => ((0, 0), Err(e.to_string())),
    };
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
    );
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
    if pr.author.starts_with("agent:") {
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
        );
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
    let mut upstream_of: BTreeMap<String, (String, i64)> = BTreeMap::new();
    for (target, dep) in &deps {
        let Some(head) = snapshot_of(&pr.head_snapshots_json, target) else {
            continue;
        };
        let loaded = match rest.load_table_fqn(dep).await {
            Ok(l) => l,
            Err(e) => {
                facts.push(unknown_dependent(
                    dep,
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
                facts.push(unknown_dependent(dep, "", &r.message()));
                continue;
            }
            Err(e) => {
                facts.push(unknown_dependent(dep, "", &e.to_string()));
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
        let mut pins = BTreeMap::new();
        pins.insert(alias.clone(), head);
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
        bundles.insert(dep.clone(), bundle);
        facts.push(DependentFacts {
            fqn: dep.clone(),
            alias,
            kind: manifest.kind.clone(),
            sql,
            entrypoint,
            canary,
            canary_error,
            floor,
        });
    }

    // 2. One call to the model with the facts.
    let target = deps[0].0.clone();
    let input = coordinate_input(
        &target,
        pr.number,
        &pr.title,
        &pr.description,
        &upstream_changes(&pr.diff_summary_json, &target),
        &facts,
    );
    let user_msg =
        serde_json::to_string_pretty(&input).map_err(|e| IceAgeError::Storage(e.to_string()))?;
    let sha = input_sha256(&cfg, skill, &user_msg);
    let reply = agents::complete(&cfg, key.as_deref(), &skill.instructions, &user_msg).await;
    let (tokens, parsed) = match reply {
        Ok(r) => (
            (r.input_tokens, r.output_tokens),
            extract_json(&r.text).map_err(|e| e.to_string()),
        ),
        Err(e) => ((0, 0), Err(e.to_string())),
    };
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
            message: if a.notice.is_empty() {
                a.reason.clone()
            } else {
                a.notice.clone()
            },
            details_json: json!({
                // The scheduler holds this table's rebuilds once this snapshot leaves its branch
                // (the upstream change merged) until the notice is resolved or a fix merges.
                "upstream": {
                    "instance": "this",
                    "table": target,
                    "pr": pr.number,
                    "snapshot_id": upstream_of.get(&a.fqn).map(|(_, h)| h.to_string()),
                },
                "summary": a.reason,
                "impact": a.impact,
                "canary": canary_summary,
                "reported_by": COORDINATOR_AUTHOR,
                "skill": format!("{}@{}", skill.manifest.id, skill.manifest.version),
                "model": cfg.model,
            }),
        })?;
        notices.push(json!({"fqn": a.fqn, "notice_id": alert.id, "impact": a.impact}));

        let (Some(sql), Some(f), Some(bundle)) = (&a.fix_sql, f, bundles.get(&a.fqn)) else {
            continue;
        };
        let Some(entrypoint) = &f.entrypoint else {
            continue;
        };
        let Some((_, head)) = upstream_of.get(&a.fqn) else {
            continue;
        };
        let opened = async {
            let (_rec, key) = signing
                .as_ref()
                .map_err(|e| IceAgeError::Keyring(e.to_string()))?;
            let fixed = rewrite_sql_bundle(bundle, entrypoint, sql)?;
            let manifest = fixed.manifest()?;
            let mut pins_req = BTreeMap::new();
            pins_req.insert(f.alias.clone(), *head);
            let pins = input_pins::with_current_pins(&rest, &manifest, &pins_req).await?;
            let signed_props = sign_bundle(&fixed, key)?;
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
                    branch_name: None,
                    git_repo_id: None,
                    git_ref: None,
                    git_commit_sha: None,
                    is_ab_trial: false,
                    check_reproduces: false,
                    lineage_override: None,
                    pins_override: Some(pins),
                },
            )
            .await?;
            input_pins::record_input_pins(&state.db, &details.pr, &pins_req, &manifest.inputs)?;
            input_pins::link_fixed_notices(
                &state.db,
                &details.pr.id,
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
                        "input_pins": {f.alias.clone(): head.to_string()},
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
    let run = record_run(
        &state,
        &cfg,
        skill,
        JOB_COORDINATE,
        ("pull_request", &pr.id),
        &sha,
        t0,
        tokens,
        output.clone(),
        model_error.clone(),
        user.subject(),
    );
    let mut out = output;
    out["pr_number"] = json!(pr.number);
    out["run"] = run_view(&run);
    Ok(Json(out))
}

fn unknown_dependent(fqn: &str, alias: &str, why: &str) -> DependentFacts {
    DependentFacts {
        fqn: fqn.to_string(),
        alias: alias.to_string(),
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
