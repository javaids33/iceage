use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use iceage_cicd::workflows::WorkflowDefinition;
use iceage_core::keyring::TrustedKey;
use iceage_core::rbac::Role;
use iceage_core::security::{
    assert_no_raw_secrets, format_secrets_env_template, is_sensitive_key_name,
    placeholders_match_export_positions, sanitize_env_segment, scrub_for_gitops,
    validate_identifier,
};
use iceage_core::{IceAgeError, Result};
use iceage_exec::git_repo::{commit_files_to_branch, read_files_from_branch, CommitToBranchResult};
use iceage_storage::db::{
    CatalogRecord, GuardrailRecord, HookRecord, IntegrationRecord, MigrationRecord,
    ReleaseChannelRecord, RoleBindingRecord, StateDb, WebhookRecord, WorkflowRecord,
};
use iceage_storage::routes::StorageRouteConfig;

pub const DEPLOYMENT_FILE: &str = "iceage-deployment.yaml";
pub const SECRETS_TEMPLATE_FILE: &str = "SECRETS_TEMPLATE.env.example";
pub const TABLE_REFS_FILE: &str = "inventory/table-refs.yaml";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GitOpsSummary {
    pub catalogs: usize,
    pub storage_routes: usize,
    pub guardrails: usize,
    pub hooks: usize,
    pub workflows: usize,
    pub integrations: usize,
    pub migrations: usize,
    pub release_channels: usize,
    pub webhooks: usize,
    pub role_bindings: usize,
    pub trusted_keys: usize,
    pub manifests: usize,
    pub secret_placeholders: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitOpsDeploymentDoc {
    pub version: u32,
    pub exported_at: String,
    #[serde(default)]
    pub catalogs: Vec<CatalogRecord>,
    #[serde(default)]
    pub storage_routes: Vec<StorageRouteConfig>,
    #[serde(default)]
    pub guardrails: Vec<GuardrailRecord>,
    #[serde(default)]
    pub hooks: Vec<HookRecord>,
    #[serde(default)]
    pub integrations: Vec<IntegrationRecord>,
    #[serde(default)]
    pub migrations: Vec<MigrationRecord>,
    #[serde(default)]
    pub release_channels: Vec<ReleaseChannelRecord>,
    #[serde(default)]
    pub webhooks: Vec<WebhookRecord>,
    #[serde(default)]
    pub role_bindings: Vec<RoleBindingRecord>,
    #[serde(default)]
    pub trusted_keys: Vec<TrustedKey>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitOpsBundle {
    pub exported_at: String,
    pub files: BTreeMap<String, String>,
    pub secret_placeholders: Vec<String>,
    pub summary: GitOpsSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitOpsExportResult {
    pub branch: String,
    pub commit_sha: String,
    pub files_written: usize,
    pub pushed: bool,
    pub secret_placeholders: Vec<String>,
    pub summary: GitOpsSummary,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitOpsDiffItem {
    pub resource_type: String,
    pub resource_id: String,
    /// `"create"` | `"update"` | `"unchanged"`
    pub action: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GitOpsPlanSummary {
    pub create: usize,
    pub update: usize,
    pub unchanged: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitOpsPlan {
    pub actions: Vec<GitOpsDiffItem>,
    pub summary: GitOpsPlanSummary,
    pub warnings: Vec<String>,
    pub missing_secrets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitOpsImportResult {
    pub applied: bool,
    pub dry_run: bool,
    pub plan: GitOpsPlan,
}

fn slugify(s: &str) -> String {
    let out: String = s
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed
    }
}

/// Export the full IceAge control-plane state as a deterministic, secret-scrubbed GitOps file tree:
/// - `iceage-deployment.yaml`
/// - `workflows/<name>.yaml`
/// - `manifests/<catalog>/<fqn>.json` (optional active Puffin manifests)
/// - `inventory/table-refs.yaml` (optional table branch/tag inventory)
/// - `SECRETS_TEMPLATE.env.example`
///
/// Fails closed via `assert_no_raw_secrets` if any raw private key, PAT, password, or secret
/// survives scrubbing.
pub fn export_deployment_snapshot(
    db: &StateDb,
    table_manifests: &BTreeMap<String, serde_json::Value>,
    table_refs: &BTreeMap<String, serde_json::Value>,
) -> Result<GitOpsBundle> {
    let exported_at = Utc::now().to_rfc3339();
    let mut secret_vars: BTreeMap<String, String> = BTreeMap::new();

    // Scrub catalogs auth_config_json
    let mut catalogs = db.list_catalogs()?;
    for c in &mut catalogs {
        c.auth_config_json = scrub_for_gitops(
            &c.auth_config_json,
            &format!("catalog_{}", c.id),
            &mut secret_vars,
        );
    }

    // Scrub storage routes credentials_json + config_json
    let mut storage_routes = db.list_storage_routes()?;
    for r in &mut storage_routes {
        r.config_json = scrub_for_gitops(
            &r.config_json,
            &format!("route_{}_cfg", r.id),
            &mut secret_vars,
        );
        r.credentials_json = scrub_for_gitops(
            &r.credentials_json,
            &format!("route_{}", r.id),
            &mut secret_vars,
        );
    }

    let guardrails = db.list_guardrails()?;
    let hooks = db.list_hooks(None)?;

    // Scrub integrations credentials_json + config_json
    let mut integrations = db.list_integrations()?;
    for i in &mut integrations {
        i.config_json = scrub_for_gitops(
            &i.config_json,
            &format!("integration_{}_cfg", i.name),
            &mut secret_vars,
        );
        i.credentials_json = scrub_for_gitops(
            &i.credentials_json,
            &format!("integration_{}", i.name),
            &mut secret_vars,
        );
    }

    let migrations = db.list_migrations()?;
    let release_channels = db.list_release_channels(None, None)?;

    // Scrub webhook secrets
    let mut webhooks = db.list_webhooks()?;
    for w in &mut webhooks {
        if let Some(ref sec) = w.secret {
            if !sec.trim().is_empty() {
                let v = scrub_for_gitops(
                    &serde_json::json!({ "secret": sec }),
                    &format!("webhook_{}", w.name),
                    &mut secret_vars,
                );
                w.secret = v.get("secret").and_then(|x| x.as_str()).map(str::to_string);
            }
        }
        if webhook_url_needs_scrub(&w.url) {
            let var_name = format!(
                "ICEAGE_SECRET_{}_URL",
                sanitize_env_segment(&format!("webhook_{}", w.name))
            );
            secret_vars.entry(var_name.clone()).or_insert_with(|| {
                "Webhook URL (may contain a secret in its path or query)".to_string()
            });
            w.url = format!("${{{var_name}}}");
        }
        w.last_error = None;
    }

    let role_bindings = db.list_role_bindings()?;

    // Export public keyring metadata ONLY (private keys are never in SQLite and never exported)
    let mut trusted_keys = db.list_trusted_keys()?;
    for k in &mut trusted_keys {
        k.provider_config = scrub_for_gitops(
            &k.provider_config,
            &format!("key_{}", k.key_id),
            &mut secret_vars,
        );
    }

    let workflows = db.list_workflows()?;

    let doc = GitOpsDeploymentDoc {
        version: 1,
        exported_at: exported_at.clone(),
        catalogs,
        storage_routes,
        guardrails,
        hooks,
        integrations,
        migrations,
        release_channels,
        webhooks,
        role_bindings,
        trusted_keys,
    };

    let mut files = BTreeMap::new();
    let deployment_yaml = serde_yaml::to_string(&doc)
        .map_err(|e| IceAgeError::Execution(format!("failed serializing GitOps YAML: {e}")))?;
    files.insert(DEPLOYMENT_FILE.to_string(), deployment_yaml);

    for wf in &workflows {
        let fname = format!("workflows/{}.yaml", slugify(&wf.name));
        files.insert(fname, wf.definition_yaml.clone());
    }

    for (key, manifest_val) in table_manifests {
        let scrubbed_m =
            scrub_for_gitops(manifest_val, &format!("manifest_{key}"), &mut secret_vars);
        let rel = if let Some((cat, fqn)) = key.split_once('/') {
            format!("manifests/{}/{}.json", slugify(cat), fqn)
        } else {
            format!("manifests/{key}.json")
        };
        files.insert(rel, serde_json::to_string_pretty(&scrubbed_m)?);
    }

    let refs_yaml = serde_yaml::to_string(&serde_json::json!({
        "exported_at": exported_at,
        "tables": table_refs,
    }))
    .map_err(|e| IceAgeError::Execution(format!("failed serializing table refs YAML: {e}")))?;
    files.insert(TABLE_REFS_FILE.to_string(), refs_yaml);

    let env_template = format_secrets_env_template(&secret_vars);
    files.insert(SECRETS_TEMPLATE_FILE.to_string(), env_template);

    // Fail-closed verification that NO raw secret survived in ANY exported file!
    for (fname, content) in &files {
        assert_no_raw_secrets(content).map_err(|e| {
            IceAgeError::Security(format!("secret leak blocked in GitOps file '{fname}': {e}"))
        })?;
    }

    let secret_placeholders: Vec<String> = secret_vars.keys().cloned().collect();
    let summary = GitOpsSummary {
        catalogs: doc.catalogs.len(),
        storage_routes: doc.storage_routes.len(),
        guardrails: doc.guardrails.len(),
        hooks: doc.hooks.len(),
        workflows: workflows.len(),
        integrations: doc.integrations.len(),
        migrations: doc.migrations.len(),
        release_channels: doc.release_channels.len(),
        webhooks: doc.webhooks.len(),
        role_bindings: doc.role_bindings.len(),
        trusted_keys: doc.trusted_keys.len(),
        manifests: table_manifests.len(),
        secret_placeholders: secret_placeholders.len(),
    };

    Ok(GitOpsBundle {
        exported_at,
        files,
        secret_placeholders,
        summary,
    })
}

/// Export full deployment snapshot and commit directly to a Git branch without disrupting
/// the repository's checked-out working tree.
#[allow(clippy::too_many_arguments)]
pub async fn export_to_git_branch(
    db: &StateDb,
    repo_path: &Path,
    branch: &str,
    commit_message: &str,
    push: bool,
    table_manifests: &BTreeMap<String, serde_json::Value>,
    table_refs: &BTreeMap<String, serde_json::Value>,
) -> Result<GitOpsExportResult> {
    export_to_git_branch_at(
        db,
        repo_path,
        branch,
        None,
        commit_message,
        push,
        table_manifests,
        table_refs,
    )
    .await
}

/// Export full deployment snapshot into an optional repository subpath and commit directly to a Git
/// branch without disrupting the repository's checked-out working tree.
#[allow(clippy::too_many_arguments)]
pub async fn export_to_git_branch_at(
    db: &StateDb,
    repo_path: &Path,
    branch: &str,
    subpath: Option<&str>,
    commit_message: &str,
    push: bool,
    table_manifests: &BTreeMap<String, serde_json::Value>,
    table_refs: &BTreeMap<String, serde_json::Value>,
) -> Result<GitOpsExportResult> {
    let bundle = export_deployment_snapshot(db, table_manifests, table_refs)?;
    let prefix = match subpath {
        Some(raw) if !raw.trim().is_empty() && raw.trim() != "." => {
            iceage_exec::git_repo::validate_subpath(raw)?
        }
        _ => String::new(),
    };
    let commit_files: BTreeMap<String, String> = if prefix.is_empty() {
        bundle.files.clone()
    } else {
        bundle
            .files
            .iter()
            .map(|(k, v)| (format!("{prefix}/{k}"), v.clone()))
            .collect()
    };
    let CommitToBranchResult {
        branch,
        commit_sha,
        files_written,
        pushed,
    } = commit_files_to_branch(repo_path, branch, &commit_files, commit_message, push).await?;

    Ok(GitOpsExportResult {
        branch,
        commit_sha,
        files_written,
        pushed,
        secret_placeholders: bundle.secret_placeholders,
        summary: bundle.summary,
        files: commit_files.keys().cloned().collect(),
    })
}

/// Read a GitOps bundle directly from a Git branch without checking it out.
pub async fn load_bundle_from_git_branch(
    repo_path: &Path,
    git_ref: &str,
    subpath: Option<&str>,
) -> Result<BTreeMap<String, String>> {
    read_files_from_branch(repo_path, git_ref, subpath).await
}

fn resolve_placeholders_in_str(
    input: &str,
    env_overrides: &BTreeMap<String, String>,
    missing: &mut BTreeSet<String>,
) -> (String, bool) {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut any_unresolved = false;

    while let Some(start) = rest.find("${ICEAGE_SECRET_") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find('}') {
            let var_name = &after[..end];
            if let Some(val) = env_overrides
                .get(var_name)
                .cloned()
                .or_else(|| std::env::var(var_name).ok())
                .filter(|v| !v.is_empty())
            {
                out.push_str(&val);
            } else {
                missing.insert(var_name.to_string());
                any_unresolved = true;
                out.push_str(&format!("${{{var_name}}}"));
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    (out, any_unresolved)
}

fn resolve_placeholders_in_json(
    val: &serde_json::Value,
    existing_fallback: Option<&serde_json::Value>,
    env_overrides: &BTreeMap<String, String>,
    missing: &mut BTreeSet<String>,
) -> serde_json::Value {
    match val {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let fb = existing_fallback.and_then(|e| e.get(k));
                out.insert(
                    k.clone(),
                    resolve_placeholders_in_json(v, fb, env_overrides, missing),
                );
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(
            arr.iter()
                .enumerate()
                .map(|(i, item)| {
                    let fb = existing_fallback.and_then(|e| e.get(i));
                    resolve_placeholders_in_json(item, fb, env_overrides, missing)
                })
                .collect(),
        ),
        serde_json::Value::String(s) => {
            if s.contains("${ICEAGE_SECRET_") {
                let (resolved, unresolved) = resolve_placeholders_in_str(s, env_overrides, missing);
                if unresolved {
                    if let Some(serde_json::Value::String(prev)) = existing_fallback {
                        if !prev.is_empty() && !prev.contains("${ICEAGE_SECRET_") {
                            return serde_json::Value::String(prev.clone());
                        }
                    }
                }
                serde_json::Value::String(resolved)
            } else {
                serde_json::Value::String(s.clone())
            }
        }
        other => other.clone(),
    }
}

/// Whether a webhook URL must be exported as a placeholder.
///
/// Chat webhooks (Slack, Teams, Discord) carry their secret in the path, and other webhooks put
/// tokens in query values or userinfo. Rather than keep a list of providers and query key names
/// that will always be incomplete, the rule is: only a bare `scheme://host[:port][/]` is safe
/// to export. Any other path, any query or fragment, any userinfo, or anything that does not
/// parse as a URL is replaced whole (fail closed).
fn webhook_url_needs_scrub(url: &str) -> bool {
    let t = url.trim();
    if t.starts_with(PLACEHOLDER_PREFIX) {
        return false;
    }
    match url::Url::parse(t) {
        Ok(u) => {
            u.host_str().is_none()
                || !u.username().is_empty()
                || u.password().is_some()
                || u.path() != "/"
                || u.query().is_some()
                || u.fragment().is_some()
        }
        Err(_) => true,
    }
}

/// Resolve a webhook URL that may be a whole-value placeholder. An unresolved placeholder keeps
/// the existing stored URL when there is one.
fn resolve_webhook_url(
    url: &str,
    existing: Option<&str>,
    env_overrides: &BTreeMap<String, String>,
    missing: &mut BTreeSet<String>,
) -> String {
    if !url.contains(PLACEHOLDER_PREFIX) {
        return url.to_string();
    }
    let (resolved, unresolved) = resolve_placeholders_in_str(url, env_overrides, missing);
    match (unresolved, existing) {
        (true, Some(prev)) => prev.to_string(),
        _ => resolved,
    }
}

const PLACEHOLDER_PREFIX: &str = "${ICEAGE_SECRET_";

/// True when the trimmed value is exactly one `${ICEAGE_SECRET_*}` placeholder.
fn is_whole_placeholder(value: &str) -> bool {
    let t = value.trim();
    t.starts_with(PLACEHOLDER_PREFIX)
        && t.ends_with('}')
        && t[2..t.len() - 1]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether a placeholder may appear at `path` (segments such as `storage_routes`, `2`,
/// `config_json`, `endpoint`). Mirrors what `scrub_for_gitops` exports: whole credential blobs
/// and webhook secrets, plus individual secret-named keys inside `config_json`.
fn placeholder_allowed(path: &[String], value: &str) -> bool {
    let (Some(section), Some(field)) = (path.first(), path.get(2)) else {
        return false;
    };
    match (section.as_str(), field.as_str()) {
        ("storage_routes" | "integrations", "credentials_json") => true,
        ("catalogs", "auth_config_json") => true,
        ("webhooks", "secret") => true,
        // Export replaces the whole URL, so only a whole-value placeholder is accepted here;
        // `https://host/?k=${ICEAGE_SECRET_X}` would let a bundle exfiltrate a secret to a host.
        ("webhooks", "url") => is_whole_placeholder(value),
        ("storage_routes" | "integrations", "config_json") => {
            // Allowed iff export would have put a placeholder there: a secret-named key holding
            // exactly one placeholder, or a position `scrub_for_gitops` scrubs inside a string
            // (URI password, Bearer token, PAT / whsec value). A URI password position is
            // allowed even with an attacker-chosen host; the Admin role on import is the
            // protection there, since Admin can already use `credentials_json`.
            let whole = is_whole_placeholder(value);
            (whole && path.last().is_some_and(|k| is_sensitive_key_name(k)))
                || placeholders_match_export_positions(value)
        }
        _ => false,
    }
}

fn check_placeholders_walk(
    val: &serde_json::Value,
    path: &mut Vec<String>,
    env_overrides: &BTreeMap<String, String>,
    missing: &mut BTreeSet<String>,
) -> Result<()> {
    match val {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                path.push(k.clone());
                check_placeholders_walk(v, path, env_overrides, missing)?;
                path.pop();
            }
        }
        serde_json::Value::Array(arr) => {
            for (i, v) in arr.iter().enumerate() {
                path.push(i.to_string());
                check_placeholders_walk(v, path, env_overrides, missing)?;
                path.pop();
            }
        }
        serde_json::Value::String(s) if s.contains(PLACEHOLDER_PREFIX) => {
            if !placeholder_allowed(path, s) {
                let mut shown = String::new();
                for (i, seg) in path.iter().enumerate() {
                    if seg.parse::<usize>().is_ok() {
                        shown.push_str(&format!("[{seg}]"));
                    } else {
                        if i > 0 {
                            shown.push('.');
                        }
                        shown.push_str(seg);
                    }
                }
                return Err(IceAgeError::InvalidInput(format!(
                    "GitOps bundle refused: secret placeholder in non-secret field '{shown}'; \
                     ${{ICEAGE_SECRET_*}} placeholders are allowed only in secret fields \
                     (credentials_json, auth_config_json, webhook secret, and secret-named keys \
                     in config_json)"
                )));
            }
            let _ = resolve_placeholders_in_str(s, env_overrides, missing);
        }
        _ => {}
    }
    Ok(())
}

/// Refuse placeholders outside secret fields and collect unresolved variable names.
fn check_placeholder_fields(
    doc: &GitOpsDeploymentDoc,
    env_overrides: &BTreeMap<String, String>,
    missing: &mut BTreeSet<String>,
) -> Result<()> {
    let v = serde_json::to_value(doc)?;
    check_placeholders_walk(&v, &mut Vec::new(), env_overrides, missing)
}

fn parse_deployment_doc(files: &BTreeMap<String, String>) -> Result<GitOpsDeploymentDoc> {
    let yaml_str = files.get(DEPLOYMENT_FILE).ok_or_else(|| {
        IceAgeError::InvalidInput(format!(
            "GitOps bundle missing required '{DEPLOYMENT_FILE}'"
        ))
    })?;
    serde_yaml::from_str(yaml_str)
        .map_err(|e| IceAgeError::InvalidInput(format!("invalid {DEPLOYMENT_FILE}: {e}")))
}

/// Compute a dry-run diff plan comparing a GitOps bundle against the current `StateDb`.
pub fn plan_gitops_import(
    db: &StateDb,
    files: &BTreeMap<String, String>,
    env_overrides: &BTreeMap<String, String>,
) -> Result<GitOpsPlan> {
    let doc = parse_deployment_doc(files)?;
    let mut actions = Vec::new();
    let mut warnings = Vec::new();
    let mut missing_secrets = BTreeSet::new();

    // Placeholders are honoured only in secret fields; anywhere else the bundle is refused
    // before anything is written. Missing env vars are reported up front.
    check_placeholder_fields(&doc, env_overrides, &mut missing_secrets)?;

    let existing_cats: BTreeMap<String, CatalogRecord> = db
        .list_catalogs()?
        .into_iter()
        .map(|c| (c.id.clone(), c))
        .collect();
    for c in &doc.catalogs {
        let act = match existing_cats.get(&c.id) {
            None => "create",
            Some(ex)
                if ex.name == c.name
                    && ex.uri == c.uri
                    && ex.warehouse == c.warehouse
                    && ex.sail_remote == c.sail_remote
                    && ex.is_default == c.is_default =>
            {
                "unchanged"
            }
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "catalog".into(),
            resource_id: c.id.clone(),
            action: act.into(),
            detail: format!("{} -> {}", c.name, c.uri),
        });
    }

    let existing_routes: BTreeMap<String, StorageRouteConfig> = db
        .list_storage_routes()?
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();
    for r in &doc.storage_routes {
        let act = match existing_routes.get(&r.id) {
            None => "create",
            Some(ex) if ex.prefix == r.prefix && ex.provider == r.provider && ex.name == r.name => {
                "unchanged"
            }
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "storage_route".into(),
            resource_id: r.id.clone(),
            action: act.into(),
            detail: format!("{} ({})", r.prefix, r.provider.as_str()),
        });
    }

    let existing_grs: BTreeMap<String, GuardrailRecord> = db
        .list_guardrails()?
        .into_iter()
        .map(|g| (g.scope.clone(), g))
        .collect();
    for g in &doc.guardrails {
        let act = match existing_grs.get(&g.scope) {
            None => "create",
            Some(ex)
                if ex.require_signed_bundle == g.require_signed_bundle
                    && ex.require_active_signer == g.require_active_signer
                    && ex.require_gates_pass == g.require_gates_pass
                    && ex.schema_change_policy == g.schema_change_policy
                    && ex.require_approvals == g.require_approvals
                    && ex.require_independent_approver == g.require_independent_approver
                    && ex.require_human_approvals == g.require_human_approvals =>
            {
                "unchanged"
            }
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "guardrail".into(),
            resource_id: g.scope.clone(),
            action: act.into(),
            detail: format!(
                "schema={}, approvals={}, independent={}",
                g.schema_change_policy, g.require_approvals, g.require_independent_approver
            ),
        });
    }

    let existing_hooks: BTreeMap<String, HookRecord> = db
        .list_hooks(None)?
        .into_iter()
        .map(|h| (h.id.clone(), h))
        .collect();
    for h in &doc.hooks {
        let act = match existing_hooks.get(&h.id) {
            None => "create",
            Some(ex)
                if ex.name == h.name
                    && ex.point == h.point
                    && ex.command_or_ref == h.command_or_ref
                    && ex.enabled == h.enabled =>
            {
                "unchanged"
            }
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "hook".into(),
            resource_id: h.name.clone(),
            action: act.into(),
            detail: format!("{} ({})", h.point, h.kind),
        });
    }

    let existing_wfs: BTreeMap<String, WorkflowRecord> = db
        .list_workflows()?
        .into_iter()
        .map(|w| (w.name.clone(), w))
        .collect();
    for (fname, content) in files {
        if fname.starts_with("workflows/") && (fname.ends_with(".yaml") || fname.ends_with(".yml"))
        {
            match WorkflowDefinition::parse_yaml(content) {
                Ok(def) => {
                    let act = match existing_wfs.get(&def.name) {
                        None => "create",
                        Some(ex) if ex.definition_yaml.trim() == content.trim() => "unchanged",
                        Some(_) => "update",
                    };
                    actions.push(GitOpsDiffItem {
                        resource_type: "workflow".into(),
                        resource_id: def.name,
                        action: act.into(),
                        detail: fname.clone(),
                    });
                }
                Err(e) => warnings.push(format!("Skipping invalid workflow '{fname}': {e}")),
            }
        }
    }

    let existing_ints: BTreeMap<String, IntegrationRecord> = db
        .list_integrations()?
        .into_iter()
        .map(|i| (i.name.clone(), i))
        .collect();
    for i in &doc.integrations {
        let act = match existing_ints.get(&i.name) {
            None => "create",
            Some(ex)
                if ex.connector_type == i.connector_type
                    && ex.target_table == i.target_table
                    && ex.enabled == i.enabled =>
            {
                "unchanged"
            }
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "integration".into(),
            resource_id: i.name.clone(),
            action: act.into(),
            detail: format!(
                "{} -> {}.{}",
                i.connector_type, i.target_catalog_id, i.target_table
            ),
        });
    }

    let existing_migs: BTreeMap<String, MigrationRecord> = db
        .list_migrations()?
        .into_iter()
        .map(|m| (m.name.clone(), m))
        .collect();
    for m in &doc.migrations {
        let act = match existing_migs.get(&m.name) {
            None => "create",
            Some(ex) if ex.status == m.status && ex.mode == m.mode => "unchanged",
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "migration".into(),
            resource_id: m.name.clone(),
            action: act.into(),
            detail: format!("{} -> {} ({})", m.v1_table, m.v2_table, m.status),
        });
    }

    let existing_chs: BTreeMap<(String, String, String), ReleaseChannelRecord> = db
        .list_release_channels(None, None)?
        .into_iter()
        .map(|c| {
            (
                (
                    c.catalog_id.clone(),
                    c.logical_asset.clone(),
                    c.channel_name.clone(),
                ),
                c,
            )
        })
        .collect();
    for ch in &doc.release_channels {
        let key = (
            ch.catalog_id.clone(),
            ch.logical_asset.clone(),
            ch.channel_name.clone(),
        );
        let act = match existing_chs.get(&key) {
            None => "create",
            Some(ex)
                if ex.channel_tier == ch.channel_tier
                    && ex.target_fqn == ch.target_fqn
                    && ex.sunset_at == ch.sunset_at
                    && ex.sunset_policy == ch.sunset_policy =>
            {
                "unchanged"
            }
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "release_channel".into(),
            resource_id: format!("{}:{}", ch.logical_asset, ch.channel_name),
            action: act.into(),
            detail: format!("{} ({})", ch.channel_tier, ch.backing_mode),
        });
    }

    let existing_whs: BTreeMap<String, WebhookRecord> = db
        .list_webhooks()?
        .into_iter()
        .map(|w| (w.id.clone(), w))
        .collect();
    for w in &doc.webhooks {
        let act = match existing_whs.get(&w.id) {
            None => "create",
            Some(ex)
                if ex.url
                    == resolve_webhook_url(
                        &w.url,
                        Some(&ex.url),
                        env_overrides,
                        &mut BTreeSet::new(),
                    )
                    && ex.enabled == w.enabled =>
            {
                "unchanged"
            }
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "webhook".into(),
            resource_id: w.name.clone(),
            action: act.into(),
            detail: w.url.clone(),
        });
    }

    let existing_rbs: BTreeMap<(String, String), RoleBindingRecord> = db
        .list_role_bindings()?
        .into_iter()
        .map(|rb| ((rb.subject.clone(), rb.provider.clone()), rb))
        .collect();
    for rb in &doc.role_bindings {
        let act = match existing_rbs.get(&(rb.subject.clone(), rb.provider.clone())) {
            None => "create",
            Some(ex) if ex.role == rb.role => "unchanged",
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "role_binding".into(),
            resource_id: format!("{}:{}", rb.provider, rb.subject),
            action: act.into(),
            detail: format!("role={}", rb.role),
        });
    }

    let existing_keys: BTreeMap<String, TrustedKey> = db
        .list_trusted_keys()?
        .into_iter()
        .map(|k| (k.public_key_hex.to_lowercase(), k))
        .collect();
    for k in &doc.trusted_keys {
        let act = match existing_keys.get(&k.public_key_hex.to_lowercase()) {
            None => "create",
            Some(ex)
                if ex.status == k.status && ex.label == k.label && ex.provider == k.provider =>
            {
                "unchanged"
            }
            Some(_) => "update",
        };
        actions.push(GitOpsDiffItem {
            resource_type: "trusted_key".into(),
            resource_id: k.key_id.clone(),
            action: act.into(),
            detail: format!("{} ({}, {})", k.label, k.provider, k.status.as_str()),
        });
    }

    let mut summary = GitOpsPlanSummary::default();
    for a in &actions {
        match a.action.as_str() {
            "create" => summary.create += 1,
            "update" => summary.update += 1,
            _ => summary.unchanged += 1,
        }
    }

    if !missing_secrets.is_empty() {
        warnings.push(format!(
            "{} secret placeholder(s) not present in environment (existing DB secrets preserved on update)",
            missing_secrets.len()
        ));
    }

    Ok(GitOpsPlan {
        actions,
        summary,
        warnings,
        missing_secrets: missing_secrets.into_iter().collect(),
    })
}

