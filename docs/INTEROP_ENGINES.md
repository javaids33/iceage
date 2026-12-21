# IceAge with other engines and platforms

Tools that already work on Iceberg can take part in IceAge's review flow without being rewritten.
This page answers four questions for each tool:

- (a) Can IceAge watch it?
- (b) Can its writes go through IceAge's review flow?
- (c) Can its reads count as release-channel consumers?
- (d) What gets in the way?

The page also ranks the options, lists the connectors worth building, and states what cannot work.

Evidence uses four labels:

- **Tested.** Run against the quickstart stack on 21 December 2026. The output is in
  [INTEROP_ENGINES_DEMO.md](INTEROP_ENGINES_DEMO.md).
- **Cited.** The linked vendor or Apache documentation, or source code, says so. Not run here.
- **Unverified.** We could not confirm it from a primary source. Treat it as an open question.
- **Idea.** A design that has not been built.

## Short answer

1. **Read-only observing already works for any catalog IceAge can reach over Iceberg REST.**
   - Snapshots written by other engines show up as `UNMANAGED_WRITE` commits
     ([ADOPTING.md](ADOPTING.md), tested earlier with PyIceberg and LakeSail).
   - The other engines do not see IceAge at all.
2. **Engines that speak Iceberg REST adopt IceAge's review flow by changing one URI.** IceAge now
   serves an Iceberg REST proxy at `/iceberg`. Engines point their catalog `uri` at it, and IceAge
   forwards calls to the real catalog. For tables a policy covers, there are three modes:
   - `observe` records commits and reads;
   - `enforce` refuses commits to `main`, with an Iceberg `ForbiddenException`;
   - `redirect` rewrites a commit to `main` onto a new branch and opens a data PR for it.

   **Tested** with PyIceberg 0.12 and with pyspark-client 4.1.4 through LakeSail 0.8.0.
3. **Engines that can write branches themselves get a second path:** write-audit-publish (WAP).
   - Spark, Flink, PyIceberg and Starburst can all write a branch.
   - Then `POST /api/prs/from-branch` opens a PR for that branch.
   - **Tested** with PyIceberg `append(branch=)` and with Sail `INSERT INTO t.branch_x`.
4. **Closed platforms only partly fit.**
   - **Snowflake** can write to an external Iceberg REST catalog (**cited**), so it could sit
     behind the proxy, but this is **untested**.
   - **Databricks** cannot write to an external REST catalog, and does not read from an arbitrary
     one (**cited**). IceAge can only observe Unity Catalog tables from outside.
   - **Starburst Enterprise** supports REST catalogs and branch writes (**cited**). Whether Starburst
     Galaxy accepts an arbitrary REST URI is **unverified**.

## How IceAge can attach to a tool

| Mode | What IceAge does | What the tool changes | Status |
| --- | --- | --- | --- |
| **Observer (poll)** | Reads the catalog's snapshot history and marks foreign snapshots as `UNMANAGED_WRITE`. | Nothing. | Tested (v0.1.0) |
| **Observer (proxy)** | Proxy in `observe` mode: forwards everything, audits each commit with what `enforce` would have done, counts reads per table, and registers named readers as channel consumers. | Catalog `uri` (and optionally a consumer header). | Tested |
| **WAP → PR** | The tool writes a branch itself; `POST /api/prs/from-branch` opens a code-less PR with schema diff, row diff and guardrails. | Write to a branch, then call IceAge. | Tested |
| **REST proxy `enforce`** | Refuses commits that move a protected ref (403 `ForbiddenException` naming the PR flow). Branch commits pass. | Catalog `uri`. | Tested |
| **REST proxy `redirect`** | Rewrites a commit to `main` onto `ext_<id>` and opens a PR. The tool sees success, and `main` moves only when the PR merges. | Catalog `uri`. | Tested |
| **Connector** | A plugin in the tool's own ecosystem: an Airflow operator, a Dagster resource, a Trino event listener, dbt hooks. | Install the plugin. | Idea (see [the plan](#connector-and-plugin-plan)) |

### Why the REST proxy is the strongest agnostic path

- **Reach.** The Iceberg REST protocol is the one interface that Spark, Flink, Trino, PyIceberg,
  Starburst and Snowflake all speak to a catalog they do not own. For an engine with a REST
  catalog, adopting the proxy is a configuration change, and no IceAge code runs inside the engine.
