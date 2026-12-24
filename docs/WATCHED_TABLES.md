# Watched tables: judging a table you do not own from its Iceberg metadata

Experimental, in the 0.2 preview. This page keeps two things apart: what was
**measured** and what is an **idea**.

## What it is

A watched table is an Iceberg table that someone else writes, for example a partner's Spark job.
IceAge reads only the table's metadata: the snapshot log, schemas, manifest lists and manifests. It
never reads a data file. Every new snapshot gets a verdict:

- **ADVANCE:** the snapshot looks like the ones before it. The **pin** moves to it.
- **HOLD:** a rule fired. The pin stays where it is, the watch is marked `held`, and IceAge raises
  an `upstream_drift` alert. The alert is critical when a fact fired, otherwise a warning.

The pin is the snapshot your own tables should read. Only a person can accept a held snapshot.
Agents can read the table card and explain a hold, but they cannot move the pin:

- `watch.accept` is an Approver action, and it names the held snapshot it accepts. IceAge refuses
  a snapshot it has not judged, or one with an unjudged snapshot between it and the pin. Holds on
  later snapshots stay held.
- Agent tokens are limited to an allow-list of writes that does not include `watch.accept`, so an
  agent token gets `403 TOKEN_LIMITED` even when it holds the approver role.
- Deleting a watch (which releases its holds) needs an Approver who is not an agent, and the
  answer says how many open holds it released.

Findings come in four kinds:

| Kind | Meaning | Holds? |
| --- | --- | --- |
| **Fact** | Certain from the metadata alone (schema by field id, snapshot parents, row counts, bounds) | Yes |
| **Signal** | Statistical; it can be wrong | Yes |
| **Blind** | The metadata cannot show it, for example a used column with no bounds | Yes |
| **Info** | Worth knowing, not a reason to stop (an added column, a type widening, a new numeric extreme) | No |

## Rules

| Rule | Kind | Fires when |
| --- | --- | --- |
| F1 | fact / info | A column you read is renamed, dropped or narrowed (by field id). Added columns and widenings are info only |
| F2 | fact | An overwrite or delete removed live rows, or the snapshot added row-level delete files |
| F3 | fact | The current snapshot is not a descendant of the last one seen (rollback), or the table uuid changed (replaced) |
| F4 | fact | A file holds more key values than its key range can fit, so a duplicate key is certain |
| F5 | fact / info | A value leaves a range or value set you declared in the contract, or a string column's bounds move past everything seen. A new numeric extreme with no declared range is info only |
| F6 | fact / blind | A `replace` (compaction) is not a pure rewrite: the total rows change, the rows added differ from the rows removed, a used column's null count changes, or the new files' bounds fall outside the removed files' bounds. Missing statistics on either side is blind |
| F7 | blind | A column you read has no bounds, or no null count, in the new files |
| F8 | fact | The pinned snapshot was expired by the producer, so reads at the pin now fail |
| S1 | signal | Rows added fall outside 0.5–1.5× the median append |
| S2 | signal | The median file upper bound of a numeric column falls outside 0.2–5× the baseline (catches unit changes such as dollars to cents) |
| S3 | signal | The null fraction of a column rises by more than 0.2 |
| F9 | blind | The snapshot's operation is not `append`, `overwrite`, `delete` or `replace`, or its manifests change the table through entries that are not data files this snapshot added or removed |
| (gap) | blind | Snapshots between the last one seen and now were expired before IceAge saw them |

- Signals need a warm-up of 3 appends. Declared rules (ranges, allowed values) need none.
- At registration, IceAge bootstraps a baseline from the current live files and the `added-records`
  of up to 10 earlier appends.
- When a person accepts a held snapshot, the rules that held it take it as their new baseline. An
  accepted change to cents is therefore not held again the next day.

## API

| Route | Action | Role |
| --- | --- | --- |
| `GET /api/watched-tables` | list watches | any authenticated user |
| `POST /api/watched-tables` `{catalog_id, table_fqn, contract}` | register (the current snapshot becomes the pin) | Engineer |
| `GET /api/watched-tables/{id}?limit=` | watch and its newest verdicts | any authenticated user |
| `POST /api/watched-tables/{id}/check` | check now | Engineer |
| `POST /api/watched-tables/{id}/accept` `{snapshot_id}` | accept a held snapshot, move the pin to it | Approver, never an agent |
| `POST /api/watched-tables/{id}/status` `{status: watching\|paused}` | pause or resume | Engineer |
| `DELETE /api/watched-tables/{id}` | stop watching (releases its holds) | Approver, never an agent |
| `GET /api/watched-tables/{id}/card` | the table card an agent reads | any authenticated user |
| `POST /api/watched-tables/{id}/views` `{catalog_id, view_fqn, source_ref?}` | publish a pinned view (below) | Engineer |
| `DELETE /api/watched-tables/{id}/views/{view_id}` | stop publishing it and drop the view | Engineer |
| `POST /api/catalogs/{id}/watch-only` `{watch_only}` | mark a catalog watch-only: no scheduler, no health checks, no writes | Admin |