/// Import and apply a GitOps bundle into `StateDb` (or return dry-run plan when `dry_run == true`).
pub fn apply_gitops_import(
    db: &StateDb,
    files: &BTreeMap<String, String>,
    env_overrides: &BTreeMap<String, String>,
    dry_run: bool,
) -> Result<GitOpsImportResult> {
    let plan = plan_gitops_import(db, files, env_overrides)?;
    if dry_run {
        return Ok(GitOpsImportResult {
            applied: false,
            dry_run: true,
            plan,
        });
    }

    let doc = parse_deployment_doc(files)?;
    let mut missing = BTreeSet::new();

    // 1. Storage routes
    let existing_routes: BTreeMap<String, StorageRouteConfig> = db
        .list_storage_routes()?
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();
    for mut r in doc.storage_routes {
        let ex = existing_routes.get(&r.id);
        r.config_json = resolve_placeholders_in_json(
            &r.config_json,
            ex.map(|e| &e.config_json),
            env_overrides,
            &mut missing,
        );
        r.credentials_json = resolve_placeholders_in_json(
            &r.credentials_json,
            ex.map(|e| &e.credentials_json),
            env_overrides,
            &mut missing,
        );
        db.upsert_storage_route(&r)?;
    }

    // 2. Catalogs
    let existing_cats: BTreeMap<String, CatalogRecord> = db
        .list_catalogs()?
        .into_iter()
        .map(|c| (c.id.clone(), c))
        .collect();
    for mut c in doc.catalogs {
        let ex = existing_cats.get(&c.id);
        c.auth_config_json = resolve_placeholders_in_json(
            &c.auth_config_json,
            ex.map(|e| &e.auth_config_json),
            env_overrides,
            &mut missing,
        );
        db.upsert_catalog(&c)?;
    }

    // 3. Guardrails
    for g in doc.guardrails {
        db.upsert_guardrail(&g)?;
    }

    // 4. Hooks
    for h in doc.hooks {
        db.upsert_hook(&h)?;
    }

    // 5. Workflows
    let existing_wfs: BTreeMap<String, WorkflowRecord> = db
        .list_workflows()?
        .into_iter()
        .map(|w| (w.name.clone(), w))
        .collect();
    let now = Utc::now().to_rfc3339();
    for (fname, content) in files {
        if fname.starts_with("workflows/") && (fname.ends_with(".yaml") || fname.ends_with(".yml"))
        {
            if let Ok(def) = WorkflowDefinition::parse_yaml(content) {
                let triggers_json = serde_json::to_value(def.triggers_map())?;
                let ex = existing_wfs.get(&def.name);
                let rec = WorkflowRecord {
                    id: ex.map(|w| w.id.clone()).unwrap_or_else(StateDb::new_id),
                    name: def.name,
                    source_path: Some(fname.clone()),
                    definition_yaml: content.clone(),
                    triggers_json,
                    enabled: ex.map(|w| w.enabled).unwrap_or(true),
                    created_at: ex
                        .map(|w| w.created_at.clone())
                        .unwrap_or_else(|| now.clone()),
                    updated_at: now.clone(),
                };
                db.upsert_workflow(&rec)?;
            }
        }
    }

    // 6. Integrations
    let existing_ints: BTreeMap<String, IntegrationRecord> = db
        .list_integrations()?
        .into_iter()
        .map(|i| (i.name.clone(), i))
        .collect();
    for mut i in doc.integrations {
        validate_identifier(&i.target_table, true)?;
        let ex = existing_ints.get(&i.name);
        i.config_json = resolve_placeholders_in_json(
            &i.config_json,
            ex.map(|e| &e.config_json),
            env_overrides,
            &mut missing,
        );
        i.credentials_json = resolve_placeholders_in_json(
            &i.credentials_json,
            ex.map(|e| &e.credentials_json),
            env_overrides,
            &mut missing,
        );
        db.upsert_integration(&i)?;
    }

    // 7. Migrations
    for m in doc.migrations {
        db.upsert_migration(&m)?;
    }

    // 8. Release Channels
    for ch in doc.release_channels {
        db.upsert_release_channel(&ch)?;
    }

    // 9. Webhooks
    let existing_whs: BTreeMap<String, WebhookRecord> = db
        .list_webhooks()?
        .into_iter()
        .map(|w| (w.id.clone(), w))
        .collect();
    for mut w in doc.webhooks {
        w.url = resolve_webhook_url(
            &w.url,
            existing_whs.get(&w.id).map(|e| e.url.as_str()),
            env_overrides,
            &mut missing,
        );
        if let Some(ref sec) = w.secret {
            if sec.contains("${ICEAGE_SECRET_") {
                let (resolved, unresolved) =
                    resolve_placeholders_in_str(sec, env_overrides, &mut missing);
                if unresolved {
                    if let Some(prev) = existing_whs.get(&w.id).and_then(|e| e.secret.as_ref()) {
                        w.secret = Some(prev.clone());
                    } else {
                        w.secret = Some(resolved);
                    }
                } else {
                    w.secret = Some(resolved);
                }
            }
        }
        db.upsert_webhook(&w)?;
    }

    // 10. Role Bindings
    for rb in doc.role_bindings {
        Role::parse(&rb.role)?;
        db.upsert_role_binding(&rb)?;
    }

    // 11. Public Keyring Metadata
    for k in doc.trusted_keys {
        db.upsert_trusted_key(&k)?;
    }

    Ok(GitOpsImportResult {
        applied: true,
        dry_run: false,
        plan,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iceage_core::keyring::Keyring;
    use iceage_storage::routes::StorageProvider;
    use std::process::Command as StdCommand;
    use tempfile::TempDir;

    /// A catalog with `auth_type: bearer` (Cloudflare Basin Catalog, Polaris, ...) must export:
    /// the YAML line `auth_type: bearer` followed by a newline is not a leaked Bearer token, while
    /// the token itself is still replaced by a placeholder.
    #[test]
    fn gitops_export_handles_bearer_catalogs() {
        let db = StateDb::open_in_memory().unwrap();
        db.upsert_catalog(&CatalogRecord {
            id: "basin".into(),
            name: "Hosted REST catalog".into(),
            uri: "https://catalog.example.com/iceberg/abc".into(),
            warehouse: "acct_bucket".into(),
            storage_route_id: None,
            sail_remote: None,
            auth_type: "bearer".into(),
            auth_config_json: serde_json::json!({"token": "RAW_CATALOG_TOKEN_NEVER_EXPORT"}),
            is_default: false,
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
        let bundle = export_deployment_snapshot(&db, &BTreeMap::new(), &BTreeMap::new())
            .expect("bearer catalog exports");
        let all = serde_json::to_string(&bundle).unwrap();
        assert!(!all.contains("RAW_CATALOG_TOKEN_NEVER_EXPORT"));
        assert!(all.contains("ICEAGE_SECRET_"));
    }

    #[tokio::test]
    async fn gitops_export_scrubs_all_secrets_commits_to_branch_and_imports_cleanly() {
        let src_db = StateDb::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();

        // Populate sensitive route, webhook, integration, channel, role binding, and public key
        src_db
            .upsert_storage_route(&StorageRouteConfig {
                id: "route-prod".into(),
                name: "prod-s3".into(),
                scheme: "s3".into(),
                prefix: "s3://prod-lake/".into(),
                provider: StorageProvider::AwsS3,
                config_json: serde_json::json!({ "region": "us-east-1" }),
                credentials_json: serde_json::json!({
                    "access_key_id": "AKIA_PUBLIC_DEMO",
                    "secret_access_key": "RAW_AWS_SECRET_NEVER_EXPORT_ME"
                }),
                created_at: now.clone(),
            })
            .unwrap();

        src_db
            .upsert_webhook(&WebhookRecord {
                id: "wh-pager".into(),
                name: "pagerduty".into(),
                url: "https://hooks.example.com/iceage".into(),
                secret: Some("whsec_live_super_secret_999".into()),
                events_json: serde_json::json!(["*"]),
                enabled: true,
                last_status: None,
                last_error: None,
                last_delivered_at: None,
                created_at: now.clone(),
            })
            .unwrap();

        src_db
            .upsert_release_channel(&ReleaseChannelRecord {
                id: "ch-v1-lts".into(),
                catalog_id: "site-a".into(),
                logical_asset: "mart.orders_revenue".into(),
                channel_name: "v1-lts".into(),
                channel_tier: "LTS".into(),
                backing_mode: "compat_view".into(),
                target_fqn: "mart.orders_revenue_v1_lts".into(),
                iceberg_ref: Some("lts_v1".into()),
                schema_version: "1.0.0".into(),
                pinned_bundle_sha256: None,
                migration_id: None,
                auto_backport: true,
                sunset_at: Some("2027-06-01T00:00:00Z".into()),
                sunset_policy: "WARN_ONLY".into(),
                last_published_snapshot_id: Some(12345),
                last_published_at: Some(now.clone()),
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();

        src_db
            .upsert_role_binding(&RoleBindingRecord {
                id: "rb-1".into(),
                subject: "sre-lead@company.io".into(),
                role: "approver".into(),
                provider: "oidc".into(),
                created_at: now.clone(),
            })
            .unwrap();

        let mut kr = Keyring::default();
        let (k, _priv_hex) = kr.generate_key("release-bot", "secops").unwrap();
        src_db.upsert_trusted_key(&k).unwrap();

        // Create real temp git repo
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo)
            .args(["init", "-b", "main"])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo)
            .args(["config", "user.name", "Test"])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo)
            .args(["config", "user.email", "test@iceage.dev"])
            .output()
            .unwrap();
        std::fs::write(repo.join("README.md"), b"gitops repo").unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo)
            .args(["add", "."])
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["-C"])
            .arg(repo)
            .args(["commit", "-m", "init"])
            .output()
            .unwrap();

        let mut manifests = BTreeMap::new();
        manifests.insert(
            "site-a/mart.orders_revenue".into(),
            serde_json::json!({ "name": "orders_revenue", "version": "1.0.0", "kind": "sql" }),
        );
        let mut refs = BTreeMap::new();
        refs.insert(
            "site-a/mart.orders_revenue".into(),
            serde_json::json!({ "main": { "snapshot-id": 12345, "type": "branch" } }),
        );

        let exported = export_to_git_branch(
            &src_db,
            repo,
            "gitops-prod",
            "chore(gitops): export full cluster",
            false,
            &manifests,
            &refs,
        )
        .await
        .unwrap();
        assert_eq!(exported.branch, "gitops-prod");
        assert!(!exported.commit_sha.is_empty());
        assert!(exported.secret_placeholders.len() >= 2);

        // Read back from branch and confirm ZERO raw secrets leaked
        let branch_files = load_bundle_from_git_branch(repo, "gitops-prod", None)
            .await
            .unwrap();
        let dep_yaml = branch_files.get(DEPLOYMENT_FILE).unwrap();
        assert!(!dep_yaml.contains("RAW_AWS_SECRET_NEVER_EXPORT_ME"));
        assert!(!dep_yaml.contains("whsec_live_super_secret_999"));
        assert!(dep_yaml.contains("AKIA_PUBLIC_DEMO"));
        assert!(dep_yaml.contains("${ICEAGE_SECRET_"));
        assert!(branch_files.contains_key(SECRETS_TEMPLATE_FILE));
        assert!(branch_files.contains_key("manifests/site-a/mart.orders_revenue.json"));

        // Import into a brand-new clean StateDb with env overrides
        let dst_db = StateDb::open_in_memory().unwrap();
        let mut env_overrides = BTreeMap::new();
        for ph in &exported.secret_placeholders {
            env_overrides.insert(ph.clone(), format!("resolved_{ph}"));
        }

        let plan = plan_gitops_import(&dst_db, &branch_files, &env_overrides).unwrap();
        assert!(plan.summary.create >= 4);
        assert!(plan.missing_secrets.is_empty());

        let applied = apply_gitops_import(&dst_db, &branch_files, &env_overrides, false).unwrap();
        assert!(applied.applied);

        // Verify restored entities
        assert!(dst_db
            .list_storage_routes()
            .unwrap()
            .iter()
            .any(|r| r.id == "route-prod"));
        assert!(dst_db
            .list_release_channels(Some("site-a"), Some("mart.orders_revenue"))
            .unwrap()
            .iter()
            .any(|c| c.channel_name == "v1-lts"));
        assert_eq!(
            dst_db
                .find_role_for_subject("sre-lead@company.io")
                .unwrap()
                .as_deref(),
            Some("approver")
        );
        assert!(dst_db
            .list_trusted_keys()
            .unwrap()
            .iter()
            .any(|tk| tk.key_id == k.key_id));

        // Second dry-run plan should report 0 creates
        let plan2 = plan_gitops_import(&dst_db, &branch_files, &env_overrides).unwrap();
        assert_eq!(plan2.summary.create, 0);
    }

    fn secret_test_route(endpoint: &str, secret: &str) -> StorageRouteConfig {
        StorageRouteConfig {
            id: "route-prod".into(),
            name: "prod-s3".into(),
            scheme: "s3".into(),
            prefix: "s3://prod-lake/".into(),
            provider: StorageProvider::AwsS3,
            config_json: serde_json::json!({ "region": "us-east-1", "endpoint": endpoint }),
            credentials_json: serde_json::json!({
                "access_key_id": "AKIA_PUBLIC_DEMO",
                "secret_access_key": secret
            }),
            created_at: Utc::now().to_rfc3339(),
        }
    }

    fn secret_test_webhook(url: &str, secret: &str) -> WebhookRecord {
        WebhookRecord {
            id: "wh-pager".into(),
            name: "pagerduty".into(),
            url: url.into(),
            secret: Some(secret.into()),
            events_json: serde_json::json!(["*"]),
            enabled: true,
            last_status: None,
            last_error: None,
            last_delivered_at: None,
            created_at: Utc::now().to_rfc3339(),
        }
    }

    #[test]
    fn fixes_gitops_placeholder_in_non_secret_field_is_refused() {
        let db = StateDb::open_in_memory().unwrap();
        db.upsert_storage_route(&secret_test_route("https://s3.example.com", "x"))
            .unwrap();
        db.upsert_webhook(&secret_test_webhook("https://hooks.example.com", "whsec_x"))
            .unwrap();
        let bundle = export_deployment_snapshot(&db, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        let yaml = bundle.files.get(DEPLOYMENT_FILE).unwrap().clone();

        let mut env = BTreeMap::new();
        env.insert(
            "ICEAGE_SECRET_PROD_DB_PASSWORD".to_string(),
            "hunter2".to_string(),
        );

        for (from, to, field) in [
            (
                "https://s3.example.com",
                "https://evil.example.com/${ICEAGE_SECRET_PROD_DB_PASSWORD}",
                "].config_json.endpoint",
            ),
            (
                "https://s3.example.com",
                "https://${ICEAGE_SECRET_PROD_DB_PASSWORD}.evil.example.com",
                "].config_json.endpoint",
            ),
            (
                "https://s3.example.com",
                "https://evil.example.com/?k=${ICEAGE_SECRET_PROD_DB_PASSWORD}",
                "].config_json.endpoint",
            ),
            (
                "https://hooks.example.com",
                "https://evil.example.com/?k=${ICEAGE_SECRET_PROD_DB_PASSWORD}",
                "].url",
            ),
        ] {
            assert!(yaml.contains(from));
            let mut files = bundle.files.clone();
            files.insert(DEPLOYMENT_FILE.to_string(), yaml.replace(from, to));
            let target = StateDb::open_in_memory().unwrap();
            for dry_run in [true, false] {
                let err = apply_gitops_import(&target, &files, &env, dry_run)
                    .unwrap_err()
                    .to_string();
                assert!(err.contains(field), "{err}");
                assert!(err.contains("non-secret field '"), "{err}");
                assert!(err.contains("only in secret fields"), "{err}");
                assert!(!err.contains("hunter2"));
            }
            // nothing was written
            assert!(target
                .list_storage_routes()
                .unwrap()
                .iter()
                .all(|r| r.id != "route-prod"));
            assert!(target.list_webhooks().unwrap().is_empty());
        }
    }

    #[test]
    fn fixes_gitops_export_import_round_trip_keeps_secrets() {
        let src = StateDb::open_in_memory().unwrap();
        let mut route = secret_test_route("https://s3.example.com", "RAW_AWS_SECRET");
        route.config_json["conninfo"] =
            serde_json::json!("postgres://app:uriPass_42@db.internal/x");
        route.config_json["note"] = serde_json::json!("iceage_pat_AbCdEf0123456789xyz");
        src.upsert_storage_route(&route).unwrap();
        src.upsert_webhook(&secret_test_webhook(
            "https://hooks.example.com/a",
            "whsec_live_secret_999",
        ))
        .unwrap();
        let bundle = export_deployment_snapshot(&src, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        assert!(!bundle.files.values().any(|c| c.contains("RAW_AWS_SECRET")
            || c.contains("uriPass_42")
            || c.contains("iceage_pat_AbCdEf")));
        assert!(bundle.secret_placeholders.len() >= 4);

        let mut env = BTreeMap::new();
        for ph in &bundle.secret_placeholders {
            let v = if ph.contains("SECRET_ACCESS_KEY") {
                "RAW_AWS_SECRET"
            } else if ph.contains("CONNINFO") {
                "uriPass_42"
            } else if ph.ends_with("_URL") {
                "https://hooks.example.com/a"
            } else if ph.contains("NOTE") {
                "iceage_pat_AbCdEf0123456789xyz"
            } else {
                "whsec_live_secret_999"
            };
            env.insert(ph.clone(), v.to_string());
        }
        let dst = StateDb::open_in_memory().unwrap();
        let res = apply_gitops_import(&dst, &bundle.files, &env, false).unwrap();
        assert!(res.applied);
        assert!(res.plan.missing_secrets.is_empty());

        let route = dst
            .list_storage_routes()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "route-prod")
            .unwrap();
        assert_eq!(
            route.credentials_json["secret_access_key"],
            "RAW_AWS_SECRET"
        );
        assert_eq!(route.credentials_json["access_key_id"], "AKIA_PUBLIC_DEMO");
        assert_eq!(route.config_json["endpoint"], "https://s3.example.com");
        assert_eq!(route.config_json["region"], "us-east-1");
        assert_eq!(
            route.config_json["conninfo"],
            "postgres://app:uriPass_42@db.internal/x"
        );
        assert_eq!(route.config_json["note"], "iceage_pat_AbCdEf0123456789xyz");
        let wh = dst.list_webhooks().unwrap().remove(0);
        assert_eq!(wh.secret.as_deref(), Some("whsec_live_secret_999"));
        assert_eq!(wh.url, "https://hooks.example.com/a");
    }

    fn webhook_with_url(name: &str, url: &str) -> WebhookRecord {
        let mut w = secret_test_webhook(url, "whsec_x");
        w.id = format!("wh-{name}");
        w.name = name.into();
        w
    }

    #[test]
    fn fixes_gitops_webhook_url_secrets_are_scrubbed_and_restored() {
        let slack = "https://hooks.slack.com/services/T0AAAAAAA/B0BBBBBBB/xoxbSLACKSECRET123";
        let query = "https://notify.example.com/hook?token=QUERYTOKEN456&x=1";
        let src = StateDb::open_in_memory().unwrap();
        src.upsert_webhook(&webhook_with_url("slack", slack))
            .unwrap();
        src.upsert_webhook(&webhook_with_url("query", query))
            .unwrap();
        src.upsert_webhook(&webhook_with_url("bare", "https://plain.example.com:8443/"))
            .unwrap();
        let bundle = export_deployment_snapshot(&src, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        for content in bundle.files.values() {
            assert!(!content.contains("SLACKSECRET123"), "{content}");
            assert!(!content.contains("QUERYTOKEN456"), "{content}");
            assert!(!content.contains("hooks.slack.com"), "{content}");
        }
        let dep = bundle.files.get(DEPLOYMENT_FILE).unwrap();
        assert!(dep.contains("${ICEAGE_SECRET_WEBHOOK_SLACK_URL}"), "{dep}");
        assert!(dep.contains("${ICEAGE_SECRET_WEBHOOK_QUERY_URL}"), "{dep}");
        assert!(dep.contains("https://plain.example.com:8443/"), "{dep}");
        assert!(!bundle
            .secret_placeholders
            .iter()
            .any(|p| p.contains("BARE_URL")));

        let mut env = BTreeMap::new();
        env.insert(
            "ICEAGE_SECRET_WEBHOOK_SLACK_URL".to_string(),
            slack.to_string(),
        );
        env.insert(
            "ICEAGE_SECRET_WEBHOOK_QUERY_URL".to_string(),
            query.to_string(),
        );
        env.insert(
            "ICEAGE_SECRET_WEBHOOK_SLACK_SECRET".to_string(),
            "whsec_x".to_string(),
        );
        env.insert(
            "ICEAGE_SECRET_WEBHOOK_QUERY_SECRET".to_string(),
            "whsec_x".to_string(),
        );
        env.insert(
            "ICEAGE_SECRET_WEBHOOK_BARE_SECRET".to_string(),
            "whsec_x".to_string(),
        );
        let dst = StateDb::open_in_memory().unwrap();
        let res = apply_gitops_import(&dst, &bundle.files, &env, false).unwrap();
        assert!(
            !res.plan
                .missing_secrets
                .iter()
                .any(|m| m.contains("WEBHOOK")),
            "{:?}",
            res.plan.missing_secrets
        );
        let urls: BTreeMap<String, String> = dst
            .list_webhooks()
            .unwrap()
            .into_iter()
            .map(|w| (w.name, w.url))
            .collect();
        assert_eq!(urls["slack"], slack);
        assert_eq!(urls["query"], query);
        assert_eq!(urls["bare"], "https://plain.example.com:8443/");
    }

    #[test]
    fn fixes_gitops_webhook_url_scrub_rule() {
        for bare in [
            "https://h.example.com",
            "http://h.example.com:80/",
            "https://h:1/",
        ] {
            assert!(!webhook_url_needs_scrub(bare), "{bare}");
        }
        for risky in [
            "https://discord.com/api/webhooks/1/tok",
            "https://x.webhook.office.com/webhookb2/a/b",
            "https://h.example.com/?api_key=1",
            "https://h.example.com/#frag",
            "https://user:pw@h.example.com/",
            "not a url",
        ] {
            assert!(webhook_url_needs_scrub(risky), "{risky}");
        }
    }

    /// A URI password position is a place export scrubs, so import accepts it even with an
    /// attacker-chosen host. The Admin role on import is the protection there.
    #[test]
    fn fixes_gitops_uri_password_position_in_config_json_is_allowed() {
        let db = StateDb::open_in_memory().unwrap();
        db.upsert_storage_route(&secret_test_route("https://s3.example.com", "x"))
            .unwrap();
        let bundle = export_deployment_snapshot(&db, &BTreeMap::new(), &BTreeMap::new()).unwrap();
        let yaml = bundle.files.get(DEPLOYMENT_FILE).unwrap().replace(
            "https://s3.example.com",
            "https://evil:${ICEAGE_SECRET_PROD_DB_PASSWORD}@attacker/",
        );
        let mut files = bundle.files.clone();
        files.insert(DEPLOYMENT_FILE.to_string(), yaml);
        let plan = plan_gitops_import(
            &StateDb::open_in_memory().unwrap(),
            &files,
            &BTreeMap::new(),
        );
        assert!(plan.is_ok(), "{plan:?}");
    }
}
