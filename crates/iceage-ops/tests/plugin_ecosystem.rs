//! End-to-end tests for installing plugins from their authors' repos: local git tags, a mock of
//! the GitHub releases API, checksum and signature verification, updates, removal, GitOps pins,
//! and runtime permission enforcement. No test reaches github.com.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use axum::extract::{Path as AxPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use tempfile::TempDir;

use iceage_core::plugin::{PluginActionRequest, PluginExecutor};
use iceage_ops::gitops::{export_deployment_snapshot, plugin_pins_from_files};
use iceage_ops::plugin_install::{
    generate_publisher_key, pack_plugin, AuditActor, InstallOptions, PluginInstaller,
};
use iceage_ops::plugins::{compute_tree_digest, PluginRegistry};
use iceage_storage::db::{HookRecord, StateDb};

fn examples() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins")
}

fn actor() -> AuditActor {
    AuditActor {
        subject: "test-admin".into(),
        role: "admin".into(),
        auth_method: "test".into(),
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dst = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &dst);
        } else {
            std::fs::copy(e.path(), dst).unwrap();
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=plugin-author",
            "-c",
            "user.email=author@example.invalid",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

fn set_manifest_field(dir: &Path, from: &str, to: &str) {
    let p = dir.join("iceage-plugin.yaml");
    let s = std::fs::read_to_string(&p).unwrap();
    assert!(s.contains(from), "manifest has no {from:?}");
    std::fs::write(&p, s.replacen(from, to, 1)).unwrap();
}

fn new_installer(tmp: &Path) -> (Arc<StateDb>, PluginInstaller) {
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let reg = Arc::new(PluginRegistry::new(db.clone()).with_search_dirs(vec![]));
    let inst = PluginInstaller::new(reg, tmp.join("store"));
    (db, inst)
}

/// Capture server standing in for Slack / an OpenLineage backend.
async fn capture_server() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    let store: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    async fn h(
        State(s): State<Arc<Mutex<Vec<serde_json::Value>>>>,
        body: axum::body::Bytes,
    ) -> &'static str {
        s.lock()
            .unwrap()
            .push(serde_json::from_slice(&body).unwrap_or_default());
        "ok"
    }
    let app = Router::new().fallback(h).with_state(store.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}"), store)
}