- **No help needed from the engine.** The commit body already says what it changes. A commit
  `{requirements, updates}` names the ref it moves (`set-snapshot-ref` with `ref-name`) and the
  snapshot it expects that ref to hold (`assert-ref-snapshot-id`) (cited: [REST spec][rest-spec]).
  The proxy can therefore rewrite `ref-name: main` to a branch.
  - This matters most for engines that **cannot** target a branch themselves: Trino OSS
    (cited: [trino#31135][trino-pr], still open), Snowflake and Databricks.
  - Engines that can target a branch could use WAP alone. They still gain from the proxy, because
    it stops them going around review.
- **Correct refusals.** A 403 maps to `ForbiddenException`, which Java clients do not retry. A 409
  means `CommitFailedException` and clients retry it (cited: [REST spec][rest-spec]). The proxy
  therefore never returns 409 for a policy refusal.
- **Prior art does branching differently.**
  - Nessie puts the branch in the URI (`/iceberg/<branch>|<warehouse>`) and calls its REST support
    experimental (cited: [Nessie][nessie]).
  - lakeFS puts it in the namespace (`<repo>.<branch>.<ns>`), and only in lakeFS Enterprise
    (cited: [lakeFS][lakefs]).
  - Both make the engine name a branch. IceAge's proxy keeps table names unchanged and decides
    per commit.
  - Gravitino's pre-event listeners can veto an operation with `ForbiddenException`
    (cited: [Gravitino][gravitino-cfg]). That is the closest existing hook. Whether its update
    event exposes ref-level updates is **unverified**.

WAP alone is not enough to rank first. It needs each tool to choose to write a branch, and it does
nothing about a job that writes to `main` anyway. In practice the proxy and WAP work together:
`enforce` mode refuses writes to `main`, and its error message points the writer to the WAP and PR
route.

## Per system

### Apache Spark (OSS, Iceberg runtime)

- **(a) Observer.**
  - Poll: tested in v0.1.0 through LakeSail.
  - Proxy: a JVM `SparkCatalog` with `type=rest` and `uri=http://iceage/iceberg` would read
    through it. That config is cited ([REST catalog docs][iceberg-rest-docs]); the JVM client was
    **not run here**.
- **(b) Managed writes.**
  - WAP: set `write.wap.enabled=true` and `spark.wap.branch`, then publish with
    `CALL system.fast_forward('db.t','main','audit-branch')`. Writing to `db.t.branch_x` works too
    (cited: [branching][iceberg-branching], [Spark writes][iceberg-spark-writes]).
  - Behind the proxy, that final `fast_forward` is a commit to `main`:
    - `enforce` refuses it;
    - `redirect` turns it into a branch plus a PR. This is **untested** for the procedure.
  - Note: "Operations do not create the branch if it does not exist."
- **(c) Telemetry.** The Java `RESTCatalog` sends every `header.*` catalog property as an HTTP
  header, so `spark.sql.catalog.X.header.X-IceAge-Consumer=nightly-report` names the reader. This is
  cited from code ([RESTUtil.configHeaders][restutil]) and **not run with JVM Spark**.
- **(d) Constraints.**
  - Auth: with `ICEAGE_AUTH_MODE=enforced`, the engine sends an IceAge token
    (`.token` / `rest.auth.type`). This was not tested with JVM Spark.
  - The Iceberg Spark runtime is Apache-2.0.

### LakeSail 0.8.0 (Spark Connect)

- **(a) Observer.** Tested: `SAIL_CATALOG__LIST=[{type="iceberg-rest", name="lake",
  uri="http://host.docker.internal:18100/iceberg"}]`, then `SELECT` through the proxy.
- **(b) Managed writes.** Tested:
  - `INSERT INTO` main is refused in `enforce` mode and redirected in `redirect` mode.
  - `ALTER TABLE t CREATE BRANCH b` followed by `INSERT INTO t.branch_b` passes in `enforce` mode,
    and `/api/prs/from-branch` opens a PR for it.
  - Sail reports the 403 as `forbidden: Iceberg REST catalog commit forbidden ... status code 403`.
    It drops IceAge's message text, so the user sees no hint about the PR route.
- **(c) Telemetry.** **Unverified** whether Sail's `iceberg-rest` catalog can send custom headers or
  a bearer token. In the test, Sail's writes were recorded as `local-dev` (IceAge's dev identity),
  and its engine string as `Sail/0.8.0` (from `User-Agent`).
- **(d) Constraints.** Without a way to send a token, Sail cannot authenticate to IceAge when
  `ICEAGE_AUTH_MODE=enforced`. This is **unverified**.

### Trino (OSS 484)

- **(a) Observer.** `iceberg.catalog.type=rest` with `iceberg.rest-catalog.uri` pointing at the
  proxy (cited: [Trino metastores][trino-meta]). Trino sees a normal REST catalog.
- **(b) Managed writes.**
  - OSS Trino reads branches (`FOR VERSION AS OF 'b'`) but **cannot write them**. The PR that adds
    `CREATE BRANCH` and `t@branch` DML is open (cited: [trino#31135][trino-pr]).
  - So with the proxy, Trino writes to `main` are either refused (`enforce`) or redirected
    (`redirect`), and redirect is the only way a Trino write can become a PR.
- **(c) Telemetry.**
  - `iceberg.rest-catalog.http-headers` adds static, non-sensitive headers, so
    `X-IceAge-Consumer: trino-prod` works per Trino catalog (cited: [Trino metastores][trino-meta]).
  - Per-query telemetry needs an EventListener. `QueryCompletedEvent` carries `ioMetadata.inputs`,
    the tables each query read (cited: [event listener SPI][trino-el]).
- **(d) Constraints.**
  - Auth: `iceberg.rest-catalog.security=OAUTH2` with a static token would carry an IceAge token.
    This was not tested.
  - `iceberg.rest-catalog.vended-credentials-enabled` defaults to false.
  - Trino caches table metadata, so after a redirect it may keep showing the snapshot it just
    committed. This is **untested**.

### Apache Flink

- **(a) Observer.** `catalog-type=rest` (cited: [Flink configuration][iceberg-flink-conf]).
- **(b) Managed writes.**
  - The write option `branch`, `FlinkSink...toBranch("audit")`, and branch reads are all available
    (cited: [Flink writes][iceberg-flink-writes]).
  - A streaming job commits at every checkpoint. Under `redirect`, that would open one PR per
    checkpoint. Use `enforce` plus a WAP branch per job instead.
- **(c) Telemetry.** `header.*` support is likely, because Flink uses the same Java `RESTCatalog`.
  This is **unverified**.
- **(d) Constraints.** Same as Spark. Nothing was run here.

### PyIceberg

- **(a) Observer.** Tested through the proxy: `uri=http://iceage/iceberg`, `warehouse=<IceAge
  catalog id>`.
- **(b) Managed writes.** All tested:
  - `enforce` refuses `append()` to `main` with `ForbiddenError` and IceAge's message;
  - `append(df, branch=...)` passes;
  - `redirect` lands the append on `ext_<id>` and opens a PR, which then merged after an
    independent approval.

  Branch writes need PyIceberg ≥ 0.10.0 (cited: [0.10.0 release][pyiceberg-010]).
- **(c) Telemetry.** Tested: `header.X-IceAge-Consumer=finance-dashboard` registered that reader on
  the table's `CURRENT` channel (cited: [PyIceberg configuration][pyiceberg-conf]).
- **(d) Constraints.**
  - PyIceberg 0.12 sends `Authorization: Bearer None` when no token is set. The proxy ignores
    bearer tokens that are not IceAge tokens unless auth is enforced.
  - With enforced auth, set `token=iceage_pat_...`. That case was not tested.

### Hive Metastore–backed catalogs

- **(a) Observer.**
  - `HiveCatalog` commits by swapping the `metadata_location` table parameter in HMS under a lock,
    or with a single atomic `alter_table` after HIVE-26882 (cited:
    [catalog properties][iceberg-catalog-props], [HIVE-26882][hive-26882]).
  - Engines that use `HiveCatalog` **never call a REST endpoint**, so a proxy cannot see their
    commits.
  - IceAge can still observe by polling, if a REST front exists. Options:
    - Hive's own Iceberg REST servlet at `/iceberg/v1/` (cited: [Hive Iceberg REST][hive-rest]);
    - Gravitino's Iceberg REST service (cited: [Gravitino IRC][gravitino-irc]);
    - Polaris HMS federation (cited: [Polaris HMS federation][polaris-hms]).
- **(b) Managed writes.** Only after engines move from `HiveCatalog` to a REST catalog, and that
  REST catalog is then fronted by IceAge's proxy.
- **(c) Telemetry.** Through the proxy, once on REST. HMS notification-log listeners might allow
  passive observation, but that is **unverified**.
- **(d) Constraints.**
  - Any writer still using the Thrift `HiveCatalog` bypasses enforcement completely.
  - Give such writers read-only HMS access, or move them to REST.

### AWS Glue Data Catalog and S3 Tables

- **(a) Observer.**
  - Glue's Iceberg REST endpoint is `https://glue.<region>.amazonaws.com/iceberg`, authenticated
    with SigV4 (`rest.signing-name=glue`) or OAuth 2.0 bearer tokens through token exchange. Its
    prefix is `/catalogs/{catalog}` (cited: [Glue IRC][glue-irc]).
  - **IceAge's REST client has no SigV4 signer today**, so IceAge cannot reach Glue or S3 Tables
    yet. Adding SigV4 is a prerequisite.
- **(b) Managed writes.**
  - Glue lists `UpdateTable` among its supported APIs and does not list transactions
    (cited: [Glue IRC][glue-irc]).
  - Whether Glue's REST endpoint accepts `set-snapshot-ref` for non-main branches is
    **unverified**, so `redirect` mode on Glue is **unverified**.
  - S3 Tables "only supports standard table metadata operations" and has no `stage-create`
    (cited: [S3 Tables open source][s3tables-oss]).
  - On S3 Tables, any user branch stops automatic snapshot expiry ([ARCHITECTURE.md](ARCHITECTURE.md)).
    Redirect branches must therefore be dropped promptly; IceAge drops them on merge and on close.
- **(c) Telemetry.** Through the proxy once IceAge can sign upstream.
- **(d) Constraints.**
  - Lake Formation vends S3 credentials on `LoadTable`, scoped to the caller's grants
    (cited: [Glue IRC APIs][glue-irc-apis]).
  - The proxy calls upstream **as IceAge**, so vended credentials would carry IceAge's grants, not
    the end user's. That would widen data access.
  - A production proxy in front of a credential-vending catalog needs an identity-passthrough mode,
    which is an idea and is not built. See [the limits](#limits-of-the-proxy-prototype).

### Databricks (Unity Catalog Iceberg REST, UniForm)

- **(a) Observer.**
  - Unity Catalog serves Iceberg REST at `/api/2.1/unity-catalog/iceberg-rest`
    (cited: [Databricks external access][dbx-ext]).
  - IceAge could register it as a catalog and poll it. This is **untested**: it needs UC's OAuth
    machine-to-machine flow to work with IceAge's `oauth2_client_credentials` client.
  - Databricks would not see IceAge.
- **(b) Managed writes.**
  - **Managed Iceberg tables** are read/write for external engines through that endpoint.
    **Foreign tables** and **UniForm** Delta tables are read-only (cited: [Databricks external access][dbx-ext]).
  - So external engines writing UC managed Iceberg tables could go through IceAge's proxy in front
    of UC.
  - Databricks compute itself writes UC directly and cannot be pointed at another REST catalog:
    "Foreign Iceberg tables are read-only in Databricks" (cited: [Databricks Iceberg][dbx-iceberg]).
  - "Branching and tagging aren't supported" (cited: [Databricks Iceberg][dbx-iceberg]), so
    `redirect` onto a UC table branch is **unverified at best**.
- **(c) Telemetry.**
  - Not through the proxy for Databricks' own queries.
  - Databricks federates Glue, HMS and Snowflake Horizon. We found no generic Iceberg REST
    federation (absence **unverified**), so Databricks cannot read through IceAge.
- **(d) Constraints.** Platform-level (see [the limits](#what-cannot-work-without-the-vendor)).

### Starburst (Enterprise and Galaxy)

- **(a) Observer.** Starburst Enterprise (SEP) supports `iceberg.catalog.type=rest`
  (cited: [SEP Iceberg][sep-iceberg]).
- **(b) Managed writes.**
  - Galaxy and SEP 476-e support `CREATE BRANCH dev IN TABLE t`, `INSERT INTO t @ dev`, and
    `ALTER BRANCH main IN TABLE t FAST FORWARD TO dev`. Tags, renames, cherry-pick and retention are
    not supported (cited: [Starburst blog][sep-branches]).
  - That gives SEP both WAP and proxy routes.
  - Galaxy offers Polaris, S3 Tables and Tabular REST catalogs (cited: [Galaxy catalogs][galaxy-cat]).
    Whether Galaxy accepts **an arbitrary REST URI**, such as IceAge's proxy, is **unverified**.
- **(c) Telemetry.** Inherits Trino's `http-headers` and event-listener SPI. **Unverified** for
  Starburst, and Galaxy, being managed, may not allow custom listeners.
- **(d) Constraints.** Commercial licence. Galaxy's catalog list may not include generic REST.

### Snowflake (Iceberg tables, Open Catalog, catalog-linked databases)

- **(a) Observer.**
  - Snowflake Horizon serves Iceberg REST for Snowflake-managed tables at
    `https://<acct>.snowflakecomputing.com/polaris/api/catalog`, and "Creating Iceberg tags and
    branches isn't supported" (cited: [Horizon IRC][sf-horizon]).
  - IceAge could poll Horizon as an observer. This is **untested**.
  - Snowflake Open Catalog is managed Polaris. Its internal catalogs are read/write for any engine;
    its external catalogs are read-only (cited: [Open Catalog][sf-open]).
- **(b) Managed writes.**
  - Snowflake can **write** to an external REST catalog: a catalog integration with
    `CATALOG_SOURCE = ICEBERG_REST`, `REST_CONFIG (CATALOG_URI, PREFIX, CATALOG_NAME …)` and
    `REST_AUTHENTICATION TYPE = OAUTH | BEARER | SIGV4` (cited: [catalog integration][sf-ci]).
    Writes to externally managed tables and catalog-linked databases became GA on 17 October 2025,
    autocommit only (cited: [release note][sf-ga]).
  - So `CATALOG_URI = 'https://iceage/iceberg'` with `TYPE = BEARER` and an IceAge token would put
    Snowflake writes behind the proxy. This is **untested**.
  - Use `enforce`, not `redirect`. Snowflake "ensures that changes are committed to your remote
    catalog before updating the table in Snowflake" (cited: [Snowflake Iceberg][sf-iceberg]).
    After a redirect, Snowflake would believe its snapshot is current while `main` has not moved,
    until its next refresh (`REFRESH_INTERVAL_SECONDS`, default 30). This is a reasoned risk, not
    tested.
  - Which ref Snowflake commits to (presumably `main`) is **unverified**.
- **(c) Telemetry.**
  - No custom-header parameter is documented in the catalog integration (absence **unverified**),
    so the consumer identity is the token's subject: one IceAge token per integration.
  - Per query: `QUERY_TAG` appears in `QUERY_HISTORY.query_tag` (cited: [parameters][sf-params]).
    A connector could read it with Snowflake credentials.
- **(d) Constraints.**
  - Snowflake-managed tables have no branches.
  - Snowflake's writes to its *own* managed tables never pass through an external catalog.

### dbt

- **(a)/(b)** dbt does not talk to the catalog itself; its adapter's engine does.
  - dbt-spark, dbt-trino and Starburst adopt the proxy through their engine's catalog config.
  - dbt Core 1.10+ `catalogs.yml` lists `iceberg_rest` for Snowflake and DuckDB
    (cited: [catalogs.yml][dbt-catalogs]). So dbt-snowflake would reach the proxy through a
    Snowflake catalog integration.
  - `plugins/dbt-iceage` already compiles dbt projects into IceAge PR bundles, which is IceAge
    doing the write.
- **(c)** Through the engine.
- **(d)** See [the plan](#connector-and-plugin-plan) for a WAP mode for dbt runs.

### Apache Polaris (and Snowflake Open Catalog)

- Polaris can federate to other Iceberg REST, HMS or Hadoop catalogs. Errors from the remote
  catalog pass through to the caller (cited: [Polaris REST federation][polaris-rest]).
- Its policy framework has compaction and snapshot-expiry policies, but no "protect main" policy
  (cited: [Polaris policy][polaris-policy]; absence **unverified**).
- IceAge's proxy can sit in front of Polaris like any REST catalog. Polaris's `prefix` is passed
  through from `/v1/config`.
- Support for `set-snapshot-ref` on branches is expected, but **unverified**.

## Adoption matrix

Ranked by value divided by effort.

- **Status:** Tested here, Cited (documented, not run), Unverified, Blocked, or n/a.
- **Effort** is for IceAge's side: XS = configuration and docs; S = days; M = 1–3 weeks;
  L = needs the vendor.

| Rank | System | Observer | WAP → PR | REST proxy enforce / redirect | Connector | Value | Effort |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | **PyIceberg** | Tested | Tested | Tested / Tested | Python helper (S) | High: scripts, notebooks, Dagster | XS |
| 2 | **Spark OSS** (JVM) | Cited | Cited | Cited / Cited (proc. untested) | listener for telemetry (M), optional | High: most batch writes | XS |
| 3 | **LakeSail** | Tested | Tested | Tested / Tested | — | Medium | XS |
| 4 | **Trino OSS** | Cited | Blocked (no branch writes) | Cited / Cited, the only route for Trino writes | event listener (M) | High: big read population | S |
| 5 | **Flink** | Cited | Cited | Cited / not advised for streaming | — | Medium | XS |
| 6 | **Starburst SEP** | Cited | Cited | Cited / Cited | event listener (M, unverified) | Medium | S |
| 7 | **dbt** (via engine) | via engine | Idea: dbt-iceage WAP mode | via engine | dbt-iceage (S) | High | S |
| 8 | **Airflow / Dagster** | n/a | Idea: operators | n/a | provider/resource (S–M) | High for adoption | S–M |
| 9 | **Snowflake** (external tables) | Unverified (Horizon poll) | Blocked (no branches) | Cited enforce / redirect risky | QUERY_HISTORY reader (M) | High, enterprise | M |
| 10 | **Polaris / Open Catalog** | Cited | as engine | Cited / Unverified (refs) | — | Medium | XS |
| 11 | **Glue / S3 Tables** | Blocked: needs SigV4 | as engine | Blocked: SigV4, identity passthrough | — | High on AWS | M |
| 12 | **HMS (Thrift)** | via REST front only | as engine | Blocked until engines use REST | — | Medium, legacy | M (migration) |
| 13 | **Databricks** | Unverified (UC IRC poll) | Blocked | Blocked for DBR compute; external writers to UC managed tables: Unverified | — | High, but needs Databricks | L |
| 14 | **Starburst Galaxy** | Unverified | Cited (branch DML) | Unverified (arbitrary REST URI) | — | Medium | L |

## The prototype on this branch

The implementation is in `crates/iceage-server/src/iceberg_proxy.rs` and
`crates/iceage-cicd/src/external.rs`.

**Routes.** `/iceberg/v1/{*path}` handles every Iceberg REST call.

- `GET /iceberg/v1/config?warehouse=<IceAge catalog id>` returns the upstream config with
  `overrides.prefix=<catalog id>`.
- `uri` is stripped from `defaults` and `overrides`. Otherwise a client could follow it to the real
  catalog and go around IceAge.
- Calls without a prefix go to the default catalog.

**Pass-through.**

- Config, namespaces, list, load and create calls are forwarded to the catalog's upstream URI.
  The upstream `prefix`, read from the upstream `/v1/config` and cached for 60 seconds, is
  inserted into the path.
- IceAge authenticates upstream with **its own** catalog credentials. The client's
  `Authorization` header is never forwarded.
- Forwarded request headers: `Content-Type`, `Accept`, `X-Iceberg-Access-Delegation`,
  `Idempotency-Key`, `If-None-Match`.

**Commit interception.** `POST .../namespaces/{ns}/tables/{t}` and `POST .../transactions/commit`
go through `decide_commit`, which is pure and unit-tested. For tables the policy covers:

| Commit | `observe` | `enforce` | `redirect` |
| --- | --- | --- | --- |
| `set-snapshot-ref` on a protected ref (append, overwrite, fast-forward, rollback) | pass, audited with `enforce_would` | 403 | rewritten onto `ext_<id>`; original `assert-ref-snapshot-id` on `main` kept; `assert-ref-snapshot-id {ref: ext_<id>, snapshot-id: null}` added; PR opened |
| same, but every new snapshot is `operation=replace` (compaction) | pass | pass (`allow_compaction`) | pass |
| `set-snapshot-ref` on another ref (branch write) | pass | pass | pass |
| `assert-create` (new table) | pass | pass | pass |
| `remove-snapshot-ref` of a protected ref | pass | 403 | 403 |
| table-wide changes without a ref move (`set-current-schema`, `set-default-spec`, `set-default-sort-order`, `set-location`, `upgrade-format-version`, `remove-schemas`, `remove-partition-specs`) | pass | 403 | 403 |
| `set-current-schema` alongside a redirected data commit | — | 403 | held back and noted; the merge makes the branch snapshot's schema current |
| `set-properties` / `remove-properties` on `table-code.*` | pass | 403 | 403 |
| other property changes (for example `write.wap.enabled`) | pass | pass | pass |
| drop or rename of a protected table | pass | 403 | 403 (`protect_ddl`) |

**PRs for writes IceAge did not make** (`iceage_cicd::external`).

- *What the PR records.* The branch, the base snapshot (from the commit's assertion, or the fork
  point for WAP branches), the schema diff, an `EXCEPT ALL` row diff with sample rows, and
  guardrails.
- *Quality gates.* The quality gates of the code attached to `main`, if any, run on the branch.
  That path is not exercised live (the test table had no code).
- *Rules.* Two guardrail rules are added:
  - `external_write_review`: an approval from someone other than the writer is needed;
  - `not_fast_forward`: the branch does not descend from its base. An approval cannot clear this
    rule.
- *Lifecycle.*
  - Merge fast-forwards `main`.
  - Update-branch is refused, because there is no code to rebuild.
  - Recheck re-runs the diffs on the existing branch.
- *Signed code.* `require_signed_bundle` is satisfied by the independent approval rather than by a
  signature. **Owner decision (2026-12-21): confirmed.** Writes from other engines are allowed, not
  blocked: other workflows may already write to a table, and IceAge adds a review pattern without
  breaking what is already in motion. `observe` stays the default mode; `enforce` and `redirect`
  are opt-in per catalog.

**Observer and consumer capture.**

- Every commit through the proxy is audited (`iceberg_proxy.commit`, outcome `OBSERVED`, `PASSED`,
  `DENIED`, `REDIRECTED` or `FAILED`), and so are drops, renames, policy changes and PR opening.
- Every successful table or view load increments a per-table counter (`GET /api/iceberg-proxy/reads`).
- A load from a caller named by `X-IceAge-Consumer`, or holding an IceAge API token, records a
  heartbeat on each non-retired channel of that table:
  - on the `main` / compat-view channels by default;
  - on the channel for a named ref when `X-IceAge-Ref` is sent.
- The `X-IceAge-Actor` dev header alone does not register a consumer.

**Policy.**

- Set with `PUT /api/iceberg-proxy/policies/{catalog}` (admin only):
  `{mode, protected_refs, tables, allow_compaction, protect_ddl, open_pr, branch_prefix, consumer_header}`.
- Stored in `kv_state`. The default is `observe` for all tables.
- **Not yet in:** the CLI, the UI, or GitOps export.

### Limits of the proxy prototype

- **A redirect looks like success to the writer.** The engine's in-memory table state says its
  snapshot is on `main` until it reloads.
  - PyIceberg after `refresh()` and Sail on the next query both read `main` unchanged (tested).
  - Engines with long-lived caches (Snowflake, Trino with metadata caching) may diverge. Prefer
    `enforce` for them.
- **Identity.** The upstream catalog sees IceAge, not the engine. Vended credentials are therefore
  IceAge's, and catalog-side ACLs per engine user no longer apply. Before this goes in front of
  Polaris, Unity Catalog, Glue or Horizon, it needs an identity-passthrough mode (forward the
  client's token upstream). That is an idea and is not built.
- **The proxy guards the catalog, not storage.** An engine with direct catalog credentials, or a
  `HiveCatalog`/`GlueCatalog` SDK client, goes around it. Engines must get catalog access only
  through IceAge.
- **Each redirected commit opens its own branch and PR.** That suits batch jobs, not streaming.
- **Not live-tested:** multi-table `transactions/commit` (rewriting is implemented); views
  (pass through unprotected); server-side scan planning (passes through); `ICEAGE_AUTH_MODE=enforced`
  with tokens from PyIceberg or Spark; JVM Spark, Flink, Trino.
- **Scale.** The read counter writes one SQLite row per `loadTable`. PR evaluation runs in a
  background task (the PR number is reserved and returned in `X-IceAge-PR`) and scans the
  catalog for blast radius.

## Connector and plugin plan

| # | Artifact | What it does | Where it lives | Effort | Upstream? |
| --- | --- | --- | --- | --- | --- |
| 1 | **Proxy hardening** | Policy in CLI, UI and GitOps; identity passthrough; per-ref read attribution; batching for read counters; live tests with JVM Spark, Trino and Flink | `iceage` repo | M | — |
| 2 | **SigV4 signer in the REST client** | Lets IceAge (and the proxy) reach Glue and S3 Tables | `iceage-storage` | M | — |
| 3 | **`iceage` Python client** | `open_pr_from_branch`, `wait_for_checks`, `merge`, `revert`; plus a `pyiceberg_catalog()` helper that sets `uri`, `warehouse` and consumer headers | `iceage` repo `clients/python` → PyPI | S | — |
| 4 | **Airflow provider** (`airflow-provider-iceage`) | `IceAgeOpenPrOperator` (from a WAP branch), `IceAgePrChecksSensor`, `IceAgeMergeOperator`, `IceAgeRevertOperator`. Built on #3 | `iceage` repo `integrations/airflow` → PyPI | S–M | Listing in the Airflow ecosystem page, not the Apache providers repo |
| 5 | **Dagster resource** (`dagster-iceage`) | Resource plus an asset check that fails while the PR is not `READY`; works with `dagster-iceberg`'s PyIceberg IO managers ([dagster-iceberg][dagster-iceberg]) | `iceage` repo `integrations/dagster` | S–M | Could be offered to `dagster-iceberg` as an optional WAP mode |
| 6 | **dbt-iceage WAP mode** | Pre-hook sets the engine's branch (`spark.wap.branch`, PyIceberg `branch=`, Starburst `@branch`); `on-run-end` calls `/api/prs/from-branch` and waits for checks | `plugins/dbt-iceage` | S | — |
| 7 | **Trino event listener** | Posts `QueryCompletedEvent` inputs (catalog, schema, table) to `/api/channels/{id}/heartbeat`, giving per-query consumer telemetry. Should also load in Starburst SEP (unverified) | `iceage` repo `integrations/trino-event-listener` (Java, Apache-2.0) | M | Possibly a generic "HTTP event listener" contribution to Trino |
| 8 | **Spark listener** (optional) | `QueryExecutionListener` that reports tables read, for per-query telemetry. Not needed for writes (WAP and proxy cover them) | `integrations/spark` | M | — |
| 9 | **Snowflake notes and telemetry reader** | Doc with a `CREATE CATALOG INTEGRATION ... CATALOG_URI='https://iceage/iceberg' ... TYPE=BEARER` example (enforce mode only); a connector reading `ACCOUNT_USAGE.QUERY_HISTORY` `query_tag` into channel heartbeats | `docs/` + `iceage-ops` connector | S + M | — |
| 10 | **Databricks notes** | Doc: register UC's Iceberg REST endpoint as an IceAge catalog to observe; put external engines that write UC managed Iceberg tables behind the proxy; Databricks compute stays outside | `docs/` | XS | — |

**Worth contributing upstream (draft, owner approval first):**

- An Iceberg *docs* page, or a reference implementation, for the "branch-protection REST proxy"
  pattern. It would cover:
  - how to rewrite `set-snapshot-ref`;
  - why to refuse with 403 rather than 409;
  - stripping `uri` from `/v1/config`;
  - credential-vending caveats.

  This needs **no** change under `format/`. Per project rules, the owner decides before anything
  is posted.
- A Polaris discussion on a "protected refs" policy type in its existing policy framework, so the
  catalog itself refuses commits to `main`. That would make the proxy unnecessary for Polaris
  users. Draft only.
- Following trinodb/trino#31135 (branch DML). When it merges, Trino gains the WAP route.

## What cannot work without the vendor

- **Snowflake.**
  - *Managed tables (Horizon).* Snowflake's own writes to Snowflake-managed Iceberg tables never
    pass through an external catalog, and Horizon does not support branches. IceAge can only
    observe them by polling Horizon (untested), and can never redirect or refuse them.
  - *Externally managed tables.* Writes can be refused by the proxy (enforce, untested).
    Redirecting them risks a divergent Snowflake view.
  - *Needs Snowflake.* Branch support in Horizon and in external writes, a way to send custom
    headers, or a pre-commit hook.
- **Databricks.**
  - Databricks compute cannot write to a foreign Iceberg catalog. It reads foreign Iceberg only
    from Glue, HMS and Snowflake Horizon, and only `main`.
  - Its writes go to Unity Catalog directly. IceAge can only observe UC tables from outside, and
    Databricks reads cannot register as consumers through IceAge.
  - *Needs Databricks.* Generic Iceberg REST federation (read and write), branch support, or UC
    commit hooks or webhooks.
  - Telemetry might come from Databricks system tables. That is **unverified** and would need
    workspace credentials.
- **Starburst.**
  - SEP has REST catalogs and branch DML, so it can work fully; this is cited, not tested.
  - For Galaxy, whether it accepts an arbitrary REST catalog URI, and whether custom event
    listeners can be installed, is **unverified**. If it cannot, Galaxy is observer-only from
    IceAge's side.
- **Everyone.** Enforcement holds only if the engine cannot reach the real catalog with write
  credentials. That is an access-control decision in each platform, not something IceAge can
  impose.

## Not verified

- Glue REST handling of `set-snapshot-ref` and branches.
- Polaris snapshot-ref support.
- Flink `header.*` pass-through.
- Whether a Snowflake catalog integration can send custom headers.
- Which ref Snowflake commits to.
- Whether Starburst Galaxy accepts an arbitrary REST URI.
- Event listeners in Starburst.
- Whether Sail's `iceberg-rest` catalog can send headers or tokens.
- Whether UC OAuth machine-to-machine works with IceAge's OAuth client.
- Databricks generic REST federation (we found none).
- Trino and Snowflake cache behaviour after a redirect.
- The JVM Spark, Flink and Trino clients against the proxy (only PyIceberg and LakeSail were run).

[rest-spec]: https://github.com/apache/iceberg/blob/main/open-api/rest-catalog-open-api.yaml
[iceberg-rest-docs]: https://iceberg.apache.org/docs/nightly/rest-catalog/
[iceberg-branching]: https://iceberg.apache.org/docs/latest/branching/
[iceberg-spark-writes]: https://iceberg.apache.org/docs/latest/spark-writes/
[restutil]: https://github.com/apache/iceberg/blob/main/core/src/main/java/org/apache/iceberg/rest/RESTUtil.java
[iceberg-flink-conf]: https://iceberg.apache.org/docs/latest/flink-configuration/
[iceberg-flink-writes]: https://iceberg.apache.org/docs/latest/flink-writes/
[iceberg-catalog-props]: https://iceberg.apache.org/docs/latest/catalog-properties/
[hive-26882]: https://issues.apache.org/jira/browse/HIVE-26882
[hive-rest]: https://hive.apache.org/docs/latest/admin/iceberg-rest-catalog/
[gravitino-irc]: https://gravitino.apache.org/docs/next/iceberg-rest-service
[gravitino-cfg]: https://gravitino.apache.org/docs/next/gravitino-server-config
[polaris-hms]: https://polaris.apache.org/releases/1.7.0/federation/hive-metastore-federation/
[polaris-rest]: https://polaris.apache.org/releases/1.7.0/federation/iceberg-rest-federation/
[polaris-policy]: https://polaris.apache.org/releases/1.0.0/policy/
[pyiceberg-conf]: https://py.iceberg.apache.org/configuration/
[pyiceberg-010]: https://github.com/apache/iceberg-python/releases/tag/pyiceberg-0.10.0
[trino-meta]: https://trino.io/docs/current/object-storage/metastores.html
[trino-pr]: https://github.com/trinodb/trino/pull/31135
[trino-el]: https://trino.io/docs/current/develop/event-listener.html
[glue-irc]: https://docs.aws.amazon.com/glue/latest/dg/connect-glu-iceberg-rest.html
[glue-irc-apis]: https://docs.aws.amazon.com/glue/latest/dg/iceberg-rest-apis.html
[s3tables-oss]: https://docs.aws.amazon.com/AmazonS3/latest/userguide/s3-tables-integrating-open-source.html
[dbx-ext]: https://docs.databricks.com/aws/en/external-access/iceberg
[dbx-iceberg]: https://docs.databricks.com/aws/en/iceberg/
[sep-iceberg]: https://docs.starburst.io/latest/connector/iceberg.html
[sep-branches]: https://www.starburst.io/blog/iceberg-branching-data-management/
[galaxy-cat]: https://docs.starburst.io/starburst-galaxy/working-with-data/create-catalogs/
[sf-ci]: https://docs.snowflake.com/en/sql-reference/sql/create-catalog-integration-rest
[sf-ga]: https://docs.snowflake.com/en/release-notes/2025/other/2025-10-17-iceberg-external-writes-cld-ga
[sf-iceberg]: https://docs.snowflake.com/en/user-guide/tables-iceberg
[sf-horizon]: https://docs.snowflake.com/en/user-guide/tables-iceberg-access-using-external-query-engine-snowflake-horizon
[sf-open]: https://docs.snowflake.com/en/user-guide/opencatalog/overview
[sf-params]: https://docs.snowflake.com/en/sql-reference/parameters
[dbt-catalogs]: https://docs.getdbt.com/docs/build/iceberg/catalogs-yml
[dagster-iceberg]: https://docs.dagster.io/integrations/libraries/iceberg
[nessie]: https://projectnessie.org/guides/iceberg-rest/
[lakefs]: https://docs.lakefs.io/iceberg/
