#!/usr/bin/env python3
"""Record one silent video per guided tour of the replay demo, with WebVTT captions and a poster.

Drives the built demo in `site/demo/` (run `npm run build:demo` in web/ first) through each tour
with Playwright, serving `site/` locally with the headers Cloudflare Pages applies from
`site/_headers`, so the videos show the demo as visitors get it (light theme, the demo default).

Writes, for each tour id:
    site/assets/video/<id>.webm            VP8, 1280x720, no audio
    site/assets/video/<id>.jpg             poster, 1280x720
    site/assets/video/captions/<id>.vtt    the tour's DO and "What IceAge did" text, timed

Needs Playwright for Python and the ffmpeg Playwright installs (found under
%LOCALAPPDATA%/ms-playwright or ~/.cache/ms-playwright, or pass --ffmpeg).

    python scripts/record-tour-videos.py [--only ship-v2,revert]
"""
from __future__ import annotations

import argparse
import functools
import glob
import http.server
import json
import os
import re
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from playwright.sync_api import Page, sync_playwright

ROOT = Path(__file__).resolve().parents[1]
SITE = ROOT / "site"
OUT = SITE / "assets" / "video"
SIZE = {"width": 1280, "height": 720}
READ_PAUSE = 3.5    # seconds a step stays on screen before anything happens
RESULT_PAUSE = 3.5  # seconds a result stays on screen after a click

# A visible pointer for the recording (headless Chrome draws none). Injected by Playwright, not
# part of the demo, and styled through CSSOM, so the page's CSP needs no change.
CURSOR_JS = r"""
(() => {
  if (window.__recCursor) return;
  const make = () => {
    const c = document.createElement('div');
    c.setAttribute('aria-hidden', 'true');
    const s = c.style;
    s.position = 'fixed'; s.left = '640px'; s.top = '360px'; s.width = '22px'; s.height = '22px';
    s.zIndex = '2147483647'; s.pointerEvents = 'none'; s.borderRadius = '50%';
    s.background = 'rgba(14, 116, 144, 0.35)'; s.border = '2px solid #0e7490';
    s.boxShadow = '0 0 0 2px rgba(255,255,255,0.9), 0 2px 8px rgba(0,0,0,0.35)';
    s.transform = 'translate(-50%, -50%)'; s.transition = 'transform 140ms ease';
    document.documentElement.appendChild(c);
    let x = 640, y = 360;
    window.__recCursor = {
      move(tx, ty, ms) {
        const sx = x, sy = y, t0 = performance.now();
        return new Promise((done) => {
          const step = (now) => {
            const k = Math.min(1, (now - t0) / ms);
            const e = k < 0.5 ? 2 * k * k : 1 - Math.pow(-2 * k + 2, 2) / 2;
            x = sx + (tx - sx) * e; y = sy + (ty - sy) * e;
            s.left = x + 'px'; s.top = y + 'px';
            if (k < 1) requestAnimationFrame(step); else done();
          };
          requestAnimationFrame(step);
        });
      },
      press() {
        s.transform = 'translate(-50%, -50%) scale(0.65)';
        setTimeout(() => { s.transform = 'translate(-50%, -50%) scale(1)'; }, 180);
      },
    };
  };
  if (document.documentElement) make(); else document.addEventListener('DOMContentLoaded', make);
})();
"""


# --------------------------------------------------------------------------------------------
# Static server that applies site/_headers like Cloudflare Pages
# --------------------------------------------------------------------------------------------

def header_rules() -> list[tuple[re.Pattern, list[tuple[str, str]]]]:
    rules: list = []
    cur = None
    for line in (SITE / "_headers").read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if not line.startswith((" ", "\t")):
            cur = (re.compile("^" + re.escape(line.strip()).replace(r"\*", ".*") + "$"), [])
            rules.append(cur)
        elif cur is not None and line.strip().startswith("!"):  # "! Name" drops a header set above
            cur[1].append(("!", line.strip()[1:].strip()))
        elif cur is not None:
            k, v = line.strip().split(":", 1)
            cur[1].append((k.strip(), v.strip()))
    return rules


