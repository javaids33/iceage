"""Record a narrated, chapter-annotated HD walkthrough video of the live IceAge platform.

Drives the REAL live Rust IceAge server at http://127.0.0.1:18095 connected to:
  - site-a (Iceberg REST http://127.0.0.1:18181, MinIO s3://warehouse/, LakeSail sc://127.0.0.1:15051)
  - site-b (Iceberg REST http://127.0.0.1:18182, MinIO s3://othersite/)
  - Live Wasmtime WASI, Python/Node/Bash polyglot sandboxes, and dbt-iceage plugin

Synthesizes natural female neural narration via edge-tts (en-US-AvaNeural), captures
1600x900 Playwright video, encodes a crisp <8 MB 1280x720 H.264/AAC MP4 via Docker ffmpeg,
builds an inline animated GIF preview, and saves hero screenshots under docs/demo/.

    python scripts/record_demo.py
"""
from __future__ import annotations

import asyncio
import json
import os
import shlex
import shutil
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
import wave
from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[1]
OUT_DIR = ROOT / "docs" / "demo"
URL = os.environ.get("ICEAGE_URL", "http://127.0.0.1:18095")
NEURAL_VOICE = os.environ.get("DEMO_VOICE", "en-US-AvaNeural")

OVERLAY_INIT_JS = r"""
(() => {
  const ensureOverlay = () => {
    if (document.getElementById('iceage-demo-card')) return;
    const style = document.createElement('style');
    style.textContent = `
      #iceage-demo-card {
        position: fixed; inset: 0; z-index: 999999;
        display: flex; align-items: center; justify-content: center;
        background: rgba(7, 13, 24, 0.84);
        backdrop-filter: blur(8px);
        opacity: 0; pointer-events: none;
        transition: opacity 0.28s ease;
        font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      }
      #iceage-demo-card.visible { opacity: 1; }
      #iceage-demo-card .card-box {
        max-width: 820px; width: 88%;
        background: linear-gradient(145deg, #0d192b 0%, #11223a 100%);
        border: 1px solid rgba(56, 189, 248, 0.45);
        border-radius: 16px;
        padding: 36px 42px;
        box-shadow: 0 24px 70px rgba(0, 0, 0, 0.65), 0 0 0 1px rgba(125, 211, 252, 0.14);
        color: #f1f5f9;
      }
      #iceage-demo-card .kicker {
        font-size: 13px; font-weight: 700; letter-spacing: 0.12em;
        color: #38bdf8; text-transform: uppercase; margin-bottom: 12px;
      }
      #iceage-demo-card .title {
        font-size: 30px; font-weight: 800; line-height: 1.22;
        color: #ffffff; margin: 0 0 14px 0;
      }
      #iceage-demo-card .body {
        font-size: 16.5px; line-height: 1.55; color: #cbd5e1; margin: 0 0 18px 0;
      }
      #iceage-demo-card .watch {
        display: inline-block; font-size: 14px; font-weight: 600;
        color: #bae6fd; background: rgba(14, 165, 233, 0.15);
        border: 1px solid rgba(56, 189, 248, 0.35);
        border-radius: 8px; padding: 8px 14px;
      }
      #iceage-demo-ribbon {
        position: fixed; bottom: 16px; right: 18px; z-index: 999998;
        background: rgba(11, 22, 38, 0.92);
        border: 1px solid rgba(56, 189, 248, 0.4);
        color: #e0f2fe; border-radius: 999px;
        padding: 7px 16px; font-size: 12.5px; font-weight: 600;
        letter-spacing: 0.03em;
        box-shadow: 0 8px 24px rgba(0,0,0,0.45);
        font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
        display: none;
      }
    `;
    document.head.appendChild(style);
    const el = document.createElement('div');
    el.id = 'iceage-demo-card';
    el.innerHTML = `<div class="card-box"><div class="kicker"></div><h1 class="title"></h1><p class="body"></p><div class="watch"></div></div>`;
    document.body.appendChild(el);
    const rib = document.createElement('div');
    rib.id = 'iceage-demo-ribbon';
    document.body.appendChild(rib);
  };
  window.__showCard = (kicker, title, body, watch) => {
    ensureOverlay();
    const el = document.getElementById('iceage-demo-card');
    el.querySelector('.kicker').textContent = kicker;
    el.querySelector('.title').textContent = title;
    el.querySelector('.body').textContent = body;
    el.querySelector('.watch').textContent = watch;
    el.classList.add('visible');
    const rib = document.getElementById('iceage-demo-ribbon');
    rib.textContent = kicker + ' · ' + title;
    rib.style.display = 'block';
  };
  window.__hideCard = () => {
    const el = document.getElementById('iceage-demo-card');
    if (el) el.classList.remove('visible');
  };
})();
"""

