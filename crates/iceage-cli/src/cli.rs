use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "iceage",
    version,
    about = "IceAge — Git-style CI/CD, governance, lineage, and polyglot execution for Apache Iceberg"
)]
pub struct Cli {
    /// Active Iceberg catalog ID (e.g. site-a, site-b)
    #[arg(long, global = true, env = "ICEAGE_CATALOG", default_value = "site-a")]
    pub catalog: String,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    pub json: bool,

    /// Path to local SQLite state database (defaults to $ICEAGE_DATA_DIR/.iceage/state.db)
    #[arg(long, global = true, env = "ICEAGE_STATE_DB")]
    pub state_db: Option<PathBuf>,

    /// Optional remote `iceage serve` HTTP base URL (e.g. http://127.0.0.1:18095)
    #[arg(long, global = true, env = "ICEAGE_API_URL")]
    pub api_url: Option<String>,

    /// Optional Personal Access Token for remote API authentication (iceage_pat_...)
    #[arg(long, global = true, env = "ICEAGE_API_TOKEN")]
    pub token: Option<String>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Summary of catalogs, storage routes, tables, active holds, open PRs, alerts, and health score
    Status,

    /// Reconstructed Git-style Iceberg snapshot DAG + Puffin code versions + signer status
    Log(LogArgs),

    /// Code diff, schema diff, and LakeSail EXCEPT ALL / Arrow row diff between two refs or snapshots
    Diff(DiffArgs),

    /// Single/multi-table Data PR & A/B branch management
    Pr {
        #[command(subcommand)]
        action: PrCommands,
    },

    /// 1-commit rollback restoring data rows and attached Puffin code together
    Revert(RevertArgs),

    /// Dual-version (v1 + v2) compatibility-view & dual-table migrations with sunset tracking
    Migrate {
        #[command(subcommand)]
        action: MigrateCommands,
    },

    /// Execute a SQL/WASM/exec bundle or declarative CI/CD workflow
    Run(RunArgs),

    /// Shorthand to run one (or all enabled) data integrations immediately
    Sync(SyncArgs),

    /// Configure & run object-store / Postgres / MySQL / HTTP data integrations
    Integrations {
        #[command(subcommand)]
        action: IntegrationCommands,
    },

    /// View or recompute Asset Health scores (freshness, quality, contract, maintenance)
    Health(HealthArgs),

    /// Manage and evaluate branch-protection guardrails
    Guardrails {
        #[command(subcommand)]
        action: GuardrailCommands,
    },

    /// Manage pre-build, pre-merge, post-merge, pre-rollback, and post-rollback hooks
    Hooks {
        #[command(subcommand)]
        action: HookCommands,
    },

    /// Manage alert inbox & HTTP webhooks
    Alerts {
        #[command(subcommand)]
        action: AlertCommands,
    },

    /// Ed25519 keyring management (ACTIVE, HISTORICAL_VERIFY_ONLY, REVOKED)
    Keys {
        #[command(subcommand)]
        action: KeyCommands,
    },

    /// Manage and invoke plugins (e.g. dbt-iceage)
    Plugins {
        #[command(subcommand)]
        action: PluginCommands,
    },

    /// Software-style LTS & release channels with consumer telemetry and backports
    Channels {
        #[command(subcommand)]
        action: ChannelCommands,
    },

    /// Declarative secret-scrubbed GitOps export, diff/plan, and import
    Gitops {
        #[command(subcommand)]
        action: GitopsCommands,
    },

    /// Inspect and verify the tamper-evident hash-chained audit log
    Audit {
        #[command(subcommand)]
        action: AuditCommands,
    },

    /// Demo scenario helpers (e.g. multi-branch + LTS channels + GitOps seed)
    Demo {
        #[command(subcommand)]
        action: DemoCommands,
    },

    /// Start the Axum REST API + embedded React Web UI + background scheduler daemon
    Serve(ServeArgs),
}