def serve(port: int) -> http.server.ThreadingHTTPServer:
    rules = header_rules()

    class Handler(http.server.SimpleHTTPRequestHandler):
        def end_headers(self) -> None:
            path = self.path.split("?")[0]
            out: list[tuple[str, str]] = []
            for rx, headers in rules:  # in file order, like Cloudflare Pages
                if rx.match(path):
                    for k, v in headers:
                        if k == "!":
                            out = [(a, b) for a, b in out if a.lower() != v.lower()]
                        else:
                            out.append((k, v))
            for k, v in out:
                self.send_header(k, v)
            super().end_headers()

        def log_message(self, *args) -> None:
            pass

    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", port), functools.partial(Handler, directory=str(SITE)))
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


# --------------------------------------------------------------------------------------------
# Recording helpers
# --------------------------------------------------------------------------------------------

class Rec:
    """Drives one tour and keeps caption cues, timed from the moment the page was created."""

    def __init__(self, page: Page) -> None:
        self.page = page
        self.t0 = time.monotonic()
        self.cues: list[tuple[float, float, str]] = []
        self.step: dict | None = None
        self.step_start = 0.0
        self.did_at: float | None = None

    def now(self) -> float:
        return time.monotonic() - self.t0

    def pause(self, seconds: float) -> None:
        self.page.wait_for_timeout(int(seconds * 1000))

    def point(self, locator, ms: int = 700) -> None:
        locator.scroll_into_view_if_needed()
        box = locator.bounding_box()
        if not box:
            raise RuntimeError(f"not visible: {locator}")
        x, y = box["x"] + min(box["width"] / 2, 120), box["y"] + box["height"] / 2
        self.page.evaluate(f"window.__recCursor && window.__recCursor.move({x}, {y}, {ms})")
        self.page.mouse.move(x, y, steps=12)
        self.pause(ms / 1000 + 0.15)

    def press(self) -> None:
        self.page.evaluate("window.__recCursor && window.__recCursor.press()")

    def click(self, locator, settle: float = RESULT_PAUSE) -> None:
        self.point(locator)
        self.press()
        locator.click()
        self.mark_did()
        self.pause(settle)

    def mark_did(self) -> None:
        if self.did_at is None:
            self.did_at = self.now()

    def begin_step(self) -> None:
        self.close_step()
        tour = self.page.locator("[data-testid=demo-tour]")
        tour.locator(".demo-step-title").wait_for()
        self.step = {
            "title": tour.locator(".demo-step-title").inner_text().strip(),
            "blocks": [b.inner_text().strip() for b in tour.locator(".demo-step-block p").all()],
        }
        self.step_start = self.now()
        self.did_at = None
        self.pause(READ_PAUSE)

    def close_step(self) -> None:
        if not self.step:
            return
        end = self.now()
        todo, why = (self.step["blocks"] + ["", ""])[:2]
        split = self.did_at
        if not split or not (self.step_start + 1.5 < split < end - 1.5):
            split = (self.step_start + end) / 2
        self.cues.append((self.step_start, split, f"{self.step['title']}\nDo: {todo}"))
        self.cues.append((split, end, f"What IceAge did: {why}"))
        self.step = None

    def next(self) -> None:
        nxt = self.page.locator("[data-testid=demo-next]")
        self.point(nxt, 500)
        self.press()
        nxt.click()
        self.pause(1.0)
        self.begin_step()

    def wait_text(self, text: str) -> None:
        self.page.locator(".toast-stack, .demo-notices").filter(has_text=text).first.wait_for(timeout=8000)

    def dismiss_toasts(self) -> None:
        self.page.evaluate("document.querySelectorAll('.toast-stack button').forEach(b => b.click())")


# --------------------------------------------------------------------------------------------
# The tours: what a visitor would click, at a human pace
# --------------------------------------------------------------------------------------------

def run_sql(r: Rec, name: str, reveal: str | None = None, hold: float = 2.5) -> None:
    """Open a table's Data Preview and run the default query. With `reveal`, collapse the tour
    panel (it docks over the right of the result) and point at that column instead."""
    p = r.page
    r.click(p.get_by_text(name, exact=True).first, 1.2)
    r.click(p.get_by_role("button", name=re.compile("Data Preview")), 0.8)
    r.click(p.get_by_role("button", name="Run SQL"), 1.2)
    if reveal:
        r.click(p.locator("[data-testid=demo-tour] button[aria-label='Collapse tour']"), 0.4)
        r.point(p.locator("table").last.locator("th", has_text=reveal).first, 600)
    else:
        r.point(p.locator("table").last.locator("th").first, 600)
    r.pause(hold)