SCENES = [
    {
        "id": "01_explorer",
        "kicker": "SCENE 1 OF 7 · MULTI-BUCKET ICEBERG GIT",
        "title": "IceAge: GitHub-Style Explorer Across Buckets & Catalogs",
        "body": "One single Rust binary connects multiple Iceberg REST catalogs and object-store buckets. Every table surfaces its live schema, preview rows, embedded Puffin executable, and cron schedule.",
        "watch": "WATCH: Inspect story.anomalies Python bundle on site-a (s3://warehouse/) -> switch to site-b (s3://othersite/).",
        "voice": (
            "Welcome to IceAge, a single Rust platform that brings Git-style version control, CI CD, data integrations, "
            "and asset health monitoring directly to Apache Iceberg. "
            "Here on site A in our warehouse bucket, we browse every namespace and table like a Git repository. "
            "Clicking story dot anomalies reveals its live schema, its five-minute cron schedule, and the actual Python "
            "transform code pulled straight out of S3 Puffin stats. Switching the catalog selector to site B immediately "
            "connects to our second bucket with zero reconfiguration."
        ),
        "card_s": 2.4,
        "shot": "iceage-code-tables.png",
    },
    {
        "id": "02_commits",
        "kicker": "SCENE 2 OF 7 · FULL COMMIT DAG & 1-CLICK REVERT",
        "title": "Inspect Historical Table Commits, Branches & Rollbacks",
        "body": "IceAge reconstructs a Git-style commit graph straight from Iceberg snapshot metadata and Puffin blobs—showing Python v1, Rust-WASM v2, failed branches, and one-commit rollbacks.",
        "watch": "WATCH: story.anomalies 10-commit DAG with quarantined bad branch + mart.daily_revenue history.",
        "voice": (
            "In the Commits tab, IceAge reconstructs the complete commit graph directly from Iceberg metadata and Puffin blobs. "
            "For story dot anomalies, we see the entire demo history: the initial Python release, a quarantined broken branch, "
            "the Rust WebAssembly upgrade, and the one-commit rollback that restored both data and code together. "
            "Every snapshot displays its Ed25519 signer, SHA-256 digest, and a one-click revert button."
        ),
        "card_s": 2.2,
        "shot": "iceage-commits-dag.png",
    },
    {
        "id": "03_cicd_push",
        "kicker": "SCENE 3 OF 7 · PLANNED RELEASE & LIVE A/B PIPELINE",
        "title": "Data Engineer Pushes a Planned Release & A/B Candidate",
        "body": "In Actions, engineers push a language-agnostic transform and cron schedule onto an isolated Iceberg branch. IceAge signs the bundle, executes via LakeSail, runs CI workflows, and stages A/B comparison.",
        "watch": "WATCH: Push Planned Release modal -> live branch build on mart.daily_revenue -> trigger iceage-data-ci workflow.",
        "voice": (
            "Now let's watch the CI CD release pipeline in Actions. "
            "A data engineer clicks Push Planned Release, picks mart dot daily revenue, assigns an A B candidate branch "
            "and a daily six a m cron schedule, and submits a SQL release. "
            "IceAge signs the bundle with Ed25519, executes it on an isolated Iceberg branch through LakeSail without touching main, "
            "opens a Data Pull Request, and runs the declarative YAML workflow with live step logs."
        ),
        "card_s": 2.4,
        "shot": "iceage-cicd-pipeline.png",
    },
    {
        "id": "04_prs",
        "kicker": "SCENE 4 OF 7 · DATA PULL REQUESTS & GUARDRAILS",
        "title": "Review Code Diff, Schema Diff & Row Diff Before Merging",
        "body": "Every Data PR combines code diffs, Iceberg schema checks, LakeSail EXCEPT ALL row diffs, and branch-protection guardrails—letting teams approve, promote, or drop candidates safely.",
        "watch": "WATCH: Inspect the live Planned Release PR -> verify guardrail checks -> click Approve.",
        "voice": (
            "Switching to Pull Requests, reviewers see the staged A B candidate with its full code diff, schema verification, "
            "and row-level comparison against main. "
            "Branch-protection guardrails verify bundle signatures and quality gates automatically. "
            "With one click, an engineer approves the release, ready for fast-forward promotion to main."
        ),
        "card_s": 2.2,
        "shot": "iceage-pull-request.png",
    },
    {
        "id": "05_lineage_migrations",
        "kicker": "SCENE 5 OF 7 · LINEAGE & DUAL-VERSION MIGRATIONS",
        "title": "Cross-Schema Lineage DAG & Zero-Downtime v1 -> v2 Migrations",
        "body": "Track upstream and downstream blast radius across schemas and buckets, while maintaining legacy v1 and upgraded v2 datasets side-by-side with compatibility views and sunset tracking.",
        "watch": "WATCH: Interactive cross-schema lineage DAG + active dual-version v1/v2 migration tracker.",
        "voice": (
            "In Lineage and Migrations, IceAge maps dependencies automatically across schemas and buckets, "
            "showing exact downstream blast radius before a change lands. "
            "Below the graph, teams manage zero-downtime v1 to v2 migrations—keeping legacy tables alive alongside "
            "upgraded schemas and compatibility views until every consumer migrates."
        ),
        "card_s": 2.2,
        "shot": "iceage-lineage-migrations.png",
    },
    {
        "id": "06_integrations_health",
        "kicker": "SCENE 6 OF 7 · DATA INTEGRATIONS & ASSET HEALTH",
        "title": "Built-in Connectors & Live 0-100 Asset Health Scoring",
        "body": "Ingest directly from object stores, Postgres, MySQL, and HTTP APIs to trigger downstream tables, and score every Iceberg asset live across freshness SLA, quality, contract drift, and maintenance.",
        "watch": "WATCH: Configured S3 ingestion connector -> live Evaluate Health scoring across every site-a table.",
        "voice": (
            "IceAge goes beyond version control with built-in Data Integrations for object storage, Postgres, MySQL, and HTTP APIs "
            "that trigger downstream executable tables automatically. "
            "In Asset Health, clicking Evaluate Health computes live zero-to-one-hundred scores for every table across "
            "freshness SLAs, quality gates, schema drift, and stale branch maintenance."
        ),
        "card_s": 2.2,
        "shot": "iceage-asset-health.png",
    },
    {
        "id": "07_plugins_enterprise",
        "kicker": "SCENE 7 OF 7 · PLUGIN ECOSYSTEM & MULTI-CLOUD ENTERPRISE",
        "title": "Extensible dbt Plugin, Guardrails, Keyring & AWS / Azure / GCP Routing",
        "body": "Run ecosystem adapters like dbt-iceage over JSON-RPC or WASI, and configure enterprise guardrails, post-merge auto-rollback hooks, Ed25519 keys, Git links, and multi-cloud storage routes.",
        "watch": "WATCH: Live dbt-iceage compile_and_test run -> Settings tour of Guardrails, Hooks, Keys, Git & Multi-Cloud Storage.",
        "voice": (
            "Finally, IceAge is built as an open, stack-agnostic enterprise platform. "
            "In Plugins, we run the dbt IceAge adapter live to compile models and schema tests into IceAge bundles. "
            "And in Settings, teams configure branch guardrails, auto-rollback hooks, Ed25519 key rotation, linked Git repositories, "
            "HMAC alert webhooks, and longest-prefix storage routing across AWS S3, Azure ADLS, Google Cloud Storage, and MinIO—"
            "all packaged in one fast Rust binary."
        ),
        "card_s": 2.4,
        "shot": "iceage-settings-multicloud.png",
    },
]