#[derive(Debug, Args)]
pub struct LogArgs {
    /// Table FQN (e.g. story.anomalies)
    pub table_fqn: String,
    /// Maximum number of commits to show
    #[arg(long, default_value_t = 25)]
    pub limit: usize,
    /// Include linked Git repository commit history if available
    #[arg(long)]
    pub with_git: bool,
}

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// Table FQN
    pub table_fqn: String,
    /// Base branch ref or snapshot ID
    #[arg(long)]
    pub base: String,
    /// Head branch ref or snapshot ID
    #[arg(long)]
    pub head: String,
    /// Max sample diff rows to display
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
}

#[derive(Debug, Subcommand)]
pub enum PrCommands {
    /// List pull requests
    List {
        #[arg(long)]
        status: Option<String>,
    },
    /// Open a Data PR from a bundle directory, connected Git repo, or inline code
    Open(PrOpenArgs),
    /// Show detailed PR diff, workflow checks, and blast radius
    Show {
        /// PR ID or number
        id: String,
    },
    /// Approve a PR
    Approve {
        /// PR ID or number
        id: String,
        #[arg(long, default_value = "cli-reviewer")]
        approver: String,
    },
    /// Fast-forward merge a PR onto main (enforces guardrails + pre/post-merge hooks)
    Merge {
        /// PR ID or number
        id: String,
    },
    /// Rebuild the PR branch on top of current main (use when main moved after the PR was built)
    UpdateBranch {
        /// PR ID or number
        id: String,
    },
    /// Rebuild the PR branch on current main and re-run its checks
    Recheck {
        /// PR ID or number
        id: String,
    },
    /// Close or reject a PR and drop its ephemeral branch
    Close {
        /// PR ID or number
        id: String,
        #[arg(long)]
        reject: bool,
    },
    /// Open A/B candidate trial PRs across multiple bundle directories
    Ab(PrAbArgs),
}

#[derive(Debug, Args)]
pub struct PrOpenArgs {
    /// PR title
    #[arg(long, default_value = "Data Pull Request")]
    pub title: String,
    /// PR description
    #[arg(long, default_value = "")]
    pub description: String,
    /// Target table FQN (overrides manifest.target when single-table)
    #[arg(long)]
    pub target: Option<String>,
    /// Local bundle directory containing manifest.json
    #[arg(long)]
    pub bundle: Option<PathBuf>,
    /// Package from connected Git repo (<repo_id_or_name>:<git_ref>)
    #[arg(long)]
    pub from_git: Option<String>,
    /// Subpath inside Git repo
    #[arg(long)]
    pub subpath: Option<String>,
    /// Optional branch name override
    #[arg(long)]
    pub branch: Option<String>,
    /// Ed25519 signing key ID (defaults to first ACTIVE key)
    #[arg(long)]
    pub signing_key: Option<String>,
    /// Inline bundle kind (sql|wasm|exec)
    #[arg(long)]
    pub kind: Option<String>,
    /// Inline exec runtime (python|node|bash)
    #[arg(long)]
    pub runtime: Option<String>,
    /// Inline entrypoint filename
    #[arg(long)]
    pub entrypoint: Option<String>,
    /// Inline code string
    #[arg(long)]
    pub code: Option<String>,
    /// Inline bundle version
    #[arg(long, default_value = "1.0.0")]
    pub version: String,
    /// PR author
    #[arg(long, default_value = "cli-user")]
    pub author: String,
    /// Enforce bit-for-bit reproducibility check post-merge
    #[arg(long)]
    pub check_reproduces: bool,
}

#[derive(Debug, Args)]
pub struct PrAbArgs {
    /// Title prefix for A/B candidates
    #[arg(long, default_value = "A/B Trial")]
    pub title: String,
    /// Target table FQN
    #[arg(long)]
    pub target: Option<String>,
    /// Bundle directories to compare as A/B candidates
    #[arg(long, value_delimiter = ',', required = true)]
    pub bundles: Vec<PathBuf>,
    /// Ed25519 signing key ID
    #[arg(long)]
    pub signing_key: Option<String>,
    /// Author name
    #[arg(long, default_value = "cli-user")]
    pub author: String,
}