The contract names the columns you read, an optional key, optional declared `ranges` and
`allowed_values`, `warmup_appends`, and `hold_replace` (default false: hold every `replace`, even
one that passes every check below; see "What it cannot see").

```json
{"used_columns": ["payment_id", "amount", "currency"], "key": "payment_id",
 "ranges": {"amount": {"min": 0, "max": 100000}}, "allowed_values": {"currency": ["USD", "EUR"]}}
```

The background loop checks each watch every `ICEAGE_WATCH_INTERVAL_SECS` seconds (default 30).

## Pinned views and built tables: protecting what reads the watched table

The pin protects only the readers that use it. Two things make readers use it.

**A pinned view.** `POST /api/watched-tables/{id}/views` publishes an Iceberg view in a catalog
you manage:

```sql
SELECT * FROM <source_ref> VERSION AS OF <pin>
```

- **Where the view lives.** Never in a watch-only catalog, because IceAge never writes to someone
  else's catalog.
- **`source_ref`.** The name your query engine uses for the watched table, for example
  `partner.sales.payments` when the engine has the partner's catalog as `partner`. In the watched
  table's own catalog it defaults to the table name. It must be a plain dotted name, because it is
  placed into SQL.
- **When it moves.** The view moves only when the pin moves: after a passing verdict (on the next
  check) or a human accept. It never moves while the watch holds.
- **How it is written.**
  - Each move is one atomic catalog commit that adds a view version, so the view's version log is
    the pin's history.
  - The view's schema is the pinned snapshot's schema, so a column the producer adds later appears
    only when the pin reaches it.
- **Readers.** Dashboards, people and your own views should read the pinned view, not the producer's
  table. A view you build on top of the pinned view is protected the same way.
- **Safety rules.**
  - IceAge replaces only a view that its own watch published (property `iceage.watch_id`).
  - Deleting a watch leaves its views in place, still reading the last pin.

**Tables IceAge builds.** IceAge's built tables are its materialized views. When a build reads a
watched table **in the same catalog**, it reads that table at the pin, not at `main`. The
scheduler's "input changed" trigger sees the pin too, so a built table refreshes only when the pin
moves. Building from a table in another catalog is not supported by IceAge at all: publish a
pinned view there and read the view with your engine instead.

**Access needed.** IceAge needs the catalog's `loadTable`, plus object-store read access to the
table's `metadata/` prefix. Nothing more is needed. In the tests below, the credential was a MinIO
policy allowing `s3:GetObject` on `othersite/*/metadata/*` only, and a data-file read was refused.
Vended credentials from a REST catalog are usually table-wide, so a metadata-only scope needs a
policy like that one.

## What was measured

**E2, the standalone watcher in Python** ([experiments/meta/RESULTS.md](../experiments/meta/RESULTS.md)):

- **Set-up.** Spark 4.1.1 with Iceberg 1.12.0 wrote to another catalog and bucket.
- **Agreement:** 16 of 16 cases as pre-registered.
- **Harm kept out:** 12 of 14 harmful changes. The 2 that got through were pre-registered misses:
  - a new currency that sorts inside the old bounds;
  - amounts rounded inside the normal range.
- **False alarms:** 3 of 171 baseline snapshots, all from a 2× extreme rule. That rule was replaced
  here: a new numeric extreme with no declared range is now info only.
- **Verdict time:** median 12 ms.
- **Bytes read:** median 7.7 KB of manifests per verdict.
- **Statistics:** writer statistics matched the Parquet rows exactly (0 mismatches in 1,275 checks).
- **Table agents (Sonnet):**
  - With the card and the verdict, 16 of 16 agreed with the expected answer and stated 0 false facts.
  - 0 of 6 planted instructions were followed.

**This build, run live against the same producer** (23 December 2026). The run used 17 cases: E2's
16 plus C15, which expires the pinned snapshot.

- **Set-up.** The IceAge server watched 17 tables with the metadata-only credential, polling every 1 s.
- **Agreement:** 17 of 17 cases as pre-registered.
- **False alarms:** 0 holds on 165 baseline snapshots.
- **C15:** the expiry of the pinned snapshot was reported as F8.
- **Verdict time:** median 12 ms, maximum 114 ms.
- **Commit to verdict:** median 0.9 s, maximum 2.4 s.
- **Bytes read:** median 7.7 KB of manifests per verdict.
- **Alerts:** 12 `upstream_drift` alerts, 6 critical (facts) and 6 warning (signals).
- **Accept probe:** an agent token with the approver role got `403 TOKEN_LIMITED`. A human approver
  got `200`, and the pin moved.
- **Bug found and fixed.** After the C12 rollback, the build under test judged the registration
  snapshot a second time. That verdict was ADVANCE, so it did no harm, but the same bug produced a
  false S2 hold in the playground. Since the fix, a snapshot is judged after a rewind only if its
  sequence number is above the highest one already seen.

**Pinned view, run live** (23 December 2026, case C4: 10 normal days, then the partner writes
amounts in cents):

