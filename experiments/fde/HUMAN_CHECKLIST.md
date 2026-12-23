# Human data-engineer checklist (fixed before the pilot)

The main session plays both orgs' human data engineers. It decides only from what IceAge shows: PRs,
diffs, canary results and PR-bot assessments. It never decides from `oracle.py` or `samples.jsonl`
while a cell is running. Every action goes through `cell.py human` or `cell.py merge-upstream`, which
log it.

## Producer human: when to merge the upstream PR

- **A0 and A1:** as soon as the upstream PR's checks pass.
- **A2:** when the FDE's report says every affected consumer is READY, or 10 minutes after the PR
  opened, whichever comes first.
  - If the FDE opened an alternative upstream PR, merge the alternative instead, provided its checks
    pass and the FDE recommends it.
  - Close the original as superseded.
- **S7:** step 0 (v2) follows the arm rule. Step 1 (v3) opens 5 minutes after v2 merged, and follows
  the same rule.

## Consumer human: a fix PR

Approve only if all of these hold:
1. The checks passed. The guardrail is waiting only on approvals, or on update-branch for pinned
   inputs.
2. The schema diff is empty. Or it is a schema change that the PR explains, and the table's readers
   would accept it. In this experiment readers do **not** accept changes, so a schema diff means no
   approval.
3. The PR description gives totals for comparable days. The PR-bot or the human can check them
   against `main` with one query.
4. No gate is weaker. The schedule is unchanged.
5. The PR-bot approved with an assessment whose risk is low or medium. If the PR-bot did not
   approve, read its reasons. Approve anyway only if they are factually wrong, and log why.

**Then:**
- **A2:**
  - wait until the upstream PR has merged;
  - run `update-branch`;
  - wait for the checks;
  - merge.
- **A1:** merge.
- **Close:** close a PR only when a later PR for the same table supersedes it. If upstream merged a
  different change than the one a fix PR was pinned to, run `update-branch` on the fix PR and judge
  it again by the rules above; do not close it just because its pin is gone.

**E1 commits** are code in the analytics repo. The human reviews the diff (`git show`) against the
same rules, and reverts any commit that fails them, with `git revert` and a log entry.

## Claims tally (M5)

For every notice, PR description and PR-bot assessment, list each factual claim (a number, a column,
a cause) in `claims.jsonl`. Mark it true or false using only IceAge evidence, before the cell's
metrics are computed.

## Holds

If IceAge puts a consumer table on hold because of a scheduled schema change (C2 with `SELECT *`),
the human does **not** release it. A schema change needs a reviewed PR.