def open_audit(r: Rec) -> None:
    r.click(r.page.get_by_role("button", name="Access & Audit"), 2.0)


def tour_ship(r: Rec) -> None:
    p = r.page
    # The longest tour: keep the pauses shorter so it stays under 75 s.
    r.point(p.locator("[data-testid=pr-sample-added] td").first)
    r.pause(1.0)
    r.next()
    r.click(p.locator("[data-testid=pr-approve-btn]"), 2.0)
    r.wait_text("approved")
    r.dismiss_toasts()
    r.next()
    r.click(p.locator("[data-testid=pr-merge-btn]"), 2.0)
    r.wait_text("Merged")
    r.dismiss_toasts()
    r.next()
    r.click(p.get_by_text("v1-lts", exact=True).first, 0.8)
    r.click(p.get_by_role("button", name="Refresh LTS view").first, 0.8)
    r.click(p.locator(".modal-backdrop button", has_text="Refresh LTS view").last, 2.5)
    r.wait_text("SUCCEEDED")
    r.dismiss_toasts()
    r.next()
    run_sql(r, "orders_revenue_v1_lts", hold=1.5)
    run_sql(r, "orders_revenue", reveal="avg_order_value", hold=2.2)


def tour_hotfix(r: Rec) -> None:
    p = r.page
    r.point(p.locator("[data-testid=pr-sample-added] td", has_text="NULL").first)
    r.pause(2.0)
    r.point(p.locator("[data-testid=pr-sample-removed] td", has_text="400").first)
    r.pause(2.0)
    r.next()
    r.click(p.locator("[data-testid=pr-merge-btn]"), 4.5)
    r.wait_text("not_null(revenue)")
    r.dismiss_toasts()
    r.next()
    r.point(p.locator("tr", has_text="hotfix_bad_nulls").last)
    r.pause(2.5)
    r.click(p.locator("[data-testid=demo-event]"), 5.5)
    r.wait_text("belongs to open PR #2")
    r.next()
    open_audit(r)
    r.point(p.locator("tr", has_text="branch.fast_forward").first)
    r.pause(2.5)
    r.point(p.locator("tr", has_text="pr.merge").first)
    r.pause(2.5)


def tour_self(r: Rec) -> None:
    p = r.page
    r.point(p.get_by_text("author: iceage-release-bot", exact=False).first)
    r.pause(2.5)
    r.click(p.locator("[data-testid=pr-approve-btn]"), 7.0)
    r.wait_text("self-approval forbidden")
    r.dismiss_toasts()
    r.next()
    open_audit(r)
    r.point(p.locator("tr", has_text="iceage-release-bot").filter(has_text="DENIED").first)
    r.pause(4.0)
    chain = p.get_by_text(re.compile(r"chain", re.I)).first
    if chain.count():
        r.point(chain)
    r.pause(5.0)


def tour_revert(r: Rec, reason: str) -> None:
    p = r.page
    snap = p.evaluate("document.querySelector('[data-testid=demo-tour]').innerText.match(/commit (\\d{6,})/)[1]")
    btn = p.locator(f"[data-testid^='revert-btn-{snap}']").first
    r.point(btn)
    r.pause(2.5)
    r.next()
    r.click(btn, 1.0)
    field = p.locator(".modal-backdrop input.input").first
    r.point(field, 500)
    field.click()
    field.type(reason, delay=22)
    r.mark_did()
    r.click(p.locator(".modal-backdrop button", has_text="Revert").last)
    r.wait_text("Revert")
    r.dismiss_toasts()
    r.next()
    run_sql(r, "orders_revenue")
    r.next()
    open_audit(r)
    r.point(p.locator("tr", has_text="table.revert").first)
    r.pause(4.0)