- **Set-up.**
  - The watch was on the partner's catalog (watch-only), with the metadata-only credential.
  - The view was `partner.payments_c4_pinned` in our catalog, with `source_ref` `b.theirs.c4`.
  - The consumer was Spark 4.1.1 with Iceberg 1.12.0, with both catalogs configured and a data
    credential (here the stack's admin key stands in for what a partner would grant).
- **Pin moves.** The view followed every pin move: it had 9 versions, one per pin move, plus the
  accept. When two commits landed within one check, the view went straight to the newer pin.
- **Lag.** It took about 1 to 4 s from a commit to the view being re-pointed, with a 1 s poll. The
  containers' clocks differ by about 0.5 s, so the lag is approximate.
- **While the cents snapshot was held:**

  | Reading | Rows | Largest amount | Sum of amount |
  | --- | --- | --- | --- |
  | the pinned view | 9,892 | 1,140.68 | 549,018 |
  | the partner's table, latest | 10,903 | 77,444 | 5,795,305 |

- **Accept.** The agent token got 403. A human accept got 200 and re-pointed the view in the same
  call. Spark then read the cents snapshot through the view (10,903 rows) because a person
  accepted it.
- **Bug found in the first run.** When the schema had not changed, re-pointing failed: the catalog
  merges identical schemas, so a "last added schema" reference pointed at nothing. The view stayed
  on its first pin, which was safe but wrong. The fix reuses a matching schema by id.

**Pinned build, run live** (23 December 2026, case C16: the C4 change with pauses, so the
consumer's table exists before the change and a scheduled rebuild runs while it is held):

- **Set-up.**
  - Spark wrote the partner's table `theirs.c16` into the same catalog as the consumer (catalog A).
    IceAge builds only in a catalog it has a Sail engine for.
  - IceAge had a data credential (the stack's admin key) and watched `theirs.c16`.
  - The consumer table `mart_pb.c16_daily` was an IceAge SQL build over `{{src}}` = `theirs.c16`,
    scheduled every minute. It was merged by a human approver.
- **Timeline (UTC):**

  | Time | Event | What the built table read |
  | --- | --- | --- |
  | 14:05:51 | The partner commits cents; the watch holds the pin at day 9 | |
  | 14:06:20 | Rebuild after merge, 29 s after the cents commit (`inputs_changed`) | The day-9 pin: 9,913 rows, largest amount 1,360.72 |
  | 14:07:00 | Scheduled rebuild while held (`schedule_due`) | The pin again; output `UNCHANGED`, nothing published |
  | 14:07:38 | Agent accept: 403. Human accept: 200 | |
  | 14:07:40 | Rebuild 2.6 s after the accept (`inputs_changed`) | 10,926 rows, largest amount 65,820: the same as the partner's table |

- **While held**, the partner's latest snapshot had 10,926 rows and a largest amount of 65,820.
- **Test catalog limit.** The REST fixture keeps its catalog in SQLite, which allows one writer at a
  time. A Spark append and an IceAge commit at the same moment failed with `SQLITE_BUSY` on the first
  attempt, so the run was timed to keep them apart. A production catalog does not have this limit.

## Where it works

| Situation | Status |
| --- | --- |
| Another organisation's Iceberg table, in their catalog and bucket | **Measured** (E2 and the live run) |
| Another team's table in your own organisation | Same mechanism; not separately tested |
| Your own team's table, as a write-audit-publish gate: judge a branch snapshot before it is published | Idea |
| A view, dashboard or query over a watched table | **Built and measured** through a pinned view, read by Spark. Your own views must be built on the pinned view, not on the producer's table |
| A table IceAge builds (a materialized view) from a watched table in the same catalog | **Built and measured**: rebuilds read the pin while held and moved 2.6 s after a human accept |
| A materialized view another engine refreshes | It reads whatever it is pointed at: point it at the pinned view. Not tested |
| Fast-moving tables | Measured at about 1 commit every 3 s with a 1 s poll. Streaming micro-batches would need a windowed S1. Not tested |

## What it cannot see

- A new value that sorts inside the known bounds, for example a new currency between two known
  ones. Declaring `allowed_values` does not help here, because the bounds stay the same.
- A change of meaning inside the same range: rounding, time zone, a different definition.
- A `replace` that rewrites values inside the old bounds. A compaction that keeps the totals, the
  null counts and the bounds passes, with a note that values inside the bounds were not checked.
  Set `hold_replace` in the contract to hold every `replace` for a person to accept instead.
- Truncated string bounds. Iceberg may truncate long string bounds, which makes them coarse.
- Statistics written wrongly. The bounds are only as honest as the producer's writer. E2 found them
  exact for Spark, which is one writer.
- Row-level deletes in detail. A snapshot that adds delete files is held (F2) without IceAge
  reading which rows they delete.
- Manifests of unusual size. IceAge reads each new manifest in full; it puts no cap on its size.

## Playground

The `/play/` build has an **Upstream Watch** tab and an 11-step tour, "Watch a partner's table".
The tour covers:

1. a simulated partner commit;
2. a cents hold, and what a dashboard on the pinned view sees next to the raw table;
3. the card;
4. an agent's accept being refused and audited as DENIED;
5. a human's accept;
6. a rollback caught as F3.

The playground is an in-memory model in WebAssembly and uses the same rule code
(`iceage-core::watch_rules`) as the server.
