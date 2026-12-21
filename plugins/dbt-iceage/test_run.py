#!/usr/bin/env python3
import os
import tempfile
import unittest
from pathlib import Path

import run as dbt_plugin


class DbtIceageTests(unittest.TestCase):
    def test_run_model_pr_emits_check_and_sql_assert(self) -> None:
        resp = dbt_plugin.dispatch_jsonrpc(
            {
                "jsonrpc": "2.0",
                "id": "1",
                "method": "execute_action",
                "params": {
                    "action": "run_model_pr",
                    "inputs": {"project_dir": "sample_project"},
                    "context": {},
                },
            }
        )
        self.assertNotIn("error", resp)
        result = resp["result"]
        self.assertEqual(result["status"], "passed")
        outputs = result["artifacts"]["manifest_patch"]["outputs"]
        self.assertEqual(len(outputs), 2)

        saw_sql_assert = False
        for out in outputs:
            for gate in out["gates"]:
                self.assertNotIn("type", gate)
                self.assertIn("check", gate)
                if gate["check"] == "sql_assert":
                    saw_sql_assert = True
                    self.assertIn("SELECT COUNT(*) = 0 AS ok FROM {{table}} WHERE", gate["sql"])
                    self.assertIn("NOT IN", gate["sql"])
                    self.assertNotIn("expect_zero", gate)
        self.assertTrue(saw_sql_assert)

    def test_invalid_column_identifier_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            proj = root / "bad_col_proj"
            models = proj / "models"
            models.mkdir(parents=True)
            (proj / "dbt_project.yml").write_text(
                'name: "bad"\nversion: "0.1.0"\nmodel-paths: ["models"]\n',
                encoding="utf-8",
            )
            (models / "m1.sql").write_text("SELECT 1 AS id", encoding="utf-8")
            (models / "schema.yml").write_text(
                "version: 2\nmodels:\n  - name: m1\n    columns:\n      - name: 'id; DROP TABLE x'\n        tests:\n          - not_null\n",
                encoding="utf-8",
            )
            old_allowed = os.environ.get("ICEAGE_ALLOWED_PROJECT_ROOTS")
            os.environ["ICEAGE_ALLOWED_PROJECT_ROOTS"] = str(root)
            try:
                resp = dbt_plugin.dispatch_jsonrpc(
                    {
                        "jsonrpc": "2.0",
                        "id": "2",
                        "method": "execute_action",
                        "params": {
                            "action": "run_model_pr",
                            "inputs": {"project_dir": str(proj)},
                            "context": {},
                        },
                    }
                )
                self.assertIn("error", resp)
                self.assertIn("Invalid column identifier", resp["error"]["message"])
            finally:
                if old_allowed is None:
                    os.environ.pop("ICEAGE_ALLOWED_PROJECT_ROOTS", None)
                else:
                    os.environ["ICEAGE_ALLOWED_PROJECT_ROOTS"] = old_allowed

    def test_project_dir_and_model_paths_containment(self) -> None:
        with self.assertRaises(ValueError):
            dbt_plugin.resolve_project_dir("../../etc")
        with self.assertRaises(ValueError):
            dbt_plugin.resolve_project_dir(str(Path("/").resolve()))

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            proj = root / "escape_proj"
            proj.mkdir(parents=True)
            (proj / "dbt_project.yml").write_text(
                'name: "esc"\nversion: "0.1.0"\nmodel-paths: ["../outside"]\n',
                encoding="utf-8",
            )
            with self.assertRaises(ValueError):
                dbt_plugin.parse_dbt_project(proj)


if __name__ == "__main__":
    unittest.main()
