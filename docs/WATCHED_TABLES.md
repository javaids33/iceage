# Watched tables: judging a table you do not own from its Iceberg metadata

Experimental, on branch `explore/fde-staging`. This page keeps two things apart: what was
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

- `watch.accept` is an Approver action.
- It is on the agent-forbidden list, so an agent token gets `403 TOKEN_LIMITED` even when it holds
  the approver role.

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
| F2 | fact | An overwrite or delete removed live rows |
| F3 | fact | The current snapshot is not a descendant of the last one seen (rollback), or the table uuid changed (replaced) |
| F4 | fact | A file holds more key values than its key range can fit, so a duplicate key is certain |
| F5 | fact / info | A value leaves a range or value set you declared in the contract, or a string column's bounds move past everything seen. A new numeric extreme with no declared range is info only |
| F6 | fact | A `replace` (compaction) changed the total row count |
| F7 | blind | A column you read has no bounds in the new files |
| F8 | fact | The pinned snapshot was expired by the producer, so reads at the pin now fail |
| S1 | signal | Rows added fall outside 0.5–1.5× the median append |
| S2 | signal | The median file upper bound of a numeric column falls outside 0.2–5× the baseline (catches unit changes such as dollars to cents) |
| S3 | signal | The null fraction of a column rises by more than 0.2 |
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
| `POST /api/watched-tables/{id}/accept` `{snapshot_id?}` | accept held snapshots, move the pin | Approver, never an agent |
| `POST /api/watched-tables/{id}/status` `{status: watching\|paused}` | pause or resume | Engineer |
| `DELETE /api/watched-tables/{id}` | stop watching | Engineer |
| `GET /api/watched-tables/{id}/card` | the table card an agent reads | any authenticated user |
| `POST /api/catalogs/{id}/watch-only` `{watch_only}` | mark a catalog watch-only: no scheduler, no health checks, no writes | Admin |

The contract names the columns you read, an optional key, optional declared `ranges` and
`allowed_values`, and `warmup_appends`.

```json
{"used_columns": ["payment_id", "amount", "currency"], "key": "payment_id",
 "ranges": {"amount": {"min": 0, "max": 100000}}, "allowed_values": {"currency": ["USD", "EUR"]}}
```

The background loop checks each watch every `ICEAGE_WATCH_INTERVAL_SECS` seconds (default 30).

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

## Where it works

| Situation | Status |
| --- | --- |
| Another organisation's Iceberg table, in their catalog and bucket | **Measured** (E2 and the live run) |
| Another team's table in your own organisation | Same mechanism; not separately tested |
| Your own team's table, as a write-audit-publish gate: judge a branch snapshot before it is published | Idea |
| A view over watched tables | Idea. An Iceberg view has no snapshots, so you watch its base tables. The view is protected only if it reads the pinned snapshots (for example through IceAge input pins) |
| A materialized view: refresh only from base snapshots that passed | Idea |
| Fast-moving tables | Measured at about 1 commit every 3 s with a 1 s poll. Streaming micro-batches would need a windowed S1. Not tested |

## What it cannot see

- A new value that sorts inside the known bounds, for example a new currency between two known
  ones. Declaring `allowed_values` does not help here, because the bounds stay the same.
- A change of meaning inside the same range: rounding, time zone, a different definition.
- Truncated string bounds. Iceberg may truncate long string bounds, which makes them coarse.
- Statistics written wrongly. The bounds are only as honest as the producer's writer. E2 found them
  exact for Spark, which is one writer.

## Playground

The `/play/` build has an **Upstream Watch** tab and a 10-step tour, "Watch a partner's table".
The tour covers:

1. a simulated partner commit;
2. a cents hold;
3. the card;
4. an agent's accept being refused and audited as DENIED;
5. a human's accept;
6. a rollback caught as F3.

The playground is an in-memory model in WebAssembly and uses the same rule code
(`iceage-core::watch_rules`) as the server.
