"""Shared pieces of the FDE staging harness: config, deterministic data, API and catalog clients.

Everything here is deterministic for a given seed. No secrets are stored in this folder: tokens
are generated per run and written under the run directory, which is outside the repository.
"""

from __future__ import annotations

import datetime as dt
import json
import os
import random
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent

# Infrastructure (the IceAge quickstart stack, infra services only).
REST_URI = os.environ.get("FDE_REST_URI", "http://127.0.0.1:18181")
S3_ENDPOINT = os.environ.get("FDE_S3_ENDPOINT", "http://127.0.0.1:19000")
SAIL_REMOTE = os.environ.get("FDE_SAIL_REMOTE", "sc://127.0.0.1:15051")
S3_KEY, S3_SECRET = "admin", "password"
CATALOG_ID = "site-a"

START_DAY = dt.date(2026, 11, 1)
INITIAL_DAYS = 14
PAYMENTS_PER_DAY = 40
N_CUSTOMERS = 120


def runs_root() -> Path:
    root = Path(os.environ.get("FDE_RUNS_DIR", HERE / "runs"))
    root.mkdir(parents=True, exist_ok=True)
    return root


@dataclass
class Cell:
    """One experiment cell: a scenario, an arm and a namespace prefix."""

    scenario: str
    arm: str
    seed: int = 7
    slot: int = 0  # parallel slot -> ports

    @property
    def id(self) -> str:
        return f"{self.scenario.lower()}{self.arm.lower()}r{self.seed}"

    def ns(self, base: str) -> str:
        return f"{self.id}_{base}"

    def t(self, base_fqn: str) -> str:
        ns, name = base_fqn.split(".")
        return f"{self.ns(ns)}.{name}"

    @property
    def producer_port(self) -> int:
        return 18200 + 2 * self.slot

    @property
    def consumer_port(self) -> int:
        return 18201 + 2 * self.slot

    @property
    def dir(self) -> Path:
        d = runs_root() / self.id
        d.mkdir(parents=True, exist_ok=True)
        return d

    def save(self, **extra) -> None:
        state = self.state()
        state.update({"scenario": self.scenario, "arm": self.arm, "seed": self.seed, "slot": self.slot})
        state.update(extra)
        (self.dir / "state.json").write_text(json.dumps(state, indent=1))

    def state(self) -> dict:
        p = self.dir / "state.json"
        return json.loads(p.read_text()) if p.exists() else {}

    @staticmethod
    def load(cell_id: str) -> "Cell":
        st = json.loads((runs_root() / cell_id / "state.json").read_text())
        return Cell(st["scenario"], st["arm"], st["seed"], st.get("slot", 0))


# ---------------------------------------------------------------- deterministic data

def day_str(i: int) -> str:
    return (START_DAY + dt.timedelta(days=i)).isoformat()


def customers(seed: int) -> list[dict]:
    rng = random.Random(seed * 1000 + 1)
    segs, regs = ["smb", "mid", "enterprise"], ["us-east", "us-west", "eu", "apac"]
    rows = []
    for c in range(1, N_CUSTOMERS + 1):
        rows.append({"customer_id": c, "segment": rng.choice(segs),
                     "region": rng.choice(regs) if c % 13 else None, "updated_at": "2026-10-01"})
    for c in rng.sample(range(1, N_CUSTOMERS + 1), 8):  # later CRM updates -> duplicates
        rows.append({"customer_id": c, "segment": "enterprise", "region": "eu", "updated_at": "2026-10-20"})
    return rows


def payments_for_day(seed: int, day_index: int) -> tuple[list[dict], list[dict]]:
    """Payments and their events for one day. Payment ids are globally unique per day index."""
    rng = random.Random(seed * 100003 + day_index)
    pays, events = [], []
    for k in range(PAYMENTS_PER_DAY):
        pid = day_index * 1000 + k + 1
        amt = round(rng.uniform(5, 500), 2)
        if k % 20 == 19:
            amt = -amt  # refund
        cid = None if k % 30 == 29 else rng.randint(1, N_CUSTOMERS)
        cur = "EUR" if k % 6 == 5 else "USD"
        pays.append({"payment_id": pid, "customer_id": cid, "day": day_str(day_index),
                     "amount": amt, "currency": cur})
        events.append({"payment_id": pid, "status": "authorized"})
        events.append({"payment_id": pid, "status": "captured"})
    return pays, events


def raw_upto(seed: int, last_day_index: int) -> tuple[list[dict], list[dict]]:
    pays, evs = [], []
    for d in range(last_day_index + 1):
        p, e = payments_for_day(seed, d)
        pays += p
        evs += e
    return pays, evs


# ---------------------------------------------------------------- clients

def catalog():
    from pyiceberg.catalog.rest import RestCatalog

    return RestCatalog("fde", uri=REST_URI, **{
        "s3.endpoint": S3_ENDPOINT, "s3.access-key-id": S3_KEY,
        "s3.secret-access-key": S3_SECRET, "s3.region": "us-east-1"})


def read_main(fqn: str) -> list[dict] | None:
    """Rows of a table's current main snapshot, decimals as float. None if the table is missing."""
    try:
        t = catalog().load_table(fqn)
    except Exception:
        return None
    if t.current_snapshot() is None:
        return []
    rows = t.scan().to_arrow().to_pylist()
    for r in rows:
        for k, v in r.items():
            if v is not None and type(v).__name__ == "Decimal":
                r[k] = float(v)
    return rows


def read_snapshot(fqn: str, snapshot_id: int) -> list[dict] | None:
    try:
        t = catalog().load_table(fqn)
        rows = t.scan(snapshot_id=int(snapshot_id)).to_arrow().to_pylist()
    except Exception:
        return None
    for r in rows:
        for k, v in r.items():
            if v is not None and type(v).__name__ == "Decimal":
                r[k] = float(v)
    return rows


@dataclass
class Api:
    base: str
    token: str
    timeout: float = 300.0
    log: list = field(default_factory=list)

    def call(self, method: str, path: str, body=None) -> tuple[int, object]:
        if body is None and method in ("POST", "PUT"):
            body = {}  # the server parses a JSON body on these routes; an empty one is an error
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(self.base + path, data=data, method=method, headers={
            "Authorization": f"Bearer {self.token}", "content-type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as r:
                status, raw = r.status, r.read()
        except urllib.error.HTTPError as e:
            status, raw = e.code, e.read()
        try:
            out = json.loads(raw) if raw else None
        except json.JSONDecodeError:
            out = raw.decode(errors="replace")
        self.log.append({"t": time.time(), "m": method, "p": path, "s": status})
        return status, out

    def get(self, path):
        return self.call("GET", path)

    def post(self, path, body=None):
        return self.call("POST", path, body if body is not None else {})

    def put(self, path, body):
        return self.call("PUT", path, body)

    def ok(self, method, path, body=None):
        s, out = self.call(method, path, body)
        if s >= 300:
            raise RuntimeError(f"{method} {path} -> {s}: {str(out)[:400]}")
        return out


def wait_http(url: str, seconds: int = 90) -> None:
    end = time.time() + seconds
    while time.time() < end:
        try:
            with urllib.request.urlopen(url, timeout=3) as r:
                if r.status == 200:
                    return
        except Exception:
            pass
        time.sleep(1)
    raise TimeoutError(url)


def now_iso() -> str:
    return dt.datetime.now(dt.timezone.utc).isoformat(timespec="seconds")