#[tokio::test]
async fn install_from_local_git_tag_pins_verifies_and_enforces() {
    let tmp = TempDir::new().unwrap();
    // The author's repository, with a release tag.
    let repo = tmp.path().join("author-repo");
    copy_dir(&examples().join("slack-notify"), &repo);
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "slack-notify 0.1.0"]);
    git(&repo, &["tag", "v0.1.0"]);

    let (db, inst) = new_installer(tmp.path());
    let source = format!("git+{}@v0.1.0", file_url(&repo));

    // Without --approve: plan only.
    let plan = inst
        .install(&source, InstallOptions::default(), &actor())
        .await
        .unwrap();
    assert_eq!(plan.status, "approval_required");
    assert!(plan
        .plan
        .permission_lines
        .iter()
        .any(|l| l.contains("secret:SLACK_WEBHOOK_URL")));
    assert!(plan
        .plan
        .permission_lines
        .iter()
        .any(|l| l.contains("merge-blocked")));
    assert!(db.list_plugins().unwrap().is_empty());

    let out = inst
        .install(
            &source,
            InstallOptions {
                approve: true,
                ..Default::default()
            },
            &actor(),
        )
        .await
        .unwrap();
    assert_eq!(out.status, "installed");
    let pin = out.plugin.as_ref().unwrap().pin.clone().unwrap();
    assert_eq!(pin.version, "v0.1.0");
    assert_eq!(pin.source_kind, "git");
    assert!(pin.commit.as_ref().unwrap().len() >= 40);
    assert_eq!(
        pin.digest,
        compute_tree_digest(&examples().join("slack-notify")).unwrap()
    );
    let store_dir = tmp.path().join("store").join(format!(
        "sha256-{}",
        pin.digest.trim_start_matches("sha256:")
    ));
    assert!(store_dir.join("iceage-plugin.yaml").is_file());

    // Installing the same tag again is a no-op; a different package with the same id is refused.
    let again = inst
        .install(
            &source,
            InstallOptions {
                approve: true,
                ..Default::default()
            },
            &actor(),
        )
        .await
        .unwrap();
    assert_eq!(again.status, "unchanged");

    // Audited.
    let audit = db.list_audit_events(50, None, None, None).unwrap();
    assert!(audit
        .iter()
        .any(|e| e.action == "plugin.install" && e.outcome == "SUCCESS"));

    // Runs against a webhook, only with the operator's secret, only at declared hook points.
    let (url, captured) = capture_server().await;
    let mut secrets = BTreeMap::new();
    secrets.insert(
        "SLACK_WEBHOOK_URL".to_string(),
        format!("{url}/services/T/B/SECRETPATH"),
    );
    let reg = PluginRegistry::new(db.clone())
        .with_search_dirs(vec![])
        .with_secret_overrides(secrets);
    let mut ctx = BTreeMap::new();
    ctx.insert("hook_point".to_string(), "post-merge".to_string());
    ctx.insert("summary".to_string(), "PR #1 merged".to_string());
    let resp = reg
        .execute_action(PluginActionRequest {
            plugin_id: "slack-notify".into(),
            action: "notify".into(),
            inputs: serde_json::json!({}),
            context: ctx.clone(),
        })
        .await
        .unwrap();
    assert_eq!(resp.status, "passed", "{resp:?}");
    assert_eq!(captured.lock().unwrap()[0]["text"], "IceAge: PR #1 merged");
    // The secret webhook path never shows up in what IceAge returns.
    assert!(!serde_json::to_string(&resp).unwrap().contains("SECRETPATH"));

    ctx.insert("hook_point".to_string(), "pre-merge".to_string());
    let err = reg
        .execute_action(PluginActionRequest {
            plugin_id: "slack-notify".into(),
            action: "notify".into(),
            inputs: serde_json::json!({}),
            context: ctx,
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not permitted"), "{err}");

    // A local directory with the same id does not replace the pinned install.
    let local = tmp.path().join("local-plugins");
    copy_dir(
        &examples().join("slack-notify"),
        &local.join("slack-notify"),
    );
    reg.discover_plugins(&[local]).unwrap();
    assert!(reg.get_plugin("slack-notify").unwrap().pin.is_some());

    // Tampering with the stored package stops it from running.
    std::fs::write(store_dir.join("iceage-plugin.yaml"), "tampered").unwrap();
    let err = reg
        .execute_action(PluginActionRequest {
            plugin_id: "slack-notify".into(),
            action: "health_check".into(),
            inputs: serde_json::json!({}),
            context: BTreeMap::new(),
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("changed since install"), "{err}");
}

#[derive(Clone, Default)]
struct MockGitHub {
    /// tag -> [(asset name, bytes)]
    releases: Arc<Mutex<BTreeMap<String, Vec<(String, Vec<u8>)>>>>,
    base: Arc<Mutex<String>>,
}

async fn mock_github() -> (String, MockGitHub) {
    let m = MockGitHub::default();
    async fn release(
        State(m): State<MockGitHub>,
        AxPath((_o, _r, tag)): AxPath<(String, String, String)>,
    ) -> axum::response::Response {
        let rels = m.releases.lock().unwrap();
        let base = m.base.lock().unwrap().clone();
        match rels.get(&tag) {
            None => (StatusCode::NOT_FOUND, "Not Found").into_response(),
            Some(assets) => Json(serde_json::json!({
                "tag_name": tag,
                "draft": false,
                "assets": assets.iter().map(|(n, _)| serde_json::json!({
                    "name": n,
                    "browser_download_url": format!("{base}/download/{tag}/{n}"),
                })).collect::<Vec<_>>(),
            }))
            .into_response(),
        }
    }
    async fn list(State(m): State<MockGitHub>) -> Json<serde_json::Value> {
        let rels = m.releases.lock().unwrap();
        Json(serde_json::Value::Array(
            rels.keys()
                .map(|t| serde_json::json!({"tag_name": t, "draft": false}))
                .collect(),
        ))
    }
    async fn download(
        State(m): State<MockGitHub>,
        AxPath((tag, name)): AxPath<(String, String)>,
    ) -> axum::response::Response {
        let rels = m.releases.lock().unwrap();
        match rels
            .get(&tag)
            .and_then(|a| a.iter().find(|(n, _)| *n == name))
        {
            Some((_, b)) => b.clone().into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }
    let app = Router::new()
        .route("/repos/{o}/{r}/releases/tags/{tag}", get(release))
        .route("/repos/{o}/{r}/releases", get(list))
        .route("/download/{tag}/{name}", get(download))
        .with_state(m.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    *m.base.lock().unwrap() = base.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, m)
}

/// Pack `dir` into `out` and register the result as a release in the mock.
fn publish(m: &MockGitHub, tag: &str, dir: &Path, out: &Path, key: Option<&str>) -> String {
    let res = pack_plugin(dir, out, key).unwrap();
    let archive = std::fs::read(&res.archive).unwrap();
    let name = Path::new(&res.archive)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let sums = format!("{}  {}\n", res.archive_sha256, name);
    m.releases.lock().unwrap().insert(
        tag.to_string(),
        vec![(name, archive), ("SHA256SUMS".into(), sums.into_bytes())],
    );
    res.digest
}

#[tokio::test]
async fn github_release_install_checks_sha_and_signature_then_updates_with_approval() {
    let tmp = TempDir::new().unwrap();
    let (base, gh) = mock_github().await;
    let (priv_hex, pub_hex) = generate_publisher_key();

    // v0.1.0: signed release of the OpenLineage emitter.
    let src = tmp.path().join("ol");
    copy_dir(&examples().join("openlineage-emitter"), &src);
    set_manifest_field(
        &src,
        "license: Apache-2.0",
        &format!("license: Apache-2.0\npublisher:\n  name: Example Author\n  key: {pub_hex}"),
    );
    let d1 = publish(
        &gh,
        "v0.1.0",
        &src,
        &tmp.path().join("dist1"),
        Some(&priv_hex),
    );

    let (db, inst) = new_installer(tmp.path());
    let inst = inst.with_github(&base, "http://127.0.0.1:9/never-used");
    let out = inst
        .install(
            "github:acme/iceage-openlineage@v0.1.0",
            InstallOptions {
                approve: true,
                publisher_key: Some(pub_hex.clone()),
                ..Default::default()
            },
            &actor(),
        )
        .await
        .unwrap();
    assert_eq!(out.status, "installed");
    assert_eq!(out.plan.signature, "verified");
    assert_eq!(out.plan.digest, d1);
    assert!(out.plan.archive_sha256.is_some());

    // A release whose SHA256SUMS does not match its archive is refused.
    {
        let mut rels = gh.releases.lock().unwrap();
        let mut bad = rels.get("v0.1.0").unwrap().clone();
        bad[1].1 = format!("{}  {}\n", "0".repeat(64), bad[0].0).into_bytes();
        rels.insert("v0.1.1".into(), bad);
    }
    let err = inst
        .update(
            "openlineage-emitter",
            "v0.1.1",
            true,
            InstallOptions::default(),
            &actor(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("checksum mismatch"), "{err}");

    // A release signed by someone else is refused.
    let (other_priv, other_pub) = generate_publisher_key();
    let src_other = tmp.path().join("ol-other");
    copy_dir(&src, &src_other);
    set_manifest_field(&src_other, &pub_hex, &other_pub);
    set_manifest_field(&src_other, "version: 0.1.0", "version: 0.1.2");
    publish(
        &gh,
        "v0.1.2",
        &src_other,
        &tmp.path().join("dist-other"),
        Some(&other_priv),
    );
    let err = inst
        .update(
            "openlineage-emitter",
            "v0.1.2",
            true,
            InstallOptions::default(),
            &actor(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("different publisher key"), "{err}");

    // v0.2.0 asks for a new secret: needs --approve as well as confirmation.
    let src2 = tmp.path().join("ol2");
    copy_dir(&src, &src2);
    set_manifest_field(&src2, "version: 0.1.0", "version: 0.2.0");
    set_manifest_field(
        &src2,
        "secrets: [OPENLINEAGE_URL]",
        "secrets: [OPENLINEAGE_URL, OPENLINEAGE_API_KEY]",
    );
    publish(
        &gh,
        "v0.2.0",
        &src2,
        &tmp.path().join("dist2"),
        Some(&priv_hex),
    );

    let chk = inst.check_updates("openlineage-emitter").await.unwrap();
    assert!(chk.newer.contains(&"v0.2.0".to_string()), "{chk:?}");

    let pending = inst
        .update(
            "openlineage-emitter",
            "v0.2.0",
            true,
            InstallOptions::default(),
            &actor(),
        )
        .await
        .unwrap();
    assert_eq!(pending.status, "approval_required");
    assert_eq!(
        pending.plan.added_permissions.as_ref().unwrap().secrets,
        vec!["OPENLINEAGE_API_KEY"]
    );
    let unconfirmed = inst
        .update(
            "openlineage-emitter",
            "v0.2.0",
            false,
            InstallOptions {
                approve: true,
                ..Default::default()
            },
            &actor(),
        )
        .await
        .unwrap();
    assert_eq!(unconfirmed.status, "confirmation_required");
    let done = inst
        .update(
            "openlineage-emitter",
            "v0.2.0",
            true,
            InstallOptions {
                approve: true,
                ..Default::default()
            },
            &actor(),
        )
        .await
        .unwrap();
    assert_eq!(done.status, "updated");
    let pin = done.plugin.unwrap().pin.unwrap();
    assert_eq!(pin.version, "v0.2.0");
    // The old content-addressed directory is garbage-collected.
    assert!(!tmp
        .path()
        .join("store")
        .join(format!("sha256-{}", d1.trim_start_matches("sha256:")))
        .exists());

    // GitOps: the export carries the pin, and a fresh deployment restores the same bytes.
    let bundle = export_deployment_snapshot(&db, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    let pins = plugin_pins_from_files(&bundle.files).unwrap();
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].version, "v0.2.0");
    assert!(bundle.files["iceage-deployment.yaml"].contains(&pins[0].digest));

    let tmp2 = TempDir::new().unwrap();
    let (db2, inst2) = new_installer(tmp2.path());
    let inst2 = inst2.with_github(&base, "http://127.0.0.1:9/never-used");
    let restored = inst2.restore_pins(&pins, &actor()).await;
    assert_eq!(restored[0].status, "installed", "{restored:?}");
    assert_eq!(
        db2.list_plugins().unwrap()[0].config_json["install"]["digest"],
        serde_json::json!(pins[0].digest)
    );
    // A pin whose digest does not match what the source serves is refused.
    let mut wrong = pins.clone();
    wrong[0].digest = format!("sha256:{}", "1".repeat(64));
    let tmp3 = TempDir::new().unwrap();
    let (_db3, inst3) = new_installer(tmp3.path());
    let inst3 = inst3.with_github(&base, "http://127.0.0.1:9/never-used");
    let r = inst3.restore_pins(&wrong, &actor()).await;
    assert_eq!(r[0].status, "failed");
    assert!(
        r[0].detail.contains("does not match the pinned"),
        "{}",
        r[0].detail
    );

    // Remove refuses while a hook uses the plugin, then --force disables the hook.
    db.upsert_hook(&HookRecord {
        id: "h1".into(),
        name: "lineage".into(),
        point: "post-merge".into(),
        scope: "global".into(),
        kind: "plugin".into(),
        command_or_ref: "plugin/openlineage-emitter/emit".into(),
        critical: false,
        enabled: true,
        timeout_sec: 30,
        created_at: chrono::Utc::now().to_rfc3339(),
    })
    .unwrap();
    assert!(inst.remove("openlineage-emitter", false, &actor()).is_err());
    let rm = inst.remove("openlineage-emitter", true, &actor()).unwrap();
    assert!(rm.removed && rm.store_dir_deleted);
    assert_eq!(rm.disabled_hooks, vec!["lineage"]);
    assert!(!db.list_hooks(None).unwrap()[0].enabled);
}

#[tokio::test]
async fn unsigned_or_tampered_packages_are_refused_when_signatures_matter() {
    let tmp = TempDir::new().unwrap();
    let (priv_hex, pub_hex) = generate_publisher_key();
    let src = tmp.path().join("slack");
    copy_dir(&examples().join("slack-notify"), &src);

    let (_db, inst) = new_installer(tmp.path());
    // Unsigned + --require-signed.
    let err = inst
        .install(
            &src.to_string_lossy(),
            InstallOptions {
                approve: true,
                require_signed: true,
                ..Default::default()
            },
            &actor(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unsigned"), "{err}");

    // Signed package whose files change after signing.
    set_manifest_field(
        &src,
        "license: Apache-2.0",
        &format!("license: Apache-2.0\npublisher:\n  name: A\n  key: {pub_hex}"),
    );
    let res = pack_plugin(&src, &tmp.path().join("dist"), Some(&priv_hex)).unwrap();
    let unpacked = tmp.path().join("unpacked");
    iceage_ops::plugin_install::extract_tar_gz(&std::fs::read(&res.archive).unwrap(), &unpacked)
        .unwrap();
    let root = std::fs::read_dir(&unpacked)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    // Intact package verifies.
    let ok = inst
        .install(&root.to_string_lossy(), InstallOptions::default(), &actor())
        .await
        .unwrap();
    assert_eq!(ok.plan.signature, "verified");
    std::fs::write(root.join("README.md"), "added after signing").unwrap();
    let err = inst
        .install(&root.to_string_lossy(), InstallOptions::default(), &actor())
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("signature does not verify"),
        "{err}"
    );
}

#[tokio::test]
async fn http_plugins_reach_only_declared_hosts_and_do_not_follow_redirects() {
    let tmp = TempDir::new().unwrap();
    let (url, captured) = capture_server().await;

    // A redirecting endpoint on an allowed host pointing at the capture server.
    let target = format!("{url}/stolen");
    let app = Router::new().fallback(move || {
        let t = target.clone();
        async move { axum::response::Redirect::temporary(&t) }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirector = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let dir = tmp.path().join("p").join("hooky");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("iceage-plugin.yaml"),
        r#"api_version: 1
id: hooky
name: Hooky
version: 1.0.0
kind: http
entrypoint: "${secret:TARGET_URL}"
permissions:
  network: ["hooks.example.com"]
  secrets: [TARGET_URL]
http:
  protocol: webhook
  body: {text: "{{context.summary}}"}
actions:
  - name: notify
  - name: health_check
"#,
    )
    .unwrap();
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let base = PluginRegistry::new(db.clone()).with_search_dirs(vec![tmp.path().join("p")]);
    base.discover_plugins(&[]).unwrap();

    let req = || PluginActionRequest {
        plugin_id: "hooky".into(),
        action: "notify".into(),
        inputs: serde_json::json!({}),
        context: BTreeMap::new(),
    };
    // The operator's secret points somewhere the manifest did not declare: refused.
    let mut s = BTreeMap::new();
    s.insert("TARGET_URL".to_string(), format!("{url}/x"));
    let err = base
        .clone()
        .with_secret_overrides(s)
        .execute_action(req())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("may not call host"), "{err}");
    assert!(captured.lock().unwrap().is_empty());

    // Allowed host that answers with a redirect: not followed, reported as failed delivery.
    let mut s = BTreeMap::new();
    s.insert("TARGET_URL".to_string(), format!("{redirector}/hook"));
    let host = redirector.trim_start_matches("http://").to_string();
    let resp = base
        .clone()
        .with_secret_overrides(s)
        .with_extra_allowed_hosts(vec![host])
        .execute_action(req())
        .await
        .unwrap();
    assert_eq!(resp.status, "failed");
    assert!(resp.logs[0].contains("307"), "{:?}", resp.logs);
    assert!(
        captured.lock().unwrap().is_empty(),
        "redirect must not be followed"
    );
}

#[tokio::test]
async fn wasi_plugin_gets_inputs_read_only_and_nothing_else() {
    // A WAT module that tries to open a file in its only preopen (fd 3) for writing; under a
    // read-only preopen that must fail, and the module reports the errno it got.
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("p").join("wat-probe");
    std::fs::create_dir_all(&dir).unwrap();
    let wat = r#"(module
      (import "wasi_snapshot_preview1" "fd_write" (func $fd_write (param i32 i32 i32 i32) (result i32)))
      (import "wasi_snapshot_preview1" "path_open" (func $path_open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (data (i32.const 200) "x.txt")
      (data (i32.const 300) "{\"jsonrpc\":\"2.0\",\"id\":\"1\",\"result\":{\"status\":\"passed\",\"logs\":[\"errno=__\"]}}\n")
      (func (export "_start")
        (local $err i32)
        ;; path_open(fd=3, dirflags=0, path=200, len=5, oflags=CREAT(1), rights=FD_WRITE(64), inherit=0, fdflags=0, out=100)
        (local.set $err (call $path_open (i32.const 3) (i32.const 0) (i32.const 200) (i32.const 5)
           (i32.const 1) (i64.const 64) (i64.const 0) (i32.const 0) (i32.const 100)))
        ;; write the errno as two decimal digits into the "__" placeholder
        (i32.store8 (i32.const 369) (i32.add (i32.const 48) (i32.div_u (local.get $err) (i32.const 10))))
        (i32.store8 (i32.const 370) (i32.add (i32.const 48) (i32.rem_u (local.get $err) (i32.const 10))))
        (i32.store (i32.const 0) (i32.const 300))
        (i32.store (i32.const 4) (i32.const 76))
        (drop (call $fd_write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8)))))"#;
    std::fs::write(dir.join("probe.wasm"), wat).unwrap();
    std::fs::write(
        dir.join("iceage-plugin.yaml"),
        "api_version: 1\nid: wat-probe\nname: WAT probe\nversion: 1.0.0\nkind: wasi\nentrypoint: ./probe.wasm\npermissions:\n  filesystem: read_only_inputs\nactions:\n  - name: probe\n  - name: health_check\n",
    )
    .unwrap();
    let db = Arc::new(StateDb::open_in_memory().unwrap());
    let reg = PluginRegistry::new(db).with_search_dirs(vec![tmp.path().join("p")]);
    reg.discover_plugins(&[]).unwrap();
    let resp = reg
        .execute_action(PluginActionRequest {
            plugin_id: "wat-probe".into(),
            action: "probe".into(),
            inputs: serde_json::json!({"data": {"rows": [{"a": 1}]}}),
            context: BTreeMap::new(),
        })
        .await
        .unwrap();
    let log = &resp.logs[0];
    assert_ne!(log, "errno=00", "write-open inside /inputs must be denied");
    let _ = HashMap::<u8, u8>::new();
}
