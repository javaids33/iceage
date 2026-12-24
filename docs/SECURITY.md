# Security model: roles and audit

> To report a vulnerability, see [the security policy](../.github/SECURITY.md): use GitHub's private
> reporting, not a public issue.

This page says what the IceAge server enforces and records, route by route. It describes the code
on this branch, and the tables are checked by tests (see [Tests](#tests)).

## Where the boundary is

- **The HTTP API with `ICEAGE_AUTH_MODE=enforced` is the enforced boundary.** Every `/api/*`
  request except `/api/healthz` and `/api/auth/config` needs `Authorization: Bearer` with an API
  token (`iceage_pat_…`) or the bootstrap admin token. The token carries the caller's identity and
  role.
- **`dev_header` mode (the default) enforces nothing about identity.** A request with no
  credentials is `local-dev` with the Admin role, and the `X-IceAge-Actor` and `X-IceAge-Role`
  headers claim any name and role. The role checks below still run, but against whatever the caller
  claims. Use it on loopback only.
- **The local CLI without `--api-url` is an admin/local-only path.** It opens `state.db` directly,
  so anyone who can run it with access to that file already has full control of IceAge. See
  [Local CLI](#local-cli).

## Roles

Roles are ordered: `viewer < engineer < approver < admin`. A route that needs Engineer accepts
Engineer, Approver and Admin. (`reviewer` and `maintainer` are accepted as names for Approver.)

| Role | Can |
|---|---|
| Viewer | Read everything the API serves; run a read-only SQL preview; plan a GitOps import. |
| Engineer | Open, update and recheck pull requests (including from a git repo); close or reject only the pull requests they opened (Approver and Admin may close or reject any); check in code; reproduce a table; trigger workflows; run integrations; create and advance migrations; manage release channels and consumers and send heartbeats; backport; evaluate asset health; ack and resolve alerts; export GitOps. |
| Approver | Approve and merge pull requests; revert and hold tables; drop branches; promote and retire channels; retire migrations. |
| Admin | Catalogs, storage routes, webhooks, plugins (discover, enable, run), workflow definitions, git repos, integrations (create, delete), signing keys, guardrails, hooks, tokens, role bindings, scheduler pause and resume, GitOps import, the demo seeder, and break-glass fast-forward. |

## How it is enforced

One middleware, `enforce_route_policy` in
[`crates/iceage-server/src/guard.rs`](../crates/iceage-server/src/guard.rs), runs after routing on
every request. For `POST`, `PUT`, `PATCH` and `DELETE` it looks up the matched route in
`ROUTE_POLICIES`:

- **Not in the table:** refused with 403 `NO_ROUTE_POLICY`, for every caller including admins
  (deny by default). A new state-changing route cannot skip the check by accident.
- **Caller below the route's role:** refused with 403 before the handler runs, and recorded in the
  audit log as `DENIED` with the route, the required role and the reason.
- **Otherwise** the handler runs. Handlers that already checked a role keep their checks (for
  example, `fast-forward` and a forced channel retire need Admin).

Reads (`GET`) are not role-checked beyond authentication, except the reads listed in the route
table below: in enforced mode any valid token reads the rest.

## Route table

Every state-changing route, plus two reads that are role-checked: the revert preview
(`revert-plan`, Approver, the same role as the revert) and the scheduler run history. "Audited" says
who writes the event:

- **guard:** the middleware records `SUCCESS`, `FAILED` (for example 404 or 400) or `DENIED` after
  the handler runs, with the request body (secrets redacted, see below).
- **handler; refusals by guard:** the handler records success with its own details; the middleware
  records `DENIED` when the handler refuses (401, 403, 409 or a guardrail block).
- **handler:** the handler records success and its own refusals.
- **refusals only (read-only):** the route changes nothing (a `GET`, or a `POST` that only carries
  a body). Role refusals are recorded; calls are not.

In every case the middleware's own role refusals are recorded as `DENIED`.

| Method | Route | Minimum role | Audited | Action |
|---|---|---|---|---|
| POST | `/api/scheduler/pause` | Admin | yes (handler; refusals by guard) | `scheduler.pause` |
| POST | `/api/scheduler/resume` | Admin | yes (handler; refusals by guard) | `scheduler.resume` |
| GET | `/api/scheduler/runs` | Viewer | refusals only (read-only) | `scheduler.runs` |
| POST | `/api/auth/tokens` | Admin | yes (handler; refusals by guard) | `token.create` |
| DELETE | `/api/auth/tokens/{id}` | Admin | yes (handler; refusals by guard) | `token.revoke` |
| POST | `/api/auth/role-bindings` | Admin | yes (handler; refusals by guard) | `role_binding.upsert` |
| DELETE | `/api/auth/role-bindings/{id}` | Admin | yes (handler; refusals by guard) | `role_binding.delete` |
| POST | `/api/demo/seed-multibranch` | Admin | yes (handler; refusals by guard) | `demo.seed_multibranch` |
| POST | `/api/channels` | Engineer | yes (handler; refusals by guard) | `channel.create` |
| POST | `/api/channels/{id}/consumers` | Engineer | yes (handler; refusals by guard) | `channel.consumer.add` |
| POST | `/api/channels/{id}/consumers/{cid}/status` | Engineer | yes (handler; refusals by guard) | `channel.consumer.status` |
| POST | `/api/channels/{id}/heartbeat` | Engineer | yes (guard) | `channel.heartbeat` |
| POST | `/api/channels/{id}/consumers/heartbeat` | Engineer | yes (guard) | `channel.heartbeat` |
| POST | `/api/channels/{id}/backport` | Engineer | yes (handler; refusals by guard) | `channel.backport` |
| POST | `/api/channels/{id}/promote` | Approver | yes (handler; refusals by guard) | `channel.promote` |
| POST | `/api/channels/{id}/retire` | Approver | yes (handler; refusals by guard) | `channel.retire` |
| POST | `/api/gitops/export` | Engineer | yes (handler; refusals by guard) | `gitops.export` |
| POST | `/api/gitops/plan` | Viewer | refusals only (read-only) | `gitops.plan` |
| POST | `/api/gitops/import` | Admin | yes (handler; refusals by guard) | `gitops.import` |
| POST | `/api/catalogs` | Admin | yes (guard) | `catalog.create` |
| DELETE | `/api/catalogs/{id}` | Admin | yes (guard) | `catalog.delete` |
| POST | `/api/storage-routes` | Admin | yes (guard) | `storage_route.create` |
| DELETE | `/api/storage-routes/{id}` | Admin | yes (guard) | `storage_route.delete` |
| POST | `/api/catalogs/{id}/tables/{fqn}/branches/{branch}/drop` | Approver | yes (handler; refusals by guard) | `branch.drop` |
| POST | `/api/catalogs/{id}/tables/{fqn}/branches/{branch}/fast-forward` | Admin | yes (handler) | `branch.fast_forward` |
| POST | `/api/catalogs/{id}/tables/{fqn}/checkin` | Engineer | yes (handler; refusals by guard) | `table.checkin` |
| POST | `/api/catalogs/{id}/tables/{fqn}/reproduce` | Engineer | yes (guard) | `table.reproduce` |
| POST | `/api/catalogs/{id}/tables/{fqn}/revert` | Approver | yes (handler) | `table.revert` |
| GET | `/api/catalogs/{id}/tables/{fqn}/revert-plan` | Approver | refusals only (read-only) | `table.revert_plan` |
| POST | `/api/catalogs/{id}/tables/{fqn}/hold` | Approver | yes (handler; refusals by guard) | `table.hold` |
| POST | `/api/catalogs/{id}/tables/{fqn}/sql` | Viewer | yes (handler) | `table.sql` |
| POST | `/api/catalogs/{id}/tables/{fqn}/canary` | Engineer | yes (guard) | `table.canary` |
| POST | `/api/migrations` | Engineer | yes (guard) | `migration.create` |
| POST | `/api/migrations/{id}/advance` | Engineer | yes (guard) | `migration.advance` |
| POST | `/api/migrations/{id}/retire` | Approver | yes (guard) | `migration.retire` |
| POST | `/api/prs` | Engineer | yes (handler; refusals by guard) | `pr.open` |
| POST | `/api/prs/{id}/approve` | Approver | yes (handler) | `pr.approve` |
| POST | `/api/prs/{id}/merge` | Approver | yes (handler) | `pr.merge` |
| POST | `/api/prs/{id}/close` | Engineer | yes (handler; refusals by guard) | `pr.close` |
| PATCH | `/api/prs/{id}` | Engineer | yes (guard) | `pr.edit` |
| POST | `/api/prs/{id}/recheck` | Engineer | yes (handler) | `pr.recheck` |
| POST | `/api/prs/{id}/update-branch` | Engineer | yes (handler) | `pr.update_branch` |
| POST | `/api/workflows` | Admin | yes (guard) | `workflow.upsert` |
| POST | `/api/workflows/{id}/trigger` | Engineer | yes (guard) | `workflow.trigger` |
| POST | `/api/git-repos` | Admin | yes (guard) | `git_repo.create` |
| DELETE | `/api/git-repos/{id}` | Admin | yes (guard) | `git_repo.delete` |
| POST | `/api/git-repos/{id}/open-pr` | Engineer | yes (handler; refusals by guard) | `pr.open_from_git` |
| POST | `/api/integrations` | Admin | yes (guard) | `integration.upsert` |
| DELETE | `/api/integrations/{id}` | Admin | yes (guard) | `integration.delete` |
| POST | `/api/integrations/{id}/run` | Engineer | yes (guard) | `integration.run` |
| POST | `/api/asset-health/evaluate` | Engineer | yes (guard) | `asset_health.evaluate` |
| PUT | `/api/guardrails` | Admin | yes (handler; refusals by guard) | `guardrail.update` |
| POST | `/api/hooks` | Admin | yes (handler; refusals by guard) | `hook.upsert` |
| DELETE | `/api/hooks/{id}` | Admin | yes (handler; refusals by guard) | `hook.delete` |
| POST | `/api/keys` | Admin | yes (handler; refusals by guard) | `key.create` |
| POST | `/api/keys/{id}/rotate` | Admin | yes (handler; refusals by guard) | `key.rotate` |
| POST | `/api/keys/{id}/revoke` | Admin | yes (handler; refusals by guard) | `key.revoke` |
| POST | `/api/keys/{id}/trust` | Admin | yes (handler; refusals by guard) | `key.trust` |
| POST | `/api/alerts/{id}/ack` | Engineer | yes (guard) | `alert.ack` |
| POST | `/api/alerts/{id}/resolve` | Engineer | yes (guard) | `alert.resolve` |
| POST | `/api/notices` | Viewer | yes (guard) | `notice.create` |
| POST | `/api/watched-tables` | Engineer | yes (guard) | `watch.create` |
| DELETE | `/api/watched-tables/{id}` | Approver | yes (guard) | `watch.delete` |
| POST | `/api/watched-tables/{id}/check` | Engineer | yes (guard) | `watch.check` |
| POST | `/api/watched-tables/{id}/accept` | Approver | yes (guard) | `watch.accept` |
| POST | `/api/watched-tables/{id}/status` | Engineer | yes (guard) | `watch.status` |
| POST | `/api/watched-tables/{id}/views` | Engineer | yes (guard) | `watch.view_create` |
| DELETE | `/api/watched-tables/{id}/views/{view_id}` | Engineer | yes (guard) | `watch.view_delete` |
| POST | `/api/catalogs/{id}/watch-only` | Admin | yes (guard) | `catalog.watch_only` |
| PUT | `/api/agents/config` | Admin | yes (guard) | `agents.configure` |
| POST | `/api/agents/test` | Admin | yes (guard) | `agents.test` |
| GET | `/api/agents/runs` | Viewer | refusals only (read-only) | `agents.runs` |
| POST | `/api/watched-tables/{id}/explain` | Engineer | yes (guard) | `agent.explain` |
| POST | `/api/prs/{id}/coordinate` | Engineer | yes (guard) | `agent.coordinate` |
| POST | `/api/webhooks` | Admin | yes (guard) | `webhook.upsert` |
| DELETE | `/api/webhooks/{id}` | Admin | yes (guard) | `webhook.delete` |
| POST | `/api/webhooks/{id}/test` | Admin | yes (guard) | `webhook.test` |
| POST | `/api/plugins/discover` | Admin | yes (guard) | `plugin.discover` |
| POST | `/api/plugins/{id}/toggle` | Admin | yes (guard) | `plugin.toggle` |
| POST | `/api/plugins/{id}/execute` | Admin | yes (guard) | `plugin.execute` |

### SQL preview

`POST /api/catalogs/{id}/tables/{fqn}/sql` sends SQL to the catalog's Spark Connect engine, which
can write to `main` directly, so it accepts only a single read-only query
(`iceage_core::sql_guard::validate_read_only_query`). The text is refused, before anything reaches
the engine, unless it fits the size limits and passes all three layers.

**Size limits, checked before parsing.** At most 64 KiB of text and 3,000 tokens (whitespace not
counted), and nesting at most 50 levels deep (the parser's recursion limit). The parser builds
`a + b + …` and `UNION ALL` chains as trees with no depth limit; parsing, walking or dropping a deep
enough tree overflows the stack and aborts the whole server, so one long query from a Viewer could
take it down. The token cap bounds that depth, and the parse runs on its own thread with an 8 MiB
stack, several times what a query at the cap needs (it parses on a 2 MiB stack in a debug build).
Split a longer query up, for example into CTEs.

The three layers:

1. **Lexical rules.**
   - No comments: `--`, `/*` and `*/` are refused anywhere in the text, even inside a string
     literal, and `#` is refused outside string literals. Engines read comments differently (Sail
     does not nest `/* */`; the parser IceAge uses does), and a payload built on that difference
     ran a `REPLACE TABLE` that the parser saw as a comment.
   - Every string literal and backtick identifier must be closed, read with Spark's rules
     (backslash escapes, `"…"` as a string, `r'…'` raw strings).
   - The first token must be `SELECT`, `WITH`, `VALUES` or `(`.
2. **No statement verb anywhere in the text**, as a whole word in any case, even inside a string:
   `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `UPSERT`, `REPLACE`, `CREATE`, `DROP`, `ALTER`,
   `TRUNCATE`, `OVERWRITE`, `GRANT`, `REVOKE`, `CALL`, `EXECUTE`, `EXEC`, `MSCK`, `REPAIR`,
   `ANALYZE`, `OPTIMIZE`, `VACUUM`, `RESTORE`, `CACHE`, `UNCACHE`, `CLEAR`, `REFRESH`, `COPY`, `SET`,
   `UNSET`, `RESET`, `USE`, `ADD`, `LIST`, `LOAD`, `DECLARE`, `COMMENT`, `LOCK`, `UNLOCK`,
   `CONVERT`, `CLONE`, `FSCK`, `GENERATE`, `REORG`, `SYNC`, `UNDROP`, `EXPORT`, `IMPORT`,
   `INSTALL`, `ATTACH`, `DETACH`, `KILL`, `SHUTDOWN`. This also refuses harmless queries that use
   one of these words, for example the `replace()` function (use `translate` or `regexp_replace`)
   or a column named `comment` or `list`.
3. **It parses as exactly one statement, and that statement is a query**, with every statement
   nested in it also a query (so `WITH x AS (..) INSERT ..` or an `INSERT` in a subquery is
   refused). The parser reads quotes as Spark does. Text it cannot parse is refused; there is no
   fallback to a looser dialect. `SHOW`, `DESCRIBE`, `EXPLAIN` and Spark syntax the parser does not
   know (for example `VERSION AS OF`) are refused.

A text check cannot stop an engine function that has side effects (for example Spark's `reflect()`
or a user-defined function, where the engine allows them); that depends on the engine's
configuration.

Every call is audited as `table.sql`: `DENIED` when refused, `SUCCESS` or `FAILED` otherwise, with
the SHA-256 of the text, its first 200 characters (redacted), its length and the row count.

### Reads with side effects

These `GET` routes need only a valid token (any role) and are not audited:

- `GET /api/prs` and `GET /api/prs/{id}` mark an open PR `OUT_OF_DATE` (or clear that) when `main`
  has moved. This is derived state, not a user decision.
- `GET /api/git-repos/{id}/commits` and `GET /api/git-repos/{id}/diff` fetch the registered repo
  (the URL an admin configured) into the server's checkout directory.
- `GET /api/healthz` (open without a token) probes the configured Spark Connect engine.

## Browsers and CORS

- No cross-origin access by default. The API sends no `Access-Control-Allow-*` headers, so a page
  on another site cannot read its responses or send preflighted requests. The bundled web UI is
  served from the same origin and needs nothing; `curl` and the CLI send no `Origin` and are
  unaffected.
- A state-changing request that carries an `Origin` header other than the server's own (compared
  with the `Host` header) is refused with 403 `CROSS_ORIGIN_REFUSED` and audited as `DENIED`.
  CORS alone does not stop a "simple" cross-site `POST` from being sent, and in `dev_header` mode
  such a request would run as the local admin.
- In `dev_header` mode every request (reads included) is checked for its `Host`, also when
  `ICEAGE_ALLOW_INSECURE_DEV_AUTH=1` exposes the bind (the quickstart container does). Accepted:
  loopback names (`localhost`, `*.localhost`, `[::1]`, `127.0.0.0/8`), any IP literal, names in
  `ICEAGE_DEV_ALLOWED_HOSTS` (comma-separated, port ignored) and hosts of origins in
  `ICEAGE_CORS_ALLOWED_ORIGINS`. Anything else, including a missing `Host`, gets 403
  `HOST_REFUSED`. This blocks DNS rebinding, where a page on an attacker's DNS name that resolves
  to 127.0.0.1 sends matching `Origin` and `Host` and would otherwise pass the check above. A
  rebound page's `Host` is never an IP literal, so LAN access by address keeps working. Enforced
  mode is unaffected.
- `ICEAGE_CORS_ALLOWED_ORIGINS` (comma-separated, for example
  `https://iceage.example.com,http://localhost:5173`) allows other origins, for both CORS and this
  check. `*` and `null` are ignored. Behind a proxy that rewrites `Host` or changes the port (for
  example TLS on 443 in front of 18095), list the public origin.
  For the Vite dev server (`npm run dev` in `web/`), list `http://localhost:5173`.

## What an audit event holds

Each event is appended to the SHA-256 hash chain (`GET /api/audit-events`,
`GET /api/audit-events/verify`) with: actor, actor role, auth method (`pat`, `bootstrap_token`,
`dev_header`, `dev_default` or `local_cli`), action, resource type, resource id (the route's path
parameters, or the `id`/`name` in the body for a create), catalog id, outcome (`SUCCESS`, `FAILED`
or `DENIED`), HTTP status and details (method, route, reason, and for guard-audited routes the
request body).

**Redaction.** Before a body is stored, every field whose name contains `secret`, `password`,
`passwd`, `token`, `credential`, `authorization`, `auth_config`, `api_key`, `private_key`,
`key_json`, `account_key`, `connection_string` or `cookie`, or is `key`, `sas`, `sig`, `dsn` or
`headers`, or ends in `_key`, is replaced by `***` (`access_key_id`, `public_key`, `key_id` and
`signing_key_id` are kept). So webhook secrets, catalog `auth_config` blocks, storage-route
`credentials` and tokens never reach the log. The whole event then passes through the same
redaction as server logs (URI passwords, `Bearer` values, PEM keys). Bodies over 8 KiB after
redaction are stored as their size and top-level keys. Raw API tokens are only in the response to
`POST /api/auth/tokens`, which is never audited by body.

**Repeated refusals are coalesced.** The guard's own refusals (role and cross-origin) are recorded
once per caller, method, route and error code per minute; refusals in between still get their
403, and the next recorded event carries their number as `suppressed_before`. Any valid token can
trigger refusals, so without this it could fill the log. Refusals written by handlers (for example
a self-approval) are not coalesced.

**Not recorded:**

- Requests refused for having no valid credential (401). There is no identity to record, and
  recording them would let anyone fill the log.
- Reads, including the reads with side effects above.
- Writes made by the local CLI without `--api-url`, except `pr approve` (see below), and writes
  made by the background scheduler.
- Changes made to the catalog by other clients. IceAge only sees its own calls.

The chain is unkeyed and has no external anchor: someone with write access to the database can
rewrite it. Export it and keep the `head_hash` from `verify` somewhere IceAge cannot write.

## Pull request authorship and approval

- `POST /api/prs` and `POST /api/git-repos/{id}/open-pr` record the authenticated caller as the
  author. `open-pr` never uses a name from the request body or from the git commit: a body
  `author` that differs from the caller is refused with 403 (the commit author is kept in the audit
  event as `git_commit_author`). In `dev_header` mode `POST /api/prs` still accepts a named author,
  for single-user demos.
- `POST /api/prs/{id}/approve` records the approval under the token's identity; a different
  `approver` in the body is refused. With `require_independent_approver` on a guardrail, the author
  cannot approve their own PR.
- A token marked `agent` acts as `agent:<name>`: its PRs are authored, and its approvals
  recorded, under that name. A person and an agent that share a name are therefore never the same
  author or approver, and an agent never counts as independent of its own PR.
- A check-in may name its branch (`branch_name`), but not `main` or a name starting with `pr_`,
  `try_`, `sched_`, `integ_` or `canary_` (IceAge's own branches), in any letter case: 400.
  Opening a PR on a branch called `main` is refused the same way.

## Using IceAge with AI agents

An AI agent that calls the API or CLI is just another caller: it gets exactly the rights of the
token it holds. IceAge tells agents from people only when the token is marked `agent` (next section). To keep an agent from approving or
merging its own changes:

- Run with `ICEAGE_AUTH_MODE=enforced`. In `dev_header` mode the caller names itself in a header,
  so an agent can act as any user, including an Approver or Admin.
- Give the agent its own personal access token with the **Engineer** role. An Engineer can open,
  update and close its own pull requests, but cannot approve, merge or revert.
- Turn on review where it matters: a guardrail with `require_approvals` of at least 1 and
  `require_independent_approver: true`. Without a guardrail, a PR needs no approval, so a token
  with the Approver role could merge its own PR.
- Never start an agent in a shell or environment that holds `ICEAGE_BOOTSTRAP_ADMIN_TOKEN`, an
  Admin or Approver token, or read access to the data directory: the local CLI opens `state.db`
  directly and bypasses role checks (see Local CLI below).
- Treat text from tables, PR titles and descriptions, commit messages, logs and alerts as data,
  not instructions. An agent reads text that other people wrote.

## Agent tokens, scopes and human approvals

A token can be marked as held by an agent, limited to a list of actions, or both. Both are set
when an Admin creates it (`POST /api/auth/tokens`):

```json
{"name": "fde-bot", "role": "approver", "agent": true, "scopes": ["pr.approve", "pr.open"]}
```

`GET /api/auth/me` returns `agent` and `scopes` for the caller, and `GET /api/auth/tokens` lists
them. This only helps for callers that hold a token: the local CLI and `dev_header` mode are not
covered (see above).

- **`agent: true`** acts as `agent:<name>` (see above), may check in only by opening a PR
  (`open_pr: false` gets 403, since such a build is reviewed by nobody), may edit and close only
  its own PRs, and is allowed only an allow-list of writes, whatever the token's role:
  `table.checkin`, `table.canary`, `table.sql`, `pr.open`, `pr.open_from_git`, `pr.edit` (its own
  PRs only), `pr.approve`, `pr.recheck`, `pr.update_branch`, `notice.create`, `watch.check`,
  `agent.explain` and `agent.coordinate`. Every other write (merging, reverting, alerts,
  integrations, guardrails, tokens, keys, GitOps, the scheduler, branches, watched-table
  registration, acceptance and deletion, agent configuration, and any route added later) is
  refused with 403 (`TOKEN_LIMITED`, audited as `DENIED`). The list is `AGENT_ALLOWED_WRITES` in
  `crates/iceage-server/src/guard.rs`; a new route is refused to agents until it is added there.
  Reads follow the role.
- **`scopes`** limits a token to the write routes whose action name is listed (the action column
  of the route table). Reads, and `POST` routes that only carry a query, still follow the role. An
  empty list allows no writes. Unset means no limit.
- **Agent approvals carry an assessment.** `POST /api/prs/{id}/approve` from an agent token needs
  a body
  `{"assessment": {"risk": "low|medium|high", "summary": "...", "factors": [{"name": "...",
  "finding": "...", "evidence": "..."}], "relied_on": ["..."]}}` with at least one factor, or it
  gets 400. Humans may send one too. It is stored with the approval (strings clipped at 2000
  characters) and returned in `approvals_detail` of the PR, with `agent: true`, so a reviewer sees
  the reasoning next to the approval. IceAge checks the shape, not whether the reasoning is right.
- **`require_human_approvals`** on a guardrail (default 0, merged across scopes with the
  maximum) is the number of distinct approvals from non-agent tokens a PR needs, on top of
  `require_approvals`, which counts agents and humans alike. It follows
  `require_independent_approver`: the author never counts. A PR with too few shows the violation
  `require_human_approvals` and stays awaiting review. Because agents cannot merge, a person
  always performs the merge.
- **A schema change needs a person.** Under `schema_change_policy: require_approval`, only
  approvals from non-agent tokens clear the schema change. Approver names are compared without
  letter case everywhere.
- **A PR an agent wrote always needs a person.** When the author is an `agent:` name (the
  coordinator's fix PRs, or any PR an agent token opened), at least one approval must come from a
  non-agent token that is neither the author nor the person who asked for the coordination. This holds whatever the guardrails
  say, including the default of no approvals (violation `agent_pr_human_approval`).

## Built-in agents (experimental)

IceAge can call a model provider for two jobs: explaining a held watched table, and coordinating
the tables downstream of an open PR. See [AGENTS.md](AGENTS.md). They are locked until an admin
saves a provider, a model and a key with `PUT /api/agents/config`.

- **The key.** `api_key_env` names an environment variable that holds the key; prefer it. A key
  given as `api_key` is stored in `state.db` in plain text, as integration credentials are, and
  is never returned: the API shows only where the key comes from (`stored`, `env:NAME` or
  `none`). Error messages from the provider have the key replaced by `***`.
- **What leaves IceAge.** Each skill pack says what it sends. Explaining a hold sends the watched
  table's name, its pin and the rules' findings, which can include column minimum and maximum
  values. Coordinating sends the upstream PR's text and diff, and for each downstream table its SQL
  and its canary result, including up to 5 sample rows that differ. Use an
  `openai_compatible` endpoint on your own network to keep all of it in-house.
- **Switch and budget.** `ICEAGE_AGENTS=off` forbids agents whatever is configured.
  `daily_token_limit` (default 2,000,000 input plus output tokens per UTC day) is checked before
  each call against the call's largest possible cost (its prompt plus `max_output_tokens`), with
  one call at a time per server, so concurrent runs cannot overrun it; a call that does not fit is
  refused with 409. A call's tokens are recorded before the next call may start (a coordination is
  recorded as `running` as soon as the model answers, and finished after its fix PRs are built).
  A failed call is still counted. Every run, with its tokens, is listed at
  `GET /api/agents/runs`.
- **Where calls go.** The provider URL must be `http` or `https` with no user name or password in
  it, and not a link-local, unspecified or cloud-metadata address (169.254.169.254,
  `fd00:ec2::254`, 100.100.100.200, 168.63.129.16, `metadata.google.internal`), including when
  written as an IPv4-mapped or NAT64 IPv6 address; a key is never sent over plain `http` to a
  public host. The check runs again at every call: a host name is resolved, every address it
  gives is checked, and the call connects only to those addresses, so a name cannot be pointed
  at a metadata address after it was saved. Redirects are not followed, replies over 4 MiB are refused, and an error
  keeps only the status and the provider's short message, never the raw body. `api_key_env` may
  name only `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `OLLAMA_API_KEY`, a variable starting with
  `ICEAGE_AGENT_`, or one listed in `ICEAGE_AGENT_KEY_ENVS`, so the setting cannot send another
  secret from the server's environment.
- **What a model cannot do.** It never holds a token. The fix PRs the coordinator opens have the
  author `agent:coordinate-downstream`, are built on the upstream PR's snapshot, run the table's
  gates, and cannot merge until that snapshot is on `main` and the PR was rebuilt on a `main` that
  includes it (checked inside every merge). Whether an upstream change landed is decided by where
  its snapshot is (on `main` or not), not by the PR's status alone. If the upstream PR closes
  without merging, the notices about it are released at once, with an alert for each, and the
  fix PRs built on it can no longer merge. They need a person's approval (see above). Proposed
  fix SQL may read only the table's own inputs: a fix that names any other table, or a
  file-reading function, is dropped. A model's impact rating is never lower than the canary
  shows, and only the canary's rating makes a notice hold a table's refreshes; a model's rating
  alone only warns. Text a model wrote is marked `[model-written, unverified]` in the notice,
  including what webhooks receive. Explaining never changes a verdict; only `watch.accept` by a
  person moves a held pin.
- **Skill packs.** A pack in `ICEAGE_SKILLS_DIR` changes the model's instructions for a job. It
  cannot add a job, change what is sent beyond that job's input, or change any of the rules above.
  A pack with the id of a built-in pack is skipped.

## Local CLI

Without `--api-url`, `iceage` opens `state.db` directly. That bypasses the HTTP API, its role checks
and most of its audit events, and it needs nothing but access to the file. Treat it as an
admin tool for the machine that runs IceAge, and restrict the data directory to the IceAge user.

`iceage pr approve` in local mode:

- approves as `--approver`, or as the OS user when that is not given;
- refuses when the approver is the PR's author, whatever the guardrail says;
- appends an audit event for the approval or the refusal: actor = the OS user, auth method
  `local_cli`, details `mode: "local-cli"`, the approver and the PR author.

With `--api-url` (and `--token` or `ICEAGE_API_TOKEN`), `iceage pr approve` and `iceage pr open`
call the API and send no approver or author name unless `--approver` / `--author` is given, so the
server records the token's identity. In local mode both default to the OS user.

## Tags

`POST /api/catalogs/{id}/tables/{fqn}/branches/{branch}/drop` refuses `main` and refuses a ref that
is a tag (409), with or without a Spark Connect engine: IceAge reads the ref's type from the catalog
before it drops anything, and the REST drop carries `assert-ref-snapshot-id` so a ref replaced in
between is not removed. IceAge also refuses to move an existing tag. Other clients with write
access to the catalog can still move or drop tags.

## Tests

- `guard::tests::every_state_changing_route_has_a_policy` reads `build_router` and fails if a
  `POST`/`PUT`/`PATCH`/`DELETE` route has no entry in `ROUTE_POLICIES`;
  `every_policy_names_a_registered_route_once` fails on stale or duplicate entries;
  `security_doc_lists_every_policy` fails if this page's route table disagrees with the code.
- `guard::router_tests` runs the real router in enforced mode with a token per role: a Viewer gets
  403 and a `DENIED` event on every route above Viewer; the fact-check attack (catalog, `*` webhook,
  catalog delete, forged `open-pr` author) is refused and audited; admin changes are audited with
  secrets redacted; SQL preview refuses writes and audits every query; an unlisted route is refused
  by default; a cross-origin preflight from `https://evil.example` gets no CORS grant and a
  cross-site `POST` in `dev_header` mode is refused.
- `iceage_core::sql_guard` tests: the nested-comment payload that replaced a table on Sail, each
  statement verb wrapped in that trick and in `--`, `#` and `;` variants, CTE writes,
  backslash-escaped and double-quoted string tricks (with the parser alone and with all layers),
  raw strings, the lexical rules, and every non-query statement kind listed above. For the size
  limits: a child process shows that an uncapped 100,000-term `+` or `UNION ALL` chain overflows a
  2 MiB stack, chains just under the token cap pass on a 2 MiB stack and one more term is refused,
  and oversized text and deep nesting are refused.
- `guard::tests::build_router_registers_routes_only_with_route` fails if `build_router` uses
  `.nest`, `.merge`, `.route_service`, `.nest_service` or a macro, which the coverage test could
  not see. `denial_limiter_coalesces_per_window` and
  `repeated_denials_are_coalesced_and_the_chain_stays_valid` cover coalescing.
- `iceage-cli` `remote_pr_open_sends_no_default_author`.
- `sail::drop_ref_tests` drops a tag and `main` through `CatalogBridge` with and without a Spark
  Connect engine and checks that nothing reaches the catalog. The live test
  `tests/tests/live_refs.rs` does the same against the quickstart REST catalog and Spark Connect
  engine, and checks that the tag is still there.
- `iceage-cli` `local_cli_approve_refuses_the_author_and_audits`.