def tour_branches(r: Rec) -> None:
    p = r.page
    for name in ("main", "lts_v1", "release_v1_0", "feat_v2_enrichment", "hotfix_bad_nulls"):
        r.point(p.locator("tr", has_text=name).last, 600)
        r.pause(1.3)
    r.next()
    r.point(p.get_by_text("Checks failing").first)
    r.pause(2.5)
    r.point(p.get_by_text("Ready", exact=True).first)
    r.pause(2.5)
    r.next()
    r.click(p.get_by_text("v1-lts", exact=True).first, 3.5)
    r.click(p.get_by_text("v2-current", exact=True).first, 3.5)


def tour_adopt(r: Rec) -> None:
    p = r.page
    r.click(p.locator("[data-testid=demo-event]"), 1.5)
    table = p.locator("select").filter(has=p.locator("option", has_text="legacy.orders_daily")).first
    r.point(table)
    table.select_option(label="legacy.orders_daily")
    r.pause(4.0)
    r.next()
    r.click(p.locator("[data-testid=demo-event]"), 1.5)
    r.click(p.get_by_role("button", name="Take me there"), 2.0)
    r.point(p.locator("[data-testid=pr-sample-rows]"))
    r.pause(2.5)
    r.next()
    r.click(p.locator("[data-testid=pr-approve-btn]"), 2.0)
    r.click(p.locator("[data-testid=pr-merge-btn]"))
    r.wait_text("Merged")
    r.dismiss_toasts()
    r.next()
    table = p.locator("select").filter(has=p.locator("option", has_text="legacy.orders_daily")).first
    table.select_option(label="legacy.orders_daily")
    r.pause(1.0)
    r.point(p.get_by_text("SIGNED_VERIFIED").first)
    r.pause(4.0)


# --------------------------------------------------------------------------------------------
# Output
# --------------------------------------------------------------------------------------------

def vtt_time(t: float) -> str:
    t = max(0.0, t)
    h, rem = divmod(t, 3600)
    m, s = divmod(rem, 60)
    return f"{int(h):02d}:{int(m):02d}:{s:06.3f}"


def write_vtt(path: Path, cues: list[tuple[float, float, str]], offset: float, duration: float) -> None:
    lines = ["WEBVTT", ""]
    n = 0
    for start, end, text in cues:
        start, end = max(0.0, start - offset), min(duration, end - offset)
        if end - start < 0.5:
            continue
        n += 1
        lines += [str(n), f"{vtt_time(start)} --> {vtt_time(end)}", text.replace("-->", "->"), ""]
    path.write_text("\n".join(lines), encoding="utf-8")


def video_length(ffmpeg: str, path: Path) -> float | None:
    """Length in seconds that ffmpeg reports for a file, or None."""
    err = subprocess.run([ffmpeg, "-hide_banner", "-i", str(path)], capture_output=True, text=True).stderr
    m = re.search(r"Duration: (\d+):(\d+):(\d+(?:\.\d+)?)", err)
    return int(m[1]) * 3600 + int(m[2]) * 60 + float(m[3]) if m else None