#[derive(Debug, Args)]
pub struct RevertArgs {
    /// Table FQN (optional if --run is provided)
    pub table_fqn: Option<String>,
    /// Target snapshot ID to revert to (defaults to prior code snapshot)
    #[arg(long)]
    pub snapshot: Option<i64>,
    /// Revert all tables belonging to multi-table run ID
    #[arg(long)]
    pub run: Option<String>,
    /// Apply table-code.hold=true after revert (default true)
    #[arg(long, default_value_t = true, action = clap::ArgAction::SetTrue)]
    pub hold: bool,
    /// Do not set table-code.hold=true after revert
    #[arg(long)]
    pub no_hold: bool,
}

#[derive(Debug, Subcommand)]
pub enum MigrateCommands {
    /// List dual-version migrations
    List,
    /// Create a compatibility view or dual-table migration
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        v1: String,
        #[arg(long)]
        v2: String,
        #[arg(long)]
        compat_view: Option<String>,
        #[arg(long, default_value = "compat_view")]
        mode: String,
        #[arg(long)]
        sunset: Option<String>,
        #[arg(long)]
        notes: Option<String>,
    },
    /// Advance migration lifecycle status
    Advance {
        id: String,
        #[arg(long)]
        status: Option<String>,
    },
    /// Retire migration and drop compatibility view
    Retire { id: String },
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Bundle directory path or table FQN
    pub bundle_dir_or_table: Option<String>,
    /// Ephemeral Iceberg branch name to build onto
    #[arg(long)]
    pub branch: Option<String>,
    /// Package and run from Git repo (<repo_id_or_name>:<git_ref>)
    #[arg(long)]
    pub from_git: Option<String>,
    /// Subpath inside Git repo
    #[arg(long)]
    pub subpath: Option<String>,
    /// Trigger a declarative CI/CD workflow by ID or name
    #[arg(long)]
    pub workflow: Option<String>,
    /// Ed25519 signing key ID
    #[arg(long)]
    pub signing_key: Option<String>,
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// Integration ID or name (runs all enabled integrations if omitted)
    pub integration: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum IntegrationCommands {
    /// List configured data integrations
    List,
    /// Add or update a data integration connector
    Add {
        #[arg(long)]
        name: String,
        #[arg(long)]
        connector: String,
        #[arg(long)]
        target: String,
        #[arg(long, default_value = "{}")]
        config: String,
        #[arg(long, default_value = "{}")]
        credentials: String,
        #[arg(long, default_value = "append")]
        write_mode: String,
        #[arg(long)]
        schedule: Option<String>,
        #[arg(long)]
        no_downstream: bool,
    },
    /// Execute a data integration immediately
    Run { id: String },
    /// Show sync run history for an integration
    History { id: String },
}

#[derive(Debug, Args)]
pub struct HealthArgs {
    /// Optional table FQN for detailed health breakdown
    pub table_fqn: Option<String>,
    /// Re-evaluate asset health across the active catalog now
    #[arg(long)]
    pub eval: bool,
}

#[derive(Debug, Subcommand)]
pub enum GuardrailCommands {
    /// List configured guardrail policies
    List,
    /// Set or update a guardrail policy
    Set {
        #[arg(long, default_value = "global")]
        scope: String,
        #[arg(long)]
        require_signed: Option<bool>,
        #[arg(long)]
        require_active_signer: Option<bool>,
        #[arg(long)]
        require_gates: Option<bool>,
        #[arg(long)]
        schema_policy: Option<String>,
        #[arg(long)]
        max_row_delta: Option<f64>,
        #[arg(long)]
        require_git_clean: Option<bool>,
        #[arg(long)]
        max_branch_age: Option<i64>,
        #[arg(long)]
        require_approvals: Option<i64>,
        #[arg(long)]
        require_independent_approver: Option<bool>,
    },
    /// Check guardrails against a PR ID or number
    Check { pr_id: String },
}

