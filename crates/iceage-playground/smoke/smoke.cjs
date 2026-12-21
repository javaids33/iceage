// Smoke test for the built WebAssembly playground, run under Node.
//
//   wasm-bindgen --target nodejs --out-dir crates/iceage-playground/pkg/node <path to .wasm>
//   node crates/iceage-playground/smoke/smoke.cjs crates/iceage-playground/pkg/node
//
// Loads the wasm, seeds the starter scenario, opens a PR, checks that self-approval is refused
// (403), approves as someone else, and merges, all through `handle()`.

const path = require("path");
const assert = require("assert");

const pkgDir = path.resolve(process.argv[2] || path.join(__dirname, "..", "pkg", "node"));
const { IceAgePlayground } = require(path.join(pkgDir, "iceage_playground.js"));

function call(pg, who, method, route, body) {
  const out = JSON.parse(
    pg.handle(method, route, body === undefined ? "" : JSON.stringify(body), JSON.stringify({ subject: who })),
  );
  console.log(`${who.padEnd(18)} ${method.padEnd(4)} ${route} -> ${out.status}`);
  return out;
}

const started = Date.now();
const pg = new IceAgePlayground("starter");
console.log(`seeded starter in ${Date.now() - started} ms`);

// Seed through the API too, as the UI's "seed demo" button does.
let r = call(pg, "data-engineer", "POST", "/api/demo/seed-multibranch", {});
assert.strictEqual(r.status, 200, JSON.stringify(r.body));
assert.strictEqual(r.body.prs.length, 2);

// Open a PR as an approver-capable author so self-approval can be attempted.
r = call(pg, "iceage-release-bot", "POST", "/api/prs", {
  title: "chore(mart.orders_revenue): order days newest first",
  target: "mart.orders_revenue",
  version: "1.0.1",
  inputs: { orders: "raw.orders" },
  code: "SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day DESC",
  gates: [{ check: "not_null", column: "revenue" }, { check: "min_rows", value: 1 }],
});
assert.strictEqual(r.status, 200, JSON.stringify(r.body));
const n = r.body.number;
assert.strictEqual(n, 3);

r = call(pg, "iceage-release-bot", "POST", `/api/prs/${n}/approve`, {});
assert.strictEqual(r.status, 403);
assert.match(r.body.error, /self-approval forbidden/);

r = call(pg, "release-reviewer", "POST", `/api/prs/${n}/approve`, {});
assert.strictEqual(r.status, 200, JSON.stringify(r.body));
assert.strictEqual(r.body.status, "READY");

r = call(pg, "release-reviewer", "POST", `/api/prs/${n}/merge`);
assert.strictEqual(r.status, 200, JSON.stringify(r.body));
assert.strictEqual(r.body.status, "MERGED");

r = call(pg, "visitor", "GET", "/api/audit-events/verify");
assert.strictEqual(r.body.valid, true);

// Acme Corp: every challenge's Show me, in a second, independent instance.
const acmeStarted = Date.now();
const acme = new IceAgePlayground("acme");
console.log(`seeded acme (six weeks of history) in ${Date.now() - acmeStarted} ms`);
r = call(acme, "visitor", "GET", "/api/playground/history");
assert.strictEqual(r.status, 200);
assert.strictEqual(r.body.simulated, true);
assert.ok(r.body.events.length > 60, `history has ${r.body.events.length} events`);
const exportStarted = Date.now();
const exported = acme.exportState();
console.log(`exported acme state: ${exported.length} bytes in ${Date.now() - exportStarted} ms`);
for (const id of ["ltv", "nulls", "self-approve", "rollback", "blast"]) {
  r = call(acme, "visitor", "POST", `/api/playground/challenges/${id}/show-me`);
  assert.strictEqual(r.status, 200, JSON.stringify(r.body));
  assert.strictEqual(r.body.challenge.done, true, id);
}
// The first instance was not touched by the second.
assert.strictEqual(pg.scenario(), "starter");
assert.strictEqual(acme.scenario(), "acme");

// Export forks: the copy diverges without affecting the original.
const fork = IceAgePlayground.fromState(acme.exportState());
r = call(fork, "visitor", "POST", "/api/playground/reset", { scenario: "acme" });
assert.strictEqual(r.status, 200);
assert.strictEqual(JSON.parse(acme.handle("GET", "/api/playground/challenges", "", "")).body.completed, 5);
assert.strictEqual(JSON.parse(fork.handle("GET", "/api/playground/challenges", "", "")).body.completed, 0);

console.log(`smoke OK in ${Date.now() - started} ms`);