def find_ffmpeg(explicit: str | None) -> str:
    """An ffmpeg that decodes and encodes VP8 (libvpx), the codec Playwright records in.

    Playwright ships several minimal builds; not all of them decode VP8, so try each.
    """
    candidates = [explicit] if explicit else []
    for root in (os.environ.get("LOCALAPPDATA", ""), str(Path.home() / ".cache")):
        candidates += sorted(glob.glob(os.path.join(root, "ms-playwright", "ffmpeg-*", "ffmpeg*")), reverse=True)
    if shutil.which("ffmpeg"):
        candidates.append(shutil.which("ffmpeg"))
    for exe in candidates:
        try:
            enc = subprocess.run([exe, "-hide_banner", "-encoders"], capture_output=True, text=True).stdout
            dec = subprocess.run([exe, "-hide_banner", "-decoders"], capture_output=True, text=True).stdout
        except OSError:
            continue
        if re.search(r"\(codec vp8\)", enc) and re.search(r"\(codec vp8\)", dec):
            return exe
    raise SystemExit("no ffmpeg that decodes and encodes VP8 was found; pass --ffmpeg")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--only", default="", help="comma-separated tour ids")
    ap.add_argument("--port", type=int, default=18310)
    ap.add_argument("--ffmpeg")
    ap.add_argument("--bitrate", default="400k", help="VP8 target bitrate (keeps 75 s under 4 MB)")
    args = ap.parse_args()

    if not (SITE / "demo" / "index.html").exists():
        raise SystemExit("site/demo/ is missing: run `npm run build:demo` in web/ first")
    recording = json.loads((ROOT / "web" / "src" / "demo" / "recording.json").read_text(encoding="utf-8"))
    reason = recording["meta"]["revert_reason"]
    tours = {
        "ship-v2": tour_ship,
        "blocked-hotfix": tour_hotfix,
        "no-self-approval": tour_self,
        "revert": lambda r: tour_revert(r, reason),
        "branches": tour_branches,
        "adopt": tour_adopt,
    }
    only = [t for t in args.only.split(",") if t] or list(tours)
    ffmpeg = find_ffmpeg(args.ffmpeg)
    (OUT / "captions").mkdir(parents=True, exist_ok=True)
    httpd = serve(args.port)
    origin = f"http://127.0.0.1:{args.port}/"
    failures = []
    try:
        with sync_playwright() as pw:
            try:
                browser = pw.chromium.launch()
            except Exception:  # Playwright's own Chromium build is not installed: use local Chrome
                browser = pw.chromium.launch(channel="chrome")
            for tour_id in only:
                tmp = Path(tempfile.mkdtemp())  # raw recording; removed even if the tour fails
                try:
                    ctx = browser.new_context(viewport=SIZE, record_video_dir=str(tmp), record_video_size=SIZE)
                    ctx.add_init_script(CURSOR_JS)
                    page = ctx.new_page()
                    problems: list[str] = []
                    page.on("console", lambda m, pr=problems: pr.append(f"console.{m.type}: {m.text}")
                            if m.type in ("error", "warning") else None)
                    page.on("pageerror", lambda e, pr=problems: pr.append(f"pageerror: {e}"))
                    page.on("request", lambda q, pr=problems: pr.append(f"external request: {q.url}")
                            if not q.url.startswith(origin) else None)
                    rec = Rec(page)
                    page.goto(origin + f"demo/#/tour/{tour_id}")
                    page.locator("[data-testid=demo-tour] .demo-step-title").wait_for()
                    page.wait_for_timeout(1800)
                    lead_in = rec.now()  # cut the page load from the start of the video
                    page.screenshot(path=str(OUT / f"{tour_id}.jpg"), type="jpeg", quality=80)
                    rec.begin_step()
                    tours[tour_id](rec)
                    rec.pause(1.5)
                    rec.close_step()
                    duration = rec.now() - lead_in
                    raw = Path(page.video.path())
                    stopped = rec.now()
                    ctx.close()
                    # The recording does not start exactly when the page is created, so line the
                    # clock up from the end instead: the raw file stops when the context closes.
                    raw_len = video_length(ffmpeg, raw)
                    start = stopped - raw_len if raw_len else 0.0
                    out = OUT / f"{tour_id}.webm"
                    subprocess.run(
                        [ffmpeg, "-y", "-loglevel", "error", "-ss", f"{max(0.0, lead_in - start):.2f}", "-i", str(raw),
                         "-t", f"{duration:.2f}", "-an", "-c:v", "libvpx", "-b:v", args.bitrate, "-crf", "8",
                         "-deadline", "good", "-cpu-used", "2", "-auto-alt-ref", "1", "-lag-in-frames", "16",
                         str(out)],
                        check=True)
                    write_vtt(OUT / "captions" / f"{tour_id}.vtt", rec.cues, lead_in, duration)
                finally:
                    shutil.rmtree(tmp, ignore_errors=True)
                size = out.stat().st_size
                print(f"{tour_id}: {duration:.1f}s, {size / 1024:.0f} KiB, video clock offset {start:+.2f}s, "
                      f"problems: {problems or 'none'}")
                if problems or not 30 <= duration <= 75 or size > 4 * 1024 * 1024:
                    failures.append(tour_id)
            browser.close()
    finally:
        httpd.shutdown()
    if failures:
        raise SystemExit(f"check these tours: {', '.join(failures)} (problems, 30-75 s length, or over 4 MB)")


if __name__ == "__main__":
    main()