#[derive(Debug, Subcommand)]
pub enum HookCommands {
    /// List lifecycle hooks
    List {
        #[arg(long)]
        point: Option<String>,
    },
    /// Add a lifecycle hook
    Add {
        #[arg(long)]
        name: String,
        #[arg(long)]
        point: String,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        command: String,
        #[arg(long, default_value = "global")]
        scope: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        critical: bool,
        #[arg(long, default_value_t = 60)]
        timeout: i64,
    },
    /// Remove a lifecycle hook by ID
    Remove { id: String },
    /// Execute/test a lifecycle hook
    Test {
        id: String,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        branch: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AlertCommands {
    /// List alerts
    List {
        #[arg(long)]
        status: Option<String>,
    },
    /// Acknowledge an alert
    Ack { id: String },
    /// Resolve an alert
    Resolve { id: String },
    /// List (or manage) configured HTTP webhooks
    Webhooks {
        #[arg(long)]
        add_name: Option<String>,
        #[arg(long)]
        add_url: Option<String>,
        #[arg(long)]
        secret: Option<String>,
        #[arg(long, value_delimiter = ',')]
        events: Vec<String>,
        #[arg(long)]
        remove_id: Option<String>,
    },
    /// Send a test payload to a webhook
    TestWebhook { id: String },
}

#[derive(Debug, Subcommand)]
pub enum KeyCommands {
    /// List trusted keys in keyring
    List,
    /// Generate a new ACTIVE Ed25519 keypair
    Generate {
        #[arg(long)]
        label: String,
        #[arg(long, default_value = "data-eng")]
        owner: String,
    },
    /// Import an Ed25519 public key
    Import {
        #[arg(long)]
        pubkey: String,
        #[arg(long)]
        label: String,
        #[arg(long, default_value = "data-eng")]
        owner: String,
        #[arg(long, default_value = "ACTIVE")]
        status: String,
    },
    /// Trust an existing signer key (e.g. from demo snapshots)
    Trust {
        id_or_pubkey: String,
        #[arg(long, default_value = "trusted-demo-key")]
        label: String,
        #[arg(long, default_value = "demo")]
        owner: String,
        #[arg(long, default_value = "HISTORICAL_VERIFY_ONLY")]
        status: String,
    },
    /// Rotate an ACTIVE key (demotes old to HISTORICAL_VERIFY_ONLY and creates fresh ACTIVE key)
    Rotate { key_id: String },
    /// Revoke a key immediately
    Revoke {
        key_id: String,
        #[arg(long, default_value = "Revoked via CLI")]
        reason: String,
    },
    /// Export canonical keyring JSON document
    Export,
}

#[derive(Debug, Subcommand)]
pub enum PluginCommands {
    /// List registered plugins
    List,
    /// Scan plugins directory and register discovered plugins
    Discover,
    /// Enable a plugin
    Enable { id: String },
    /// Disable a plugin
    Disable { id: String },
    /// Execute a plugin action
    Run {
        id: String,
        #[arg(long)]
        action: String,
        #[arg(long, default_value = "{}")]
        inputs: String,
        #[arg(long)]
        table: Option<String>,
    },
    /// Install a plugin from its author's release: github:org/repo@vX.Y.Z[#subdir],
    /// git+URL@tag, an https .iceage-plugin.tar.gz URL, registry:<id>, or a local directory.
    /// Shows the requested permissions; nothing is installed without --approve.
    Install {
        source: String,
        /// Approve the permissions shown and install
        #[arg(long)]
        approve: bool,
        /// Expected SHA-256 of the downloaded archive (URL sources)
        #[arg(long)]
        sha256: Option<String>,
        /// Expected package digest (sha256:<hex>)
        #[arg(long)]
        digest: Option<String>,
        /// Require the package to be signed by this Ed25519 public key (hex)
        #[arg(long)]
        publisher_key: Option<String>,
        /// Refuse unsigned packages
        #[arg(long)]
        require_signed: bool,
    },
    /// Show newer tags of an installed plugin, or move it to one (--to TAG --yes)
    Update {
        id: String,
        /// Tag to move to; without it, lists available tags
        #[arg(long)]
        to: Option<String>,
        /// Confirm the update
        #[arg(long)]
        yes: bool,
        /// Approve permissions the new version adds
        #[arg(long)]
        approve: bool,
        /// Accept a release signed by a different publisher key
        #[arg(long)]
        allow_publisher_change: bool,
    },
    /// Uninstall a plugin (refuses while hooks use it unless --force, which disables them)
    Remove {
        id: String,
        #[arg(long)]
        force: bool,
    },
    /// Conformance-test a plugin directory: manifest, health_check, each action vs fixtures
    Test {
        dir: PathBuf,
        /// Fail actions that have no fixture
        #[arg(long)]
        strict: bool,
        /// Fixture directory (default <dir>/fixtures)
        #[arg(long)]
        fixtures: Option<PathBuf>,
    },
    /// Build a release package: <id>-<version>.iceage-plugin.tar.gz + SHA256SUMS (+ signature)
    Pack {
        dir: PathBuf,
        #[arg(long, default_value = "dist")]
        out: PathBuf,
        /// File holding the publisher's Ed25519 private key (hex)
        #[arg(long)]
        signing_key_file: Option<PathBuf>,
    },
    /// Generate a publisher signing key (private key written to --out, public key printed)
    Keygen {
        #[arg(long)]
        out: PathBuf,
    },
    /// Print the package digest of a plugin directory
    Digest { dir: PathBuf },
    /// Search the plugin registry index
    Search { query: Option<String> },
}

#[derive(Debug, Subcommand)]
pub enum ChannelCommands {
    /// List release channels
    List {
        #[arg(long)]
        asset: Option<String>,
    },
    /// Create or update a release channel
    Create {
        #[arg(long)]
        asset: String,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "LTS")]
        tier: String,
        #[arg(long, default_value = "compat_view")]
        backing_mode: String,
        #[arg(long)]
        target: String,
        #[arg(long)]
        source_table: Option<String>,
        #[arg(long)]
        iceberg_ref: Option<String>,
        #[arg(long, default_value = "1.0.0")]
        schema_version: String,
        #[arg(long)]
        sunset: Option<String>,
        #[arg(long, default_value = "WARN_ONLY")]
        sunset_policy: String,
        #[arg(long)]
        create_compat_view: bool,
    },
    /// Show detailed channel status, consumers, and backport history
    Show { id: String },
    /// Backport / refresh an LTS channel from CURRENT
    Backport {
        id: String,
        #[arg(long)]
        source: Option<String>,
    },
    /// Promote a channel tier (e.g. CANARY -> CURRENT -> LTS -> DEPRECATED)
    Promote {
        id: String,
        #[arg(long)]
        tier: Option<String>,
        #[arg(long)]
        schema_version: Option<String>,
    },
    /// Retire a release channel
    Retire {
        id: String,
        #[arg(long)]
        force: bool,
    },
    /// List consumers registered on a channel
    Consumers { id: String },
    /// Record a consumer read heartbeat on a channel
    Heartbeat {
        id: String,
        #[arg(long)]
        consumer: String,
        #[arg(long, default_value = "bi_dashboard")]
        kind: String,
        #[arg(long, default_value = "analytics")]
        owner: String,
        #[arg(long, default_value = "sail")]
        engine: String,
        #[arg(long, default_value_t = 1)]
        reads: i64,
        #[arg(long, default_value_t = 0)]
        rows_scanned: i64,
    },
    /// Update a consumer's migration status (defaults to MIGRATED)
    MarkMigrated {
        id: String,
        #[arg(long)]
        consumer: String,
        #[arg(long, default_value = "MIGRATED")]
        status: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum GitopsCommands {
    /// Export full secret-scrubbed deployment snapshot to a Git repo branch or local directory
    Export {
        /// Registered Git repo ID/name or local path (required unless --out is set)
        #[arg(long)]
        repo: Option<String>,
        /// Target Git branch
        #[arg(long, default_value = "iceage-gitops")]
        branch: String,
        /// Optional subpath inside the Git repository
        #[arg(long)]
        subpath: Option<String>,
        /// Push committed branch to origin
        #[arg(long)]
        push: bool,
        /// Commit message
        #[arg(long, default_value = "chore(iceage): export full deployment snapshot")]
        message: String,
        /// Write bundle files to a local directory instead of committing to Git
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Compute dry-run diff/plan comparing a GitOps bundle against current control-plane state
    Diff {
        /// Registered Git repo ID/name
        #[arg(long)]
        repo: Option<String>,
        /// Git ref/branch to read from
        #[arg(long, default_value = "iceage-gitops")]
        git_ref: String,
        /// Optional subpath inside repo
        #[arg(long)]
        subpath: Option<String>,
        /// Local directory containing exported GitOps files
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Apply a GitOps bundle into the control plane (with optional --dry-run)
    Import {
        /// Registered Git repo ID/name
        #[arg(long)]
        repo: Option<String>,
        /// Git ref/branch to read from
        #[arg(long, default_value = "iceage-gitops")]
        git_ref: String,
        /// Optional subpath inside repo
        #[arg(long)]
        subpath: Option<String>,
        /// Local directory containing exported GitOps files
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Preview plan without writing to StateDb
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum AuditCommands {
    /// List recent audit events
    List {
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        actor: Option<String>,
        #[arg(long)]
        action: Option<String>,
        #[arg(long)]
        resource_type: Option<String>,
    },
    /// Verify cryptographic hash-chain integrity of the entire audit log
    Verify,
}

#[derive(Debug, Subcommand)]
pub enum DemoCommands {
    /// Idempotently seed the mart.orders_revenue multi-branch + LTS channels + GitOps demo
    SeedMultibranch,
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Address and port to bind HTTP server
    #[arg(long, env = "ICEAGE_BIND", default_value = "127.0.0.1:18095")]
    pub bind: String,
    /// Background scheduler/health/integration loop interval in seconds (0 disables)
    #[arg(long, default_value_t = 60)]
    pub bg_interval: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_15_subcommands() {
        let cases: Vec<Vec<&str>> = vec![
            vec!["iceage", "status"],
            vec![
                "iceage",
                "--json",
                "--catalog",
                "site-b",
                "log",
                "iot.anomalies",
                "--limit",
                "10",
                "--with-git",
            ],
            vec![
                "iceage",
                "diff",
                "story.anomalies",
                "--base",
                "main",
                "--head",
                "bad_18b1f6",
            ],
            vec!["iceage", "pr", "list"],
            vec![
                "iceage",
                "pr",
                "open",
                "--from-git",
                "repo1:main",
                "--subpath",
                "transforms/anom",
                "--target",
                "story.anomalies",
            ],
            vec!["iceage", "pr", "show", "1"],
            vec!["iceage", "pr", "approve", "1", "--approver", "alice"],
            vec!["iceage", "pr", "merge", "1"],
            vec!["iceage", "pr", "close", "1", "--reject"],
            vec![
                "iceage",
                "pr",
                "ab",
                "--title",
                "ab",
                "--bundles",
                "./a,./b",
            ],
            vec![
                "iceage",
                "revert",
                "story.anomalies",
                "--snapshot",
                "12345",
                "--no-hold",
            ],
            vec!["iceage", "revert", "--run", "run_abc", "--hold"],
            vec!["iceage", "migrate", "list"],
            vec![
                "iceage",
                "migrate",
                "create",
                "--name",
                "m1",
                "--v1",
                "a.v1",
                "--v2",
                "a.v2",
                "--mode",
                "compat_view",
            ],
            vec!["iceage", "migrate", "advance", "m1"],
            vec!["iceage", "migrate", "retire", "m1"],
            vec![
                "iceage",
                "run",
                "./transforms/daily_revenue/v1.0.0",
                "--branch",
                "test_b",
            ],
            vec!["iceage", "run", "--workflow", "iceage-data-ci"],
            vec!["iceage", "sync", "orders-s3"],
            vec!["iceage", "integrations", "list"],
            vec![
                "iceage",
                "integrations",
                "add",
                "--name",
                "s3-in",
                "--connector",
                "object_store",
                "--target",
                "raw.orders",
            ],
            vec!["iceage", "integrations", "run", "s3-in"],
            vec!["iceage", "integrations", "history", "s3-in"],
            vec!["iceage", "health", "--eval"],
            vec!["iceage", "health", "story.anomalies"],
            vec!["iceage", "guardrails", "list"],
            vec![
                "iceage",
                "guardrails",
                "set",
                "--scope",
                "global",
                "--max-row-delta",
                "20.0",
                "--require-approvals",
                "1",
            ],
            vec!["iceage", "guardrails", "check", "1"],
            vec!["iceage", "hooks", "list", "--point", "post-merge"],
            vec![
                "iceage",
                "hooks",
                "add",
                "--name",
                "h1",
                "--point",
                "pre-merge",
                "--kind",
                "exec",
                "--command",
                "echo ok",
            ],
            vec!["iceage", "hooks", "remove", "h1"],
            vec!["iceage", "hooks", "test", "h1"],
            vec!["iceage", "alerts", "list", "--status", "OPEN"],
            vec!["iceage", "alerts", "ack", "a1"],
            vec!["iceage", "alerts", "resolve", "a1"],
            vec!["iceage", "alerts", "webhooks"],
            vec!["iceage", "alerts", "test-webhook", "wh1"],
            vec!["iceage", "keys", "list"],
            vec!["iceage", "keys", "generate", "--label", "ci"],
            vec![
                "iceage", "keys", "import", "--pubkey", "abcd", "--label", "ext",
            ],
            vec!["iceage", "keys", "trust", "abcd"],
            vec!["iceage", "keys", "rotate", "k1"],
            vec!["iceage", "keys", "revoke", "k1", "--reason", "compromised"],
            vec!["iceage", "keys", "export"],
            vec!["iceage", "plugins", "list"],
            vec!["iceage", "plugins", "discover"],
            vec!["iceage", "plugins", "enable", "dbt-iceage"],
            vec!["iceage", "plugins", "disable", "dbt-iceage"],
            vec![
                "iceage",
                "plugins",
                "run",
                "dbt-iceage",
                "--action",
                "health_check",
            ],
            vec!["iceage", "channels", "list"],
            vec![
                "iceage",
                "channels",
                "create",
                "--asset",
                "mart.orders_revenue",
                "--name",
                "v1-lts",
                "--target",
                "mart.orders_revenue_v1_lts",
            ],
            vec!["iceage", "channels", "show", "v1-lts"],
            vec!["iceage", "channels", "backport", "v1-lts"],
            vec![
                "iceage",
                "channels",
                "promote",
                "v1-lts",
                "--tier",
                "DEPRECATED",
            ],
            vec!["iceage", "channels", "retire", "v1-lts", "--force"],
            vec!["iceage", "channels", "consumers", "v1-lts"],
            vec![
                "iceage",
                "channels",
                "heartbeat",
                "v1-lts",
                "--consumer",
                "looker:cfo",
                "--reads",
                "5",
            ],
            vec![
                "iceage",
                "channels",
                "mark-migrated",
                "v1-lts",
                "--consumer",
                "looker:cfo",
            ],
            vec![
                "iceage",
                "gitops",
                "export",
                "--repo",
                "gitops-demo-repo",
                "--branch",
                "gitops-prod",
            ],
            vec![
                "iceage",
                "gitops",
                "diff",
                "--repo",
                "gitops-demo-repo",
                "--git-ref",
                "gitops-prod",
            ],
            vec![
                "iceage",
                "gitops",
                "import",
                "--repo",
                "gitops-demo-repo",
                "--git-ref",
                "gitops-prod",
                "--dry-run",
            ],
            vec!["iceage", "audit", "list", "--limit", "25"],
            vec!["iceage", "audit", "verify"],
            vec!["iceage", "demo", "seed-multibranch"],
            vec!["iceage", "serve", "--bind", "0.0.0.0:18095"],
        ];

        for args in cases {
            let parsed = Cli::try_parse_from(&args);
            assert!(
                parsed.is_ok(),
                "failed to parse {:?}: {:?}",
                args,
                parsed.err()
            );
        }
    }
}