def api_json(method: str, path: str, body: dict | None = None) -> dict | list:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(
        f"{URL}{path}",
        data=data,
        method=method,
        headers={"Content-Type": "application/json"} if data is not None else {},
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        raw = resp.read().decode("utf-8")
        return json.loads(raw) if raw.strip() else {}


def ensure_demo_seed() -> dict:
    """Ensure active Ed25519 signing key, realistic Migration, and Integration exist before recording."""
    created = {"key_id": None, "migration_id": None, "integration_id": None}
    try:
        keys = api_json("GET", "/api/keys")
        if not any(k.get("status") == "ACTIVE" for k in (keys if isinstance(keys, list) else [])):
            res = api_json(
                "POST",
                "/api/keys",
                {"action": "generate", "label": "iceage-release-bot", "owner": "data-platform"},
            )
            created["key_id"] = res.get("key_id")
    except Exception as exc:
        print(f"Seed key note: {exc}")

    try:
        migs = api_json("GET", "/api/migrations")
        if not any(m.get("name") == "anomalies_v1_to_v2" for m in (migs if isinstance(migs, list) else [])):
            res = api_json(
                "POST",
                "/api/migrations",
                {
                    "name": "anomalies_v1_to_v2",
                    "catalog_id": "site-a",
                    "v1_table": "story.anomalies",
                    "v2_table": "iot.anomalies",
                    "compat_view": "story.anomalies_compat_v1",
                    "mode": "dual_table",
                    "sunset_at": "2027-03-01T00:00:00Z",
                    "notes": "Maintain 3-column legacy Python dataset while downstream BI migrates to 4-column Rust-WASM z_score schema.",
                },
            )
            created["migration_id"] = res.get("id")
    except Exception as exc:
        print(f"Seed migration note: {exc}")

    try:
        integs = api_json("GET", "/api/integrations")
        if not any(i.get("name") == "s3-sensor-landing" for i in (integs if isinstance(integs, list) else [])):
            res = api_json(
                "POST",
                "/api/integrations",
                {
                    "name": "s3-sensor-landing",
                    "connector_type": "object_store",
                    "config": {
                        "uri": "s3://warehouse/landing/sensors/",
                        "format": "parquet",
                        "pattern": "*.parquet",
                    },
                    "credentials": {},
                    "target_catalog_id": "site-a",
                    "target_table": "story.readings",
                    "write_mode": "append",
                    "schedule": "cron(*/15 * * * ? *)",
                    "trigger_downstream": True,
                },
            )
            created["integration_id"] = res.get("id")
    except Exception as exc:
        print(f"Seed integration note: {exc}")

    return created


def synth_tts(text: str, out_base: Path) -> tuple[Path | None, float]:
    """Generate natural human female neural narration via edge-tts (falling back to Windows SAPI)."""
    try:
        import edge_tts

        out_mp3 = out_base.with_suffix(".mp3")

        async def _run() -> float:
            comm = edge_tts.Communicate(text, NEURAL_VOICE, rate="+10%")
            last_end_s = 0.0
            with out_mp3.open("wb") as f:
                async for chunk in comm.stream():
                    if chunk["type"] == "audio":
                        f.write(chunk["data"])
                    elif chunk["type"] in ("WordBoundary", "SentenceBoundary"):
                        end_s = (chunk["offset"] + chunk["duration"]) / 10_000_000.0
                        if end_s > last_end_s:
                            last_end_s = end_s
            return last_end_s + 1.4

        dur = asyncio.run(_run())
        if out_mp3.exists() and out_mp3.stat().st_size > 0:
            return out_mp3, max(dur, 3.0)
    except Exception as exc:
        print(f"edge-tts unavailable ({exc}), falling back to Windows SAPI")

    if os.name != "nt":
        return None, 0.0
    out_wav = out_base.with_suffix(".wav")
    ps_script = (
        "Add-Type -AssemblyName System.Speech; "
        "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer; "
        "$s.Rate = 2; "
        "try { $s.SelectVoice('Microsoft Zira Desktop') } catch {}; "
        f"$s.SetOutputToWaveFile('{str(out_wav).replace(chr(39), chr(39)*2)}'); "
        f"$s.Speak('{text.replace(chr(39), chr(39)*2)}'); "
        "$s.Dispose()"
    )
    res = subprocess.run(["powershell", "-NoProfile", "-Command", ps_script], capture_output=True)
    if res.returncode != 0 or not out_wav.exists():
        return None, 0.0
    with wave.open(str(out_wav), "rb") as wf:
        return out_wav, wf.getnframes() / float(wf.getframerate())


def build_gif(mp4_path: Path, gif_path: Path) -> None:
    import cv2
    import numpy as np
    from PIL import Image

    cap = cv2.VideoCapture(str(mp4_path))
    fps = cap.get(cv2.CAP_PROP_FPS) or 25.0
    step = max(1, int(round(fps / 1.5)))
    raw_frames, durations = [], []
    prev = None
    idx = 0
    while True:
        ok, frame = cap.read()
        if not ok:
            break
        if idx % step == 0:
            small = cv2.resize(frame, (880, 495), interpolation=cv2.INTER_AREA)
            if prev is not None and np.mean(np.abs(small.astype(np.int16) - prev.astype(np.int16))) < 0.9:
                durations[-1] += 650
            else:
                raw_frames.append(cv2.cvtColor(small, cv2.COLOR_BGR2RGB))
                durations.append(650)
                prev = small
        idx += 1
    cap.release()
    sample_strip = np.vstack(raw_frames[:: max(1, len(raw_frames) // 14)])
    palette_img = Image.fromarray(sample_strip).quantize(
        colors=128, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE
    )
    quantized = [Image.fromarray(f).quantize(palette=palette_img, dither=Image.Dither.NONE) for f in raw_frames]
    quantized[0].save(
        str(gif_path), save_all=True, append_images=quantized[1:], duration=durations, loop=0, optimize=True
    )
    print(f"Saved GIF: {gif_path} ({gif_path.stat().st_size / 1024:.0f} KB, {len(quantized)} frames)")


def hold_until(t_start: float, scene_t0: float, min_s: float) -> None:
    elapsed = (time.monotonic() - t_start) - scene_t0
    if min_s > elapsed:
        time.sleep(min_s - elapsed)


def record() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    ensure_demo_seed()
    created_pr_id: str | None = None

    with tempfile.TemporaryDirectory() as tmp:
        tmp_dir = Path(tmp)
        audio_tracks: list[tuple[float, Path]] = []
        voice_files: dict[str, Path | None] = {}
        voice_durs: dict[str, float] = {}

        for sc in SCENES:
            audio_path, dur = synth_tts(sc["voice"], tmp_dir / sc["id"])
            voice_files[sc["id"]] = audio_path
            voice_durs[sc["id"]] = dur
            print(f"TTS ({NEURAL_VOICE}) {sc['id']}: {dur:.1f}s")

        console_errors: list[str] = []
        page_errors: list[str] = []

        with sync_playwright() as p:
            browser = None
            for opts in ({"channel": "chrome"}, {"channel": "msedge"}, {}):
                try:
                    browser = p.chromium.launch(headless=True, **opts)
                    break
                except Exception:
                    continue
            if browser is None:
                raise RuntimeError("No browser available for Playwright")

            context = browser.new_context(
                viewport={"width": 1600, "height": 900},
                record_video_dir=str(tmp_dir),
                record_video_size={"width": 1600, "height": 900},
                device_scale_factor=1,
            )
            page = context.new_page()
            page.add_init_script(OVERLAY_INIT_JS)
            page.on("console", lambda m: console_errors.append(m.text) if m.type == "error" else None)
            page.on("pageerror", lambda e: page_errors.append(str(e)))

            t_start = time.monotonic()
            page.goto(URL, wait_until="networkidle")
            page.get_by_test_id("namespace-tree").wait_for(state="visible", timeout=20000)
            time.sleep(0.7)

            def start_scene(sc: dict) -> float:
                scene_t0 = time.monotonic() - t_start
                ap = voice_files[sc["id"]]
                if ap is not None and voice_durs[sc["id"]] > 0:
                    audio_tracks.append((scene_t0 + 0.15, ap))
                page.evaluate(
                    "([k, t, b, w]) => window.__showCard(k, t, b, w)",
                    [sc["kicker"], sc["title"], sc["body"], sc["watch"]],
                )
                time.sleep(sc["card_s"])
                page.evaluate("() => window.__hideCard()")
                time.sleep(0.35)
                return scene_t0

            # --- SCENE 1: Multi-Catalog & Multi-Bucket Explorer ---
            sc = SCENES[0]
            t0 = start_scene(sc)
            time.sleep(3.5)
            page.get_by_test_id("tree-asset-story.anomalies").click()
            time.sleep(5.0)
            page.screenshot(path=str(OUT_DIR / sc["shot"]))
            page.evaluate("window.scrollTo({ top: 380, behavior: 'smooth' })")
            time.sleep(5.5)
            page.evaluate("window.scrollTo({ top: 0, behavior: 'smooth' })")
            time.sleep(2.5)
            # Switch catalog to site-b (s3://othersite/)
            page.get_by_test_id("catalog-select").select_option("site-b")
            page.get_by_test_id("tree-asset-iot.anomalies").wait_for(state="visible", timeout=15000)
            page.get_by_test_id("tree-asset-iot.anomalies").click()
            time.sleep(6.0)
            # Switch back to site-a
            page.get_by_test_id("catalog-select").select_option("site-a")
            page.get_by_test_id("tree-asset-story.anomalies").wait_for(state="visible", timeout=15000)
            hold_until(t_start, t0, voice_durs[sc["id"]] + 2.0)

            # --- SCENE 2: Git-Style Commit DAG & 1-Commit Revert ---
            sc = SCENES[1]
            t0 = start_scene(sc)
            page.get_by_test_id("tab-commits").click()
            page.get_by_test_id("commits-table-select").wait_for(state="visible", timeout=15000)
            page.get_by_test_id("commits-table-select").select_option("story.anomalies")
            page.get_by_test_id("commit-dag-svg").wait_for(state="visible", timeout=15000)
            time.sleep(6.5)
            page.screenshot(path=str(OUT_DIR / sc["shot"]))
            page.evaluate("window.scrollTo({ top: 340, behavior: 'smooth' })")
            time.sleep(6.5)
            page.evaluate("window.scrollTo({ top: 0, behavior: 'smooth' })")
            time.sleep(2.0)
            page.get_by_test_id("commits-table-select").select_option("mart.daily_revenue")
            time.sleep(5.5)
            hold_until(t_start, t0, voice_durs[sc["id"]] + 2.0)

            # --- SCENE 3: CI/CD Planned Release Push & Live A/B Pipeline ---
            sc = SCENES[2]
            t0 = start_scene(sc)
            page.get_by_test_id("tab-actions").click()
            page.get_by_test_id("release-pipeline-panel").wait_for(state="visible", timeout=15000)
            time.sleep(1.2)
            # Open Push Planned Release / A-B Candidate modal
            page.get_by_test_id("push-planned-release-btn").click()
            page.locator("form button:has-text('Push Planned Release')").wait_for(state="visible", timeout=10000)
            # Fill clean realistic planned release targeting mart.daily_revenue on an isolated branch
            modal = page.locator(".modal-card").first
            inputs = modal.locator("input.input")
            inputs.nth(0).fill("mart.daily_revenue")
            inputs.nth(1).fill("ab_daily_rev_v2")
            inputs.nth(2).fill("2.0.0-ab")
            inputs.nth(3).fill("cron(0 6 * * ? *)")
            inputs.nth(4).fill("Planned release: Daily Revenue v2.0 A/B candidate")
            modal.locator("textarea").fill(
                "SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DECIMAL(18, 2)) AS revenue\n"
                "FROM lake.mart.clean_orders\n"
                "WHERE amount > 0\n"
                "GROUP BY day"
            )
            time.sleep(2.4)
            modal.locator("button[type='submit']").click()
            # Wait for modal to close after live LakeSail build + PR creation
            try:
                modal.wait_for(state="hidden", timeout=45000)
            except Exception:
                err_txt = modal.locator(".banner-error").inner_text() if modal.locator(".banner-error").count() else "unknown modal error"
                raise RuntimeError(f"Push Planned Release modal failed: {err_txt}")
            time.sleep(1.6)
            page.screenshot(path=str(OUT_DIR / sc["shot"]))
            # Trigger live declarative workflow run
            trig = page.get_by_test_id("trigger-workflow-wf-data-ci")
            if trig.is_visible():
                trig.click()
                time.sleep(2.6)
            page.evaluate("window.scrollTo({ top: 380, behavior: 'smooth' })")
            time.sleep(2.0)
            page.evaluate("window.scrollTo({ top: 0, behavior: 'smooth' })")
            hold_until(t_start, t0, voice_durs[sc["id"]] + 2.0)

            # Remember newly created PR ID for clean post-demo cleanup
            try:
                prs = api_json("GET", "/api/prs")
                for pr in (prs if isinstance(prs, list) else []):
                    if pr.get("branch_name") == "ab_daily_rev_v2" and pr.get("status") not in ("CLOSED", "REJECTED"):
                        created_pr_id = pr.get("id")
                        break
            except Exception:
                pass

            # --- SCENE 4: Data Pull Requests & Guardrails ---
            sc = SCENES[3]
            t0 = start_scene(sc)
            page.get_by_test_id("tab-prs").click()
            page.get_by_test_id("pr-list").wait_for(state="visible", timeout=15000)
            first_pr = page.locator("[data-testid^='pr-item-']").first
            if first_pr.is_visible():
                first_pr.click()
                time.sleep(1.5)
            page.screenshot(path=str(OUT_DIR / sc["shot"]))
            approve_btn = page.get_by_test_id("pr-approve-btn")
            if approve_btn.is_visible() and approve_btn.is_enabled():
                approve_btn.click()
                time.sleep(1.8)
            page.evaluate("window.scrollTo({ top: 340, behavior: 'smooth' })")
            time.sleep(2.4)
            page.evaluate("window.scrollTo({ top: 0, behavior: 'smooth' })")
            hold_until(t_start, t0, voice_durs[sc["id"]] + 2.0)

            # --- SCENE 5: Cross-Schema Lineage & Dual-Version Migrations ---
            sc = SCENES[4]
            t0 = start_scene(sc)
            page.get_by_test_id("tab-lineage").click()
            page.get_by_test_id("lineage-dag-svg").wait_for(state="visible", timeout=15000)
            time.sleep(3.5)
            page.screenshot(path=str(OUT_DIR / sc["shot"]))
            br = page.get_by_test_id("blast-radius-select")
            if br.is_visible():
                opts = br.locator("option").all_text_contents()
                for cand in ("raw.orders", "story.readings"):
                    if any(cand in o for o in opts):
                        br.select_option(label=next(o for o in opts if cand in o))
                        break
            time.sleep(4.0)
            page.get_by_test_id("migrations-panel").scroll_into_view_if_needed()
            time.sleep(7.5)
            page.evaluate("window.scrollTo({ top: 0, behavior: 'smooth' })")
            hold_until(t_start, t0, voice_durs[sc["id"]] + 2.0)

            # --- SCENE 6: Data Integrations & Asset Health ---
            sc = SCENES[5]
            t0 = start_scene(sc)
            page.get_by_test_id("tab-integrations").click()
            page.get_by_test_id("integrations-panel").wait_for(state="visible", timeout=15000)
            time.sleep(6.5)
            page.get_by_test_id("tab-health").click()
            page.get_by_test_id("evaluate-health-btn").wait_for(state="visible", timeout=15000)
            page.get_by_test_id("evaluate-health-btn").click()
            time.sleep(5.5)
            page.screenshot(path=str(OUT_DIR / sc["shot"]))
            page.evaluate("window.scrollTo({ top: 340, behavior: 'smooth' })")
            time.sleep(4.5)
            page.evaluate("window.scrollTo({ top: 0, behavior: 'smooth' })")
            hold_until(t_start, t0, voice_durs[sc["id"]] + 2.0)

            # --- SCENE 7: Plugins (dbt-iceage) & Enterprise Multi-Cloud Settings ---
            sc = SCENES[6]
            t0 = start_scene(sc)
            page.get_by_test_id("tab-plugins").click()
            page.get_by_test_id("plugin-runner").wait_for(state="visible", timeout=15000)
            time.sleep(1.2)
            run_btn = page.get_by_test_id("run-plugin-btn")
            if run_btn.is_visible():
                run_btn.click()
                time.sleep(5.5)
            page.get_by_test_id("tab-settings").click()
            page.get_by_test_id("guardrails-panel").wait_for(state="visible", timeout=15000)
            time.sleep(3.6)
            for sub in ("hooks", "keys", "git", "alerts", "storage"):
                page.get_by_test_id(f"settings-subtab-{sub}").click()
                time.sleep(3.8)
                if sub == "storage":
                    page.screenshot(path=str(OUT_DIR / sc["shot"]))
            hold_until(t_start, t0, voice_durs[sc["id"]] + 2.0)

            # Generous trailing tail so final spoken word never clips
            time.sleep(2.5)
            video = page.video
            context.close()
            browser.close()
            raw_webm = Path(video.path())
            shutil.copy2(raw_webm, tmp_dir / "raw.webm")

        if console_errors or page_errors:
            print(f"WARNING: console_errors={console_errors} page_errors={page_errors}")

        # Clean up our temporary demo A/B PR branch so live catalog tables stay tidy
        if created_pr_id:
            try:
                api_json(
                    "POST",
                    f"/api/prs/{created_pr_id}/close",
                    {"reason": "Demo recording complete — trial branch cleaned up", "reject": True},
                )
                print(f"Cleaned up temporary demo PR {created_pr_id}")
            except Exception as exc:
                print(f"Cleanup note: {exc}")

        # Mux video + time-aligned AvaNeural voiceover tracks into crisp <8 MB H.264/AAC MP4
        ffmpeg_cmd = ["ffmpeg", "-y", "-i", "/work/raw.webm"]
        filter_parts = []
        mix_inputs = []
        for idx, (offset_s, audio_path) in enumerate(audio_tracks, start=1):
            ffmpeg_cmd += ["-i", f"/work/{audio_path.name}"]
            delay_ms = max(0, int(round(offset_s * 1000)))
            filter_parts.append(f"[{idx}:a]adelay={delay_ms}|{delay_ms}[a{idx}]")
            mix_inputs.append(f"[a{idx}]")

        if audio_tracks:
            filter_str = (
                ";".join(filter_parts)
                + f";{''.join(mix_inputs)}amix=inputs={len(audio_tracks)}:normalize=0[aout]"
            )
            ffmpeg_cmd += [
                "-filter_complex", filter_str,
                "-map", "0:v", "-map", "[aout]",
                "-vf", "scale=1280:720:flags=lanczos",
                "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "26", "-preset", "slow",
                "-c:a", "aac", "-b:a", "64k", "-movflags", "+faststart",
                "/work/iceage-walkthrough.mp4",
            ]
        else:
            ffmpeg_cmd += [
                "-vf", "scale=1280:720:flags=lanczos",
                "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "26", "-preset", "slow",
                "-movflags", "+faststart",
                "/work/iceage-walkthrough.mp4",
            ]

        sh_script = tmp_dir / "encode.sh"
        sh_script.write_text(
            "#!/bin/sh\nset -e\n"
            "apt-get update -qq && apt-get install -y -qq --no-install-recommends ffmpeg >/dev/null\n"
            + " ".join(shlex.quote(arg) for arg in ffmpeg_cmd)
            + "\n",
            encoding="utf-8",
            newline="\n",
        )
        subprocess.run(
            ["docker", "run", "--rm", "-v", f"{tmp_dir}:/work", "python:3.12-slim", "sh", "/work/encode.sh"],
            check=True,
        )
        dest_mp4 = OUT_DIR / "iceage-walkthrough.mp4"
        shutil.copy2(tmp_dir / "iceage-walkthrough.mp4", dest_mp4)
        print(f"Saved narrated MP4: {dest_mp4} ({dest_mp4.stat().st_size / 1024:.0f} KB)")
        build_gif(dest_mp4, OUT_DIR / "iceage-walkthrough-preview.gif")


if __name__ == "__main__":
    record()
