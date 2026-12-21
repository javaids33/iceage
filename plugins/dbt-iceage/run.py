#!/usr/bin/env python3
"""
dbt-iceage: IceAge cli_jsonrpc plugin for dbt models and schema tests.

Implements the IceAge Plugin JSON-RPC 2.0 protocol (SPEC.md §5.3):
  - Reads 1 JSON-RPC 2.0 request line from stdin
  - Executes `compile_and_test`, `run_model_pr`, or `health_check`
  - Writes 1 JSON-RPC 2.0 response line to stdout

Works out-of-the-box with Python 3 stdlib (no external dependencies required)
on standard dbt projects (`dbt_project.yml`, `models/*.sql`, `models/schema.yml`),
and optionally delegates to the `dbt` CLI when `use_dbt_cli: true` is passed
and `dbt` is installed in PATH.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

PLUGIN_DIR = Path(__file__).resolve().parent
DEFAULT_PROJECT_DIR = PLUGIN_DIR / "sample_project"

RE_CONFIG_BLOCK = re.compile(r"\{\{\s*config\((.*?)\)\s*\}\}", re.DOTALL)
RE_SOURCE = re.compile(
    r"\{\{\s*source\(\s*['\"]([A-Za-z0-9_]+)['\"]\s*,\s*['\"]([A-Za-z0-9_]+)['\"]\s*\)\s*\}\}"
)
RE_REF = re.compile(
    r"\{\{\s*ref\(\s*['\"]([A-Za-z0-9_]+)['\"]\s*\)\s*\}\}"
)
RE_JINJA_COMMENT = re.compile(r"\{#.*?#\}", re.DOTALL)
RE_KV_ARG = re.compile(
    r"([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(?:'([^']*)'|\"([^\"]*)\"|([A-Za-z0-9_.-]+))"
)
RE_IDENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
RE_SECRET = re.compile(
    r"(?i)(aws_secret_access_key|password|secret|token|authorization)\s*[:=]\s*([^\s,;'\"]+)"
)


def redact_secrets(text: str) -> str:
    return RE_SECRET.sub(lambda m: f"{m.group(1)}=***", text)


# ---------------------------------------------------------------------------
# Lightweight stdlib YAML parser for dbt_project.yml and schema.yml
# ---------------------------------------------------------------------------

def _strip_yaml_comment(line: str) -> str:
    in_single = False
    in_double = False
    for idx, ch in enumerate(line):
        if ch == "'" and not in_double:
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        elif ch == "#" and not in_single and not in_double:
            if idx == 0 or line[idx - 1].isspace():
                return line[:idx]
    return line


def _parse_scalar(val: str) -> Any:
    s = val.strip()
    if s == "" or s in ("null", "Null", "NULL", "~"):
        return None
    if s in ("true", "True", "TRUE"):
        return True
    if s in ("false", "False", "FALSE"):
        return False
    if (s.startswith("'") and s.endswith("'")) or (s.startswith('"') and s.endswith('"')):
        return s[1:-1]
    if s.startswith("[") and s.endswith("]"):
        inner = s[1:-1].strip()
        if not inner:
            return []
        return [_parse_scalar(part) for part in _split_inline_csv(inner)]
    if s.startswith("{") and s.endswith("}"):
        inner = s[1:-1].strip()
        if not inner:
            return {}
        out: dict[str, Any] = {}
        for part in _split_inline_csv(inner):
            if ":" in part:
                k, v = part.split(":", 1)
                out[str(_parse_scalar(k)).strip()] = _parse_scalar(v)
        return out
    if re.fullmatch(r"-?\d+", s):
        return int(s)
    if re.fullmatch(r"-?\d+\.\d+", s):
        return float(s)
    return s


def _split_inline_csv(inner: str) -> list[str]:
    parts: list[str] = []
    cur: list[str] = []
    in_single = False
    in_double = False
    for ch in inner:
        if ch == "'" and not in_double:
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        elif ch == "," and not in_single and not in_double:
            parts.append("".join(cur).strip())
            cur = []
            continue
        cur.append(ch)
    if cur:
        parts.append("".join(cur).strip())
    return parts


def parse_simple_yaml(text: str) -> Any:
    """Parse standard YAML subset used in dbt_project.yml and schema.yml."""
    try:
        import yaml  # type: ignore

        return yaml.safe_load(text) or {}
    except ImportError:
        pass

    tokens: list[tuple[int, str]] = []
    for raw in text.splitlines():
        cleaned = _strip_yaml_comment(raw).rstrip()
        if not cleaned.strip():
            continue
        indent = len(cleaned) - len(cleaned.lstrip(" "))
        tokens.append((indent, cleaned.strip()))

    if not tokens:
        return {}

    def parse_block(idx: int, min_indent: int) -> tuple[Any, int]:
        if idx >= len(tokens):
            return {}, idx
        indent, first = tokens[idx]
        if first.startswith("- ") or first == "-":
            arr: list[Any] = []
            while idx < len(tokens):
                cur_indent, cur_text = tokens[idx]
                if cur_indent < indent:
                    break
                if cur_indent > indent:
                    break
                if not (cur_text.startswith("- ") or cur_text == "-"):
                    break
                rest = cur_text[1:].strip() if cur_text == "-" else cur_text[2:].strip()
                if not rest:
                    child, idx = parse_block(idx + 1, cur_indent + 1)
                    arr.append(child)
                elif ":" in rest and not (
                    (rest.startswith("'") and rest.endswith("'"))
                    or (rest.startswith('"') and rest.endswith('"'))
                ):
                    key, val_part = rest.split(":", 1)
                    item: dict[str, Any] = {}
                    k = str(_parse_scalar(key)).strip()
                    v_str = val_part.strip()
                    idx += 1
                    if v_str == "":
                        child, idx = parse_block(idx, cur_indent + 2)
                        item[k] = child
                    else:
                        item[k] = _parse_scalar(v_str)
                    # Additional keys aligned with the item's key indentation
                    item_key_indent = cur_indent + 2
                    while idx < len(tokens) and tokens[idx][0] >= item_key_indent:
                        sub_indent, sub_text = tokens[idx]
                        if sub_text.startswith("- "):
                            break
                        if ":" not in sub_text:
                            idx += 1
                            continue
                        sk, sv = sub_text.split(":", 1)
                        sk_clean = str(_parse_scalar(sk)).strip()
                        sv_clean = sv.strip()
                        idx += 1
                        if sv_clean == "":
                            child, idx = parse_block(idx, sub_indent + 1)
                            item[sk_clean] = child
                        else:
                            item[sk_clean] = _parse_scalar(sv_clean)
                    arr.append(item)
                else:
                    arr.append(_parse_scalar(rest))
                    idx += 1
            return arr, idx

        obj: dict[str, Any] = {}
        while idx < len(tokens):
            cur_indent, cur_text = tokens[idx]
            if cur_indent < min_indent:
                break
            if cur_indent != indent and cur_indent < indent:
                break
            if cur_text.startswith("- "):
                break
            if ":" not in cur_text:
                idx += 1
                continue
            key, val_part = cur_text.split(":", 1)
            k = str(_parse_scalar(key)).strip()
            v_str = val_part.strip()
            idx += 1
            if v_str == "":
                if idx < len(tokens) and tokens[idx][0] > cur_indent:
                    child, idx = parse_block(idx, cur_indent + 1)
                    obj[k] = child
                elif idx < len(tokens) and tokens[idx][0] == cur_indent and tokens[idx][1].startswith("- "):
                    child, idx = parse_block(idx, cur_indent)
                    obj[k] = child
                else:
                    obj[k] = {}
            else:
                obj[k] = _parse_scalar(v_str)
        return obj, idx

    parsed, _ = parse_block(0, 0)
    return parsed


# ---------------------------------------------------------------------------
# dbt SQL + schema.yml engine
# ---------------------------------------------------------------------------

def _allowed_project_roots() -> list[Path]:
    roots = [PLUGIN_DIR.resolve(), Path.cwd().resolve()]
    extra = os.environ.get("ICEAGE_ALLOWED_PROJECT_ROOTS", "")
    for part in extra.split(os.pathsep):
        if part.strip():
            roots.append(Path(part.strip()).resolve())
    return roots


def resolve_project_dir(raw_dir: str | None) -> Path:
    if not raw_dir:
        return DEFAULT_PROJECT_DIR.resolve()
    if "\0" in str(raw_dir):
        raise ValueError("Invalid project_dir: NUL byte not allowed")

    plugin_root = PLUGIN_DIR.resolve()
    cwd_root = Path.cwd().resolve()
    allowed_roots = _allowed_project_roots()
    candidate = Path(raw_dir)

    if not candidate.is_absolute():
        rel_plugin = (plugin_root / candidate).resolve()
        if rel_plugin.is_relative_to(plugin_root) and rel_plugin.exists():
            return rel_plugin
        rel_cwd = (cwd_root / candidate).resolve()
        if rel_cwd.is_relative_to(cwd_root) and rel_cwd.exists():
            return rel_cwd
        workspace_root = plugin_root.parent.parent
        rel_ws = (workspace_root / candidate).resolve()
        if rel_ws.is_relative_to(workspace_root) and rel_ws.exists():
            return rel_ws
        if rel_plugin.is_relative_to(plugin_root):
            return rel_plugin
        if rel_cwd.is_relative_to(cwd_root):
            return rel_cwd
        raise ValueError(f"project_dir '{raw_dir}' escapes allowed plugin/working directories")

    resolved = candidate.resolve()
    if not any(resolved.is_relative_to(root) for root in allowed_roots):
        raise ValueError(f"project_dir '{raw_dir}' is outside allowed roots")
    return resolved


def extract_select_columns(sql: str) -> set[str]:
    """Extract projected column names/aliases from the outer SELECT list (best-effort)."""
    match = re.search(r"\bSELECT\b(.*?)\bFROM\b", sql, re.IGNORECASE | re.DOTALL)
    if not match:
        return set()
    select_clause = match.group(1)
    if re.search(r"(^|,|\s)\*(\s|,|$)", select_clause):
        return {"*"}
    cols: set[str] = set()
    # Split on top-level commas (outside parens)
    parts: list[str] = []
    cur: list[str] = []
    depth = 0
    for ch in select_clause:
        if ch == "(":
            depth += 1
        elif ch == ")" and depth > 0:
            depth -= 1
        elif ch == "," and depth == 0:
            parts.append("".join(cur))
            cur = []
            continue
        cur.append(ch)
    if cur:
        parts.append("".join(cur))

    for expr in parts:
        cleaned = expr.strip()
        if not cleaned:
            continue
        alias_match = re.search(r"\bAS\s+[`\"']?([A-Za-z_][A-Za-z0-9_]*)[`\"']?\s*$", cleaned, re.IGNORECASE)
        if alias_match:
            cols.add(alias_match.group(1).lower())
        else:
            ident_match = re.search(r"([A-Za-z_][A-Za-z0-9_]*)\s*$", cleaned)
            if ident_match:
                cols.add(ident_match.group(1).lower())
    return cols


def _resolve_model_path(project_root: Path, rel_mp: str) -> Path:
    if "\0" in str(rel_mp):
        raise ValueError("Invalid model-paths entry: NUL byte not allowed")
    mp_raw = Path(rel_mp)
    if mp_raw.is_absolute():
        raise ValueError(f"model-paths entry '{rel_mp}' must be relative to project_dir")
    mp = (project_root / mp_raw).resolve()
    if not mp.is_relative_to(project_root):
        raise ValueError(f"model-paths entry '{rel_mp}' escapes project_dir '{project_root}'")
    return mp


def parse_dbt_project(project_dir: Path, select: str | None = None) -> dict[str, Any]:
    project_root = project_dir.resolve()
    dbt_project_path = (project_root / "dbt_project.yml").resolve()
    if not dbt_project_path.is_relative_to(project_root):
        raise ValueError("dbt_project.yml escapes project_dir")
    if not dbt_project_path.is_file():
        raise FileNotFoundError(f"dbt_project.yml not found in {project_dir}")

    project_cfg = parse_simple_yaml(dbt_project_path.read_text(encoding="utf-8"))
    if not isinstance(project_cfg, dict):
        raise ValueError("dbt_project.yml did not parse to a mapping")

    project_name = str(project_cfg.get("name", "dbt_project"))
    model_paths = project_cfg.get("model-paths") or ["models"]
    if isinstance(model_paths, str):
        model_paths = [model_paths]

    default_schema = "mart"
    models_cfg = project_cfg.get("models")
    if isinstance(models_cfg, dict):
        proj_models = models_cfg.get(project_name)
        if isinstance(proj_models, dict) and proj_models.get("+schema"):
            default_schema = str(proj_models["+schema"])

    resolved_model_dirs = [_resolve_model_path(project_root, str(rel_mp)) for rel_mp in model_paths]

    # Load schema.yml files
    sources_map: dict[tuple[str, str], str] = {}
    schema_models: dict[str, dict[str, Any]] = {}
    for mp in resolved_model_dirs:
        if not mp.is_dir():
            continue
        for yml_file in sorted(list(mp.rglob("*.yml")) + list(mp.rglob("*.yaml"))):
            if not yml_file.resolve().is_relative_to(project_root):
                raise ValueError(f"Schema file '{yml_file}' escapes project_dir")
            doc = parse_simple_yaml(yml_file.read_text(encoding="utf-8"))
            if not isinstance(doc, dict):
                continue
            for src in doc.get("sources") or []:
                if not isinstance(src, dict):
                    continue
                src_name = str(src.get("name", ""))
                src_schema = str(src.get("schema") or src_name)
                for tbl in src.get("tables") or []:
                    if isinstance(tbl, dict) and tbl.get("name"):
                        tname = str(tbl["name"])
                        sources_map[(src_name, tname)] = f"{src_schema}.{tname}"
            for mdl in doc.get("models") or []:
                if isinstance(mdl, dict) and mdl.get("name"):
                    schema_models[str(mdl["name"])] = mdl

    # Load .sql models
    raw_models: dict[str, dict[str, Any]] = {}
    for mp in resolved_model_dirs:
        if not mp.is_dir():
            continue
        for sql_file in sorted(mp.rglob("*.sql")):
            resolved_sql = sql_file.resolve()
            if not resolved_sql.is_relative_to(project_root):
                raise ValueError(f"SQL model '{sql_file}' escapes project_dir")
            model_name = sql_file.stem
            raw_sql = resolved_sql.read_text(encoding="utf-8")
            cfg: dict[str, str] = {}
            for block in RE_CONFIG_BLOCK.findall(raw_sql):
                for k, v1, v2, v3 in RE_KV_ARG.findall(block):
                    cfg[k] = v1 or v2 or v3
            stripped = RE_JINJA_COMMENT.sub("", RE_CONFIG_BLOCK.sub("", raw_sql)).strip()
            schema_name = cfg.get("schema") or default_schema
            target_fqn = cfg.get("target") or f"{schema_name}.{model_name}"
            raw_models[model_name] = {
                "name": model_name,
                "path": str(resolved_sql.relative_to(project_root).as_posix()),
                "materialized": cfg.get("materialized", "table"),
                "schema": schema_name,
                "target": target_fqn,
                "raw_sql": raw_sql,
                "body_sql": stripped,
            }

    if not raw_models:
        raise ValueError(f"No .sql models found under {model_paths} in {project_dir}")

    # Resolve references and build dependency graph
    model_targets = {m_name: m_info["target"] for m_name, m_info in raw_models.items()}
    deps: dict[str, list[str]] = {}
    for m_name, m_info in raw_models.items():
        body = m_info["body_sql"]
        inputs_map: dict[str, str] = {}
        ref_deps: list[str] = []

        def _repl_source_iceage(match: re.Match[str]) -> str:
            sname, tname = match.group(1), match.group(2)
            fqn = sources_map.get((sname, tname), f"{sname}.{tname}")
            alias = f"{sname}_{tname}"
            inputs_map[alias] = fqn
            return "{{" + alias + "}}"

        def _repl_source_sql(match: re.Match[str]) -> str:
            sname, tname = match.group(1), match.group(2)
            return sources_map.get((sname, tname), f"{sname}.{tname}")

        def _repl_ref_iceage(match: re.Match[str]) -> str:
            ref_name = match.group(1)
            if ref_name not in model_targets:
                raise ValueError(f"Model '{m_name}' references unknown model '{ref_name}'")
            ref_deps.append(ref_name)
            inputs_map[ref_name] = model_targets[ref_name]
            return "{{" + ref_name + "}}"

        def _repl_ref_sql(match: re.Match[str]) -> str:
            ref_name = match.group(1)
            if ref_name not in model_targets:
                raise ValueError(f"Model '{m_name}' references unknown model '{ref_name}'")
            return model_targets[ref_name]

        iceage_sql = RE_REF.sub(_repl_ref_iceage, RE_SOURCE.sub(_repl_source_iceage, body))
        compiled_sql = RE_REF.sub(_repl_ref_sql, RE_SOURCE.sub(_repl_source_sql, body))

        m_info["inputs"] = inputs_map
        m_info["depends_on"] = sorted(set(ref_deps))
        m_info["iceage_sql"] = iceage_sql
        m_info["compiled_sql"] = compiled_sql
        m_info["projected_columns"] = sorted(extract_select_columns(compiled_sql))
        deps[m_name] = m_info["depends_on"]

    # Topological sort
    ordered_names: list[str] = []
    visiting: set[str] = set()
    visited: set[str] = set()

    def _visit(node: str) -> None:
        if node in visited:
            return
        if node in visiting:
            raise ValueError(f"Cyclic dbt ref dependency involving '{node}'")
        visiting.add(node)
        for d in deps.get(node, []):
            _visit(d)
        visiting.remove(node)
        visited.add(node)
        ordered_names.append(node)

    for name in sorted(raw_models.keys()):
        _visit(name)

    # Filter by select if requested
    selected_names = ordered_names
    if select:
        wanted = {s.strip() for s in select.split(",") if s.strip()}
        missing = wanted - set(raw_models.keys())
        if missing:
            raise ValueError(f"Selected model(s) not found: {', '.join(sorted(missing))}")
        selected_names = [n for n in ordered_names if n in wanted]

    return {
        "project_name": project_name,
        "project_version": str(project_cfg.get("version", "0.1.0")),
        "profile": str(project_cfg.get("profile", "default")),
        "models": [raw_models[n] for n in selected_names],
        "all_models_order": ordered_names,
        "schema_models": schema_models,
        "sources": {f"{k[0]}.{k[1]}": v for k, v in sources_map.items()},
    }


def evaluate_schema_checks_and_gates(
    parsed: dict[str, Any],
) -> tuple[list[dict[str, Any]], dict[str, list[dict[str, Any]]]]:
    """Validate schema.yml tests against compiled models and translate to IceAge gates."""
    checks: list[dict[str, Any]] = []
    gates_by_model: dict[str, list[dict[str, Any]]] = {}
    schema_models = parsed["schema_models"]

    for model in parsed["models"]:
        m_name = model["name"]
        target = model["target"]
        proj_cols = set(model["projected_columns"])
        has_star = "*" in proj_cols
        model_gates: list[dict[str, Any]] = [{"check": "min_rows", "value": 1}]

        s_model = schema_models.get(m_name)
        if not s_model:
            checks.append(
                {
                    "name": f"dbt_compile:{m_name}",
                    "ok": True,
                    "detail": f"Compiled {model['path']} -> {target} (no schema.yml tests declared)",
                }
            )
            gates_by_model[m_name] = model_gates
            continue

        checks.append(
            {
                "name": f"dbt_compile:{m_name}",
                "ok": True,
                "detail": f"Compiled {model['path']} -> {target} (inputs={list(model['inputs'].values())})",
            }
        )

        for col_entry in s_model.get("columns") or []:
            if not isinstance(col_entry, dict) or not col_entry.get("name"):
                continue
            col_name = str(col_entry["name"])
            if not RE_IDENT.fullmatch(col_name):
                raise ValueError(
                    f"Invalid column identifier '{col_name}' in schema.yml for model '{m_name}'"
                )
            col_exists = has_star or (col_name.lower() in proj_cols)
            for test in col_entry.get("tests") or []:
                if isinstance(test, str):
                    t_name = test
                    t_cfg: dict[str, Any] = {}
                elif isinstance(test, dict) and test:
                    t_name, raw_cfg = next(iter(test.items()))
                    t_cfg = raw_cfg if isinstance(raw_cfg, dict) else {}
                else:
                    continue

                if t_name == "not_null":
                    model_gates.append({"check": "not_null", "column": col_name})
                    checks.append(
                        {
                            "name": f"dbt_not_null:{m_name}.{col_name}",
                            "ok": col_exists,
                            "detail": (
                                f"Column '{col_name}' verified in SELECT projection; registered IceAge not_null gate"
                                if col_exists
                                else f"Column '{col_name}' missing from compiled SQL of '{m_name}'"
                            ),
                        }
                    )
                elif t_name == "unique":
                    model_gates.append({"check": "unique", "column": col_name})
                    checks.append(
                        {
                            "name": f"dbt_unique:{m_name}.{col_name}",
                            "ok": col_exists,
                            "detail": (
                                f"Column '{col_name}' verified in SELECT projection; registered IceAge unique gate"
                                if col_exists
                                else f"Column '{col_name}' missing from compiled SQL of '{m_name}'"
                            ),
                        }
                    )
                elif t_name == "accepted_values":
                    vals = t_cfg.get("values") or []
                    if vals:
                        escaped = ", ".join(
                            "'" + str(v).replace("'", "''") + "'" for v in vals
                        )
                        model_gates.append(
                            {
                                "check": "sql_assert",
                                "sql": f"SELECT COUNT(*) = 0 AS ok FROM {{{{table}}}} WHERE `{col_name}` NOT IN ({escaped})",
                            }
                        )
                    checks.append(
                        {
                            "name": f"dbt_accepted_values:{m_name}.{col_name}",
                            "ok": col_exists and len(vals) > 0,
                            "detail": (
                                f"Registered sql_assert gate for {col_name} in {vals}"
                                if col_exists and len(vals) > 0
                                else f"Invalid accepted_values test on {m_name}.{col_name}"
                            ),
                        }
                    )
                else:
                    checks.append(
                        {
                            "name": f"dbt_{t_name}:{m_name}.{col_name}",
                            "ok": col_exists,
                            "detail": f"Parsed dbt test '{t_name}' on {m_name}.{col_name}",
                        }
                    )

        gates_by_model[m_name] = model_gates

    return checks, gates_by_model


def maybe_run_dbt_cli(
    project_dir: Path,
    subcommand: str,
    target_profile: str | None,
    select: str | None,
    logs: list[str],
) -> tuple[bool, list[dict[str, Any]]]:
    """Optionally invoke `dbt` CLI if installed in PATH."""
    dbt_bin = shutil.which("dbt")
    if not dbt_bin:
        logs.append(
            "use_dbt_cli=true requested, but 'dbt' CLI was not found in PATH; using built-in dbt-iceage engine"
        )
        return True, [
            {
                "name": "dbt_cli_available",
                "ok": True,
                "detail": "dbt CLI not installed in PATH; fell back cleanly to built-in SQL/YAML compiler",
            }
        ]

    cmd = [dbt_bin, subcommand, "--project-dir", str(project_dir)]
    if target_profile:
        cmd.extend(["--target", str(target_profile)])
    if select:
        cmd.extend(["--select", str(select)])

    logs.append(f"Invoking external dbt CLI: {' '.join(cmd)}")
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(project_dir),
            capture_output=True,
            text=True,
            timeout=45,
            check=False,
        )
        combined = redact_secrets((proc.stdout or "") + "\n" + (proc.stderr or ""))
        for line in combined.splitlines()[-15:]:
            if line.strip():
                logs.append(f"[dbt] {line}")
        ok = proc.returncode == 0
        return ok, [
            {
                "name": f"dbt_cli_{subcommand}",
                "ok": ok,
                "detail": f"`dbt {subcommand}` exited with code {proc.returncode}",
            }
        ]
    except subprocess.TimeoutExpired:
        logs.append(f"`dbt {subcommand}` timed out after 45s")
        return False, [
            {
                "name": f"dbt_cli_{subcommand}",
                "ok": False,
                "detail": f"`dbt {subcommand}` timed out after 45s",
            }
        ]


# ---------------------------------------------------------------------------
# Action handlers
# ---------------------------------------------------------------------------

def handle_compile_and_test(
    inputs: dict[str, Any], context: dict[str, Any]
) -> dict[str, Any]:
    project_dir = resolve_project_dir(inputs.get("project_dir"))
    select = inputs.get("select")
    target_profile = inputs.get("target_profile")
    use_dbt_cli = bool(inputs.get("use_dbt_cli", False))

    logs = [
        f"dbt-iceage compile_and_test on project_dir={project_dir}",
        f"context catalog={context.get('catalog_uri', 'local')} table={context.get('table', '*')}",
    ]

    parsed = parse_dbt_project(project_dir, select=select)
    checks, gates_by_model = evaluate_schema_checks_and_gates(parsed)

    cli_ok = True
    if use_dbt_cli:
        cli_ok, cli_checks = maybe_run_dbt_cli(
            project_dir, "compile", target_profile, select, logs
        )
        checks.extend(cli_checks)

    primary = parsed["models"][-1]
    all_sql_blocks = [
        f"-- model: {m['name']} -> {m['target']}\n{m['compiled_sql']}"
        for m in parsed["models"]
    ]
    combined_inputs: dict[str, str] = {}
    for m in parsed["models"]:
        combined_inputs.update(m["inputs"])

    manifest_patch = {
        "name": parsed["project_name"],
        "version": parsed["project_version"],
        "kind": "sql",
        "target": context.get("table") or primary["target"],
        "entrypoint": f"models/{primary['name']}.sql",
        "inputs": primary["inputs"],
        "gates": gates_by_model.get(primary["name"], []),
        "metadata": {
            "plugin": "dbt-iceage",
            "profile": target_profile or parsed["profile"],
            "model_count": len(parsed["models"]),
            "dag_order": [m["name"] for m in parsed["models"]],
        },
    }

    all_passed = cli_ok and all(c["ok"] for c in checks)
    logs.append(
        f"Compiled {len(parsed['models'])} dbt model(s) in topological order: "
        + " -> ".join(m["name"] for m in parsed["models"])
    )
    logs.append(
        f"Evaluated {len(checks)} check(s): {sum(1 for c in checks if c['ok'])}/{len(checks)} passed"
    )

    return {
        "status": "passed" if all_passed else "failed",
        "logs": logs,
        "artifacts": {
            "sql": "\n\n".join(all_sql_blocks),
            "compiled_sql": primary["compiled_sql"],
            "iceage_sql": primary["iceage_sql"],
            "models": [
                {
                    "name": m["name"],
                    "target": m["target"],
                    "materialized": m["materialized"],
                    "inputs": m["inputs"],
                    "depends_on": m["depends_on"],
                    "compiled_sql": m["compiled_sql"],
                    "iceage_sql": m["iceage_sql"],
                    "gates": gates_by_model.get(m["name"], []),
                }
                for m in parsed["models"]
            ],
            "manifest_patch": manifest_patch,
        },
        "checks": checks,
    }


def handle_run_model_pr(
    inputs: dict[str, Any], context: dict[str, Any]
) -> dict[str, Any]:
    project_dir = resolve_project_dir(inputs.get("project_dir"))
    select = inputs.get("select")
    use_dbt_cli = bool(inputs.get("use_dbt_cli", False))
    schedule = inputs.get("schedule")

    logs = [
        f"dbt-iceage run_model_pr on project_dir={project_dir}",
        f"target_table={inputs.get('target_table') or context.get('table') or 'auto'}",
    ]

    parsed = parse_dbt_project(project_dir, select=select)
    checks, gates_by_model = evaluate_schema_checks_and_gates(parsed)

    cli_ok = True
    if use_dbt_cli:
        cli_ok, cli_checks = maybe_run_dbt_cli(
            project_dir, "compile", None, select, logs
        )
        checks.extend(cli_checks)

    models = parsed["models"]
    primary = models[-1]
    target_table = inputs.get("target_table") or context.get("table") or primary["target"]

    bundle_files: dict[str, str] = {}
    if len(models) == 1:
        entrypoint = f"{primary['name']}.sql"
        bundle_files[entrypoint] = primary["iceage_sql"]
        manifest_patch: dict[str, Any] = {
            "name": f"{parsed['project_name']}_{primary['name']}",
            "version": parsed["project_version"],
            "kind": "sql",
            "target": target_table,
            "entrypoint": entrypoint,
            "inputs": primary["inputs"],
            "gates": gates_by_model.get(primary["name"], []),
        }
    else:
        # Multi-table dbt DAG bundle matching IceAge `outputs` manifest schema
        external_inputs: dict[str, str] = {}
        outputs: list[dict[str, Any]] = []
        model_names = {m["name"] for m in models}
        for idx, m in enumerate(models):
            ep = f"{m['name']}.sql"
            bundle_files[ep] = m["iceage_sql"]
            for alias, fqn in m["inputs"].items():
                if alias not in model_names:
                    external_inputs[alias] = fqn
            out_target = (
                target_table if idx == len(models) - 1 and inputs.get("target_table") else m["target"]
            )
            outputs.append(
                {
                    "name": m["name"],
                    "target": out_target,
                    "entrypoint": ep,
                    "gates": gates_by_model.get(m["name"], []),
                }
            )
        manifest_patch = {
            "name": parsed["project_name"],
            "version": parsed["project_version"],
            "kind": "sql",
            "inputs": external_inputs,
            "outputs": outputs,
        }

    if schedule:
        manifest_patch["schedule"] = str(schedule)

    bundle_files["manifest.json"] = json.dumps(manifest_patch, indent=2)
    all_passed = cli_ok and all(c["ok"] for c in checks)
    logs.append(
        f"Prepared IceAge Data PR manifest patch for {target_table} with {len(bundle_files)} bundle file(s)"
    )

    return {
        "status": "passed" if all_passed else "failed",
        "logs": logs,
        "artifacts": {
            "sql": primary["iceage_sql"],
            "compiled_sql": primary["compiled_sql"],
            "manifest_patch": manifest_patch,
            "bundle_files": bundle_files,
        },
        "checks": checks,
    }


def handle_health_check(
    inputs: dict[str, Any], context: dict[str, Any]
) -> dict[str, Any]:
    project_dir = resolve_project_dir(inputs.get("project_dir"))
    dbt_bin = shutil.which("dbt")
    logs = [
        f"dbt-iceage health_check python={sys.version.split()[0]}",
        f"project_dir={project_dir} exists={project_dir.is_dir()}",
        f"dbt_cli={'found:' + dbt_bin if dbt_bin else 'not_installed (using built-in engine)'}",
    ]
    checks: list[dict[str, Any]] = [
        {
            "name": "python_runtime",
            "ok": sys.version_info >= (3, 9),
            "detail": f"Python {sys.version.split()[0]}",
        },
        {
            "name": "dbt_project_readable",
            "ok": (project_dir / "dbt_project.yml").is_file(),
            "detail": str(project_dir / "dbt_project.yml"),
        },
    ]

    model_count = 0
    if (project_dir / "dbt_project.yml").is_file():
        parsed = parse_dbt_project(project_dir)
        model_count = len(parsed["models"])
        checks.append(
            {
                "name": "dbt_models_discovered",
                "ok": model_count > 0,
                "detail": f"Discovered {model_count} model(s): {[m['name'] for m in parsed['models']]}",
            }
        )

    all_ok = all(c["ok"] for c in checks)
    return {
        "status": "passed" if all_ok else "failed",
        "logs": logs,
        "artifacts": {
            "sql": "",
            "manifest_patch": {},
            "dbt_cli_installed": dbt_bin is not None,
            "model_count": model_count,
            "catalog_uri": context.get("catalog_uri"),
        },
        "checks": checks,
    }


def dispatch_jsonrpc(req: dict[str, Any]) -> dict[str, Any]:
    req_id = req.get("id")
    if req.get("jsonrpc") != "2.0":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {"code": -32600, "message": "Invalid Request: jsonrpc must be '2.0'"},
        }
    method = req.get("method")
    if method != "execute_action":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {"code": -32601, "message": f"Method not found: {method}"},
        }
    params = req.get("params")
    if not isinstance(params, dict):
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {"code": -32602, "message": "Invalid params: expected object"},
        }

    action = params.get("action")
    inputs = params.get("inputs") or {}
    context = params.get("context") or {}
    if not isinstance(inputs, dict) or not isinstance(context, dict):
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {"code": -32602, "message": "Invalid params: inputs and context must be objects"},
        }

    try:
        if action == "compile_and_test":
            result = handle_compile_and_test(inputs, context)
        elif action == "run_model_pr":
            result = handle_run_model_pr(inputs, context)
        elif action == "health_check":
            result = handle_health_check(inputs, context)
        else:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32601, "message": f"Unknown action: {action}"},
            }
        return {"jsonrpc": "2.0", "id": req_id, "result": result}
    except Exception as exc:  # noqa: BLE001
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {"code": -32000, "message": redact_secrets(str(exc))},
        }


def main(argv: list[str]) -> int:
    # Accept `--iceage-plugin` or bare invocation per SPEC.md §5.3
    _ = [a for a in argv if a != "--iceage-plugin"]

    raw_line = sys.stdin.readline()
    if not raw_line or not raw_line.strip():
        err = {
            "jsonrpc": "2.0",
            "id": None,
            "error": {"code": -32700, "message": "Parse error: empty stdin"},
        }
        sys.stdout.write(json.dumps(err) + "\n")
        sys.stdout.flush()
        return 1

    try:
        req = json.loads(raw_line)
    except json.JSONDecodeError as exc:
        err = {
            "jsonrpc": "2.0",
            "id": None,
            "error": {"code": -32700, "message": f"Parse error: {exc}"},
        }
        sys.stdout.write(json.dumps(err) + "\n")
        sys.stdout.flush()
        return 1

    if not isinstance(req, dict):
        err = {
            "jsonrpc": "2.0",
            "id": None,
            "error": {"code": -32600, "message": "Invalid Request: expected JSON object"},
        }
        sys.stdout.write(json.dumps(err) + "\n")
        sys.stdout.flush()
        return 1

    resp = dispatch_jsonrpc(req)
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
