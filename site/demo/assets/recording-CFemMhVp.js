const e=[{actor:"data-steward",body:"765d732a6cbcee5f",from:"s0",id:"merge-hotfix",kind:"ui",label:"Merge PR #2 (hotfix with nulls)",match:{},method:"POST",path:"/api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c/merge",request_body:{},role:"approver",status:422,to:"s1"},{actor:"",body:"4ea75494ca3db9da",from:"s1",id:"fast-forward-hotfix",kind:"event",label:"Admin calls the fast-forward API for hotfix_bad_nulls",match:{},method:"POST",path:"/api/catalogs/site-a/tables/mart.orders_revenue/branches/hotfix_bad_nulls/fast-forward",request_body:{expected_main_snapshot:"183039448665007068"},role:"",status:409,to:"s2"},{actor:"iceage-release-bot",body:"d4e15084a27591cf",from:"s2",id:"self-approve",kind:"ui",label:"Author approves their own PR #1",match:{},method:"POST",path:"/api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb/approve",request_body:{},role:"approver",status:403,to:"s3"},{actor:"data-steward",body:"5238671b3aaf7d6e",from:"s3",id:"approve",kind:"ui",label:"Reviewer approves PR #1",match:{},method:"POST",path:"/api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb/approve",request_body:{},role:"approver",status:200,to:"s4"},{actor:"data-steward",body:"b925cbbfbf22f95b",from:"s4",id:"merge-v2",kind:"ui",label:"Merge PR #1 (v2.0.0)",match:{},method:"POST",path:"/api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb/merge",request_body:{},role:"approver",status:200,to:"s5"},{actor:"",body:"a53dfae99587c48a",from:"s5",id:"backport-lts",kind:"ui",label:"Refresh the v1-lts channel",match:{},method:"POST",path:"/api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8/backport",request_body:{trigger_kind:"manual"},role:"",status:200,to:"s6"},{actor:"",body:"165c63e1bac8a71b",from:"s6",id:"revert",kind:"ui",label:"Revert mart.orders_revenue to v1 with a reason",match:{hold:!1,snapshot_id:"183039448665007068"},method:"POST",path:"/api/catalogs/site-a/tables/mart.orders_revenue/revert",request_body:{hold:!1,reason:"Roll back v2.0.0: avg_order_value is not signed off by finance yet",snapshot_id:"183039448665007068"},role:"",status:200,to:"s7"},{actor:"",body:"15224b3075ab2cab",from:"s7",id:"legacy-write",kind:"event",label:"A PyIceberg job creates legacy.orders_daily (outside IceAge)",match:{},method:"",path:"",request_body:null,role:"",status:0,to:"s8"},{actor:"legacy-team",body:"3753b132ae95eaf8",from:"s8",id:"open-adoption-pr",kind:"event",label:"Legacy team opens PR #3 to attach code",match:{},method:"POST",path:"/api/prs",request_body:{catalog_id:"site-a",code:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",entrypoint:"query.sql",inputs:{orders:"raw.orders"},kind:"sql",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it",version:"1.0.0"},role:"engineer",status:200,to:"s9"},{actor:"data-steward",body:"d73b5a8c5277fbb9",from:"s9",id:"approve-adoption",kind:"ui",label:"Reviewer approves PR #3",match:{},method:"POST",path:"/api/prs/c8efdaf5-241c-4718-863f-bf81c5daa132/approve",request_body:{},role:"approver",status:200,to:"s10"},{actor:"data-steward",body:"a530eacd01770aac",from:"s10",id:"merge-adoption",kind:"ui",label:"Merge PR #3",match:{},method:"POST",path:"/api/prs/c8efdaf5-241c-4718-863f-bf81c5daa132/merge",request_body:{},role:"approver",status:200,to:"s11"}],a={"02c205b6280b7f64":{columns:["order_id","day","amount","region"],elapsed_ms:33,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},"04718a568788a9ba":{exported_at:"2026-12-21T16:44:08.456533200+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:08.456533200+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.318404500+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:02.318404500+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:08.456533200+00:00
tables:
  site-a/mart.orders_revenue:
    feat_v2_enrichment:
      snapshot-id: 2946470667725867682
      type: branch
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},"07cac60858a1adff":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"legacy.orders_daily",transitive_dependents:[]},"0888811a9ba4e12b":{approvals:["data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:19.187302700+00:00",approver:"data-steward"}],author:"legacy-team",base_snapshots:{"legacy.orders_daily":"1196534159253526980"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"legacy.orders_daily",transitive_dependents:[]},branch_name:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",catalog_id:"site-a",created_at:"2026-12-21T16:44:17.621429600+00:00",description:"",diff_summary:{awaiting_review:[],code_diff:`--- /dev/null
+++ manifest.json
@@ -1,0 +1,11 @@
+{
+  "entrypoint": "query.sql",
+  "gates": [],
+  "inputs": {
+    "orders": "raw.orders"
+  },
+  "kind": "sql",
+  "name": "orders_daily",
+  "target": "legacy.orders_daily",
+  "version": "1.0.0"
+}

--- /dev/null
+++ query.sql
@@ -1,0 +1,1 @@
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:null,mode:"main_snapshot",note:"main has no code attached, so the branch is compared with main's rows as they are."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:0,head_rows:3,sample_added:[],sample_removed:[]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:17.621429600+00:00",git_commit_sha:null,git_ref:null,git_repo_id:null,head_snapshots:{"legacy.orders_daily":"7508402988301724742"},id:"c8efdaf5-241c-4718-863f-bf81c5daa132",merged_at:null,number:3,out_of_date:!1,status:"READY",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it",updated_at:"2026-12-21T16:44:19.187317700+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:17.945087100+00:00",id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",pr_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",started_at:"2026-12-21T16:44:17.872671900+00:00",status:"PASSED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:17.881062700+00:00",id:"baa3e786-bfd3-4aa7-8b66-66a3729cd7ec",log_text:"Verified Ed25519 bundle signature: sha256=5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"1.0.0"},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.872796300+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.881417400+00:00",id:"f441ffb3-e65a-4c22-89f1-4547663d123f",log_text:"Using branch build 'pr_3' (run_id=20ff28a556bf, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",kind:"sql",outputs:[{gate_failures:[],name:"orders_daily",rows:3,sandbox_mode:null,snapshot_id:7508402988301725e3,target:"legacy.orders_daily",warning:null}],pins:{orders:3079398947281288e3,orders_daily:7508402988301725e3},run_id:"20ff28a556bf",timings_ms:{"compute:orders_daily":40,total:210,verify:8,"write:orders_daily":156},version:"1.0.0",warnings:[]},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881381400+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.881573900+00:00",id:"83b6c349-31d3-4db3-9032-4b86e2936fff",log_text:"All manifest quality gates passed",name:"Run Manifest Quality Gates",output_json:{failures:[],outputs:[{gate_failures:[],rows:3,target:"legacy.orders_daily"}],passed:!0},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881555300+00:00",status:"PASSED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:62,exit_code:0,finished_at:"2026-12-21T16:44:17.943941900+00:00",id:"e416b96b-62b7-4112-bf43-8de66ed7c487",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=0)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"legacy.orders_daily":{added_sample:[],left_only_count:0,removed_sample:[],right_only_count:0,symmetric_diff_count:0}},schema_diffs:{"legacy.orders_daily":{added_columns:[],classification:"none",has_any_changes:!1,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881728200+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.944749100+00:00",id:"2e09918d-0658-465c-b24f-711225eb4494",log_text:"All guardrails passed",name:"Evaluate Guardrails & Blast Radius",output_json:{awaiting_review:[],blast_radius:{"legacy.orders_daily":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],root_fqn:"legacy.orders_daily",scheduled_pipelines_impacted:[],transitive_dependents:[]}},guardrails:{branch_age_hours:0,effective_policy:{id:"guardrail-global",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!1,require_approvals:0,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!1,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"global",updated_at:"2026-12-21T16:43:58.758968700+00:00"},max_observed_row_delta_percent:0,passed:!0,policy_scope:"global",violations:[]}},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.944326400+00:00",status:"PASSED",step_index:4}],summary_json:{guardrails_passed:!0,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"pr_3",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},"08be6f411235583e":{catalog_id:"site-a",namespaces:[{assets:[{asset_kind:"mv",branches:["main"],code_kind:"sql",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",current_snapshot_id:"7508402988301724742",fqn:"legacy.orders_daily",health_score:null,hold:!1,name:"orders_daily",namespace:"legacy",snapshot_count:4,total_records:3}],namespace:"legacy"},{assets:[{asset_kind:"mv",branches:["hotfix_bad_nulls","lts_v1","main","release_v1_0"],code_kind:"sql",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",health_score:null,hold:!1,name:"orders_revenue",namespace:"mart",snapshot_count:3,total_records:3},{asset_kind:"view",branches:[],code_kind:null,code_status:"NONE",code_version:null,current_snapshot_id:null,fqn:"mart.orders_revenue_v1_lts",health_score:null,hold:!1,name:"orders_revenue_v1_lts",namespace:"mart",snapshot_count:0,total_records:null}],namespace:"mart"},{assets:[{asset_kind:"table",branches:["main"],code_kind:null,code_status:"UNMANAGED_WRITE",code_version:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",health_score:null,hold:!1,name:"orders",namespace:"raw",snapshot_count:1,total_records:6}],namespace:"raw"}]},"0d226e24f9078463":[{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],"0f8c5f659cc080e8":[{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!1,status:"CHECKS_FAILING",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:02.929553600+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.337339600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:null,number:1,out_of_date:!1,status:"READY",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:08.120806700+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]}],"0f95ef8718079b45":{backports:[],channel:{auto_backport:!0,backing_mode:"compat_view",catalog_id:"site-a",channel_name:"v1-lts",channel_tier:"LTS",consumer_progress_pct:33.3,consumers_dual_reading:1,consumers_migrated:1,consumers_on_lts:1,consumers_total:3,consumers_waived:0,created_at:"2026-12-21T16:44:02.318404500+00:00",days_to_sunset:161,iceberg_ref:"lts_v1",id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",last_published_at:"2026-12-21T16:44:02.318404500+00:00",last_published_snapshot_id:"183039448665007068",logical_asset:"mart.orders_revenue",migration_id:null,overdue:!1,pinned_bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",reads_24h:420,reads_total:420,schema_version:"1.0.0",sunset_at:"2027-06-01T00:00:00Z",sunset_policy:"WARN_ONLY",target_fqn:"mart.orders_revenue_v1_lts",traffic_progress_pct:50,updated_at:"2026-12-21T16:44:02.318404500+00:00"},consumers:[{channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",consumer_kind:"dbt_model",consumer_name:"dbt:finance_close_mart",contact_channel:"#data-platform",first_seen_at:"2026-12-21T16:44:02.328048900+00:00",id:"3dd73260-c744-442b-943c-e61b8cc34646",last_seen_at:"2026-12-21T16:44:02.328048900+00:00",metadata_json:{seeded:!0},migrated_at:"2026-12-21T16:44:02.328048900+00:00",migration_status:"MIGRATED",owner:"data-eng",read_count_24h:210,read_count_total:210},{channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",consumer_kind:"bi_dashboard",consumer_name:"looker:cfo_daily_revenue",contact_channel:"#finance-bi",first_seen_at:"2026-12-21T16:44:02.327454100+00:00",id:"068a31fc-768d-42af-9385-4933070488de",last_seen_at:"2026-12-21T16:44:02.327454100+00:00",metadata_json:{seeded:!0},migrated_at:null,migration_status:"ON_LTS",owner:"finance-bi",read_count_24h:142,read_count_total:142},{channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",consumer_kind:"bi_dashboard",consumer_name:"tableau:regional_ops",contact_channel:"#ops-data",first_seen_at:"2026-12-21T16:44:02.327770500+00:00",id:"480cbaec-3245-4093-845b-0b0ccc7bd1ea",last_seen_at:"2026-12-21T16:44:02.327770500+00:00",metadata_json:{seeded:!0},migrated_at:null,migration_status:"DUAL_READING",owner:"ops-analytics",read_count_24h:68,read_count_total:68}]},"10bc9631c3d1e0ae":{columns:["day","orders","revenue"],elapsed_ms:84,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"12a0e2c1f9c2f09c":{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!1,status:"CHECKS_FAILING",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:11.774802+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:03.246964100+00:00",id:"e9dabb04-316d-4334-af67-69c1659b57a5",log_text:"Verified Ed25519 bundle signature: sha256=7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"1.0.1-hotfix-bad"},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.238683700+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:03.247220400+00:00",id:"94f2e639-6917-45de-9884-559799013d4d",log_text:"Using branch build 'hotfix_bad_nulls' (run_id=1ec97d026429, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",kind:"sql",outputs:[{gate_failures:["not_null(revenue)"],name:"orders_revenue",rows:3,sandbox_mode:null,snapshot_id:0x3a1f24c93b6e4200,target:"mart.orders_revenue",warning:null}],pins:{orders:3079398947281288e3,orders_revenue:0x3a1f24c93b6e4200},run_id:"1ec97d026429",timings_ms:{"compute:orders_revenue":21,total:261,verify:7,"write:orders_revenue":187},version:"1.0.1-hotfix-bad",warnings:[]},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247181700+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:1,finished_at:"2026-12-21T16:44:03.247455200+00:00",id:"cb5260c5-695d-419a-9172-94ce6a79efc6",log_text:'Quality gate failed: ["mart.orders_revenue: not_null(revenue)"]',name:"Run Manifest Quality Gates",output_json:{error:'Quality gate failed: ["mart.orders_revenue: not_null(revenue)"]'},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247430800+00:00",status:"FAILED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:87,exit_code:0,finished_at:"2026-12-21T16:44:03.334663100+00:00",id:"e129103d-8a5b-40ab-a0f4-074f8f2c3c97",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=6)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"mart.orders_revenue":{added_sample:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],left_only_count:3,removed_sample:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}],right_only_count:3,symmetric_diff_count:6}},schema_diffs:{"mart.orders_revenue":{added_columns:[],classification:"none",has_any_changes:!1,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247651800+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:1,finished_at:"2026-12-21T16:44:03.335929300+00:00",id:"f585a83b-5b09-4d38-b4d8-d6c23e5d18b0",log_text:"Blocked by guardrails: quality gates failed: not_null(revenue)",name:"Evaluate Guardrails & Blast Radius",output_json:{error:"Blocked by guardrails: quality gates failed: not_null(revenue)"},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.335575300+00:00",status:"FAILED",step_index:4}],summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},"12f66970c9a09066":[{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!1,status:"CHECKS_FAILING",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:02.929553600+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:["release-reviewer"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.337339600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:null,number:1,out_of_date:!1,status:"READY",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:02.918679800+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]}],"1488aed8e183a1bc":[{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],"15224b3075ab2cab":{pyiceberg:"3 appends to legacy.orders_daily"},"165c63e1bac8a71b":{elapsed_ms:79,fqn:"mart.orders_revenue",hold:!1,ok:!0,reverted_to_snapshot_id:"183039448665007068"},"18ff801399a52c38":{active_catalog:"site-a",auth_mode:"dev_header",catalogs_count:2,db_backend:"sqlite",db_ha_ready:!1,dev_mode:!0,last_tick_at:null,overall_health_score:null,runtimes:{bash:!0,docker_sandbox:!0,node:!0,python:!0,sql:!0,wasm:!0},sail_reachable:!0,scheduler_fencing_token:1,scheduler_holder_id:"iceage-6681744e",scheduler_leader:!0,scheduler_paused:!1,status:"ok",unread_alerts:1,version:"0.1.0"},"1d22cb38a8facea5":{columns:["day","orders","revenue"],elapsed_ms:32,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"1ec7e58626706932":{columns:["day","orders","revenue"],elapsed_ms:94,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"1fa99e5ecc3fbae7":{exported_at:"2026-12-21T16:44:19.585268700+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:19.585268700+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '2946470667725867682'
  last_published_at: 2026-12-21T16:44:10.519961100+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:10.519961100+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:19.585268700+00:00
tables:
  site-a/legacy.orders_daily:
    main:
      snapshot-id: 1196534159253526980
      type: branch
    pr_3:
      snapshot-id: 7508402988301724742
      type: branch
  site-a/mart.orders_revenue:
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},"2178c2ea02e02e5f":{catalog_id:"site-a",namespaces:[{assets:[{asset_kind:"table",branches:["main","pr_3"],code_kind:null,code_status:"UNMANAGED_WRITE",code_version:null,current_snapshot_id:"1196534159253526980",fqn:"legacy.orders_daily",health_score:null,hold:!1,name:"orders_daily",namespace:"legacy",snapshot_count:4,total_records:3}],namespace:"legacy"},{assets:[{asset_kind:"mv",branches:["hotfix_bad_nulls","lts_v1","main","release_v1_0"],code_kind:"sql",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",health_score:null,hold:!1,name:"orders_revenue",namespace:"mart",snapshot_count:3,total_records:3},{asset_kind:"view",branches:[],code_kind:null,code_status:"NONE",code_version:null,current_snapshot_id:null,fqn:"mart.orders_revenue_v1_lts",health_score:null,hold:!1,name:"orders_revenue_v1_lts",namespace:"mart",snapshot_count:0,total_records:null}],namespace:"mart"},{assets:[{asset_kind:"table",branches:["main"],code_kind:null,code_status:"UNMANAGED_WRITE",code_version:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",health_score:null,hold:!1,name:"orders",namespace:"raw",snapshot_count:1,total_records:6}],namespace:"raw"}]},"27965f99a494a749":{exported_at:"2026-12-21T16:44:21.157175300+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:21.157175300+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '2946470667725867682'
  last_published_at: 2026-12-21T16:44:10.519961100+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:10.519961100+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:21.157175300+00:00
tables:
  site-a/legacy.orders_daily:
    main:
      snapshot-id: 7508402988301724742
      type: branch
  site-a/mart.orders_revenue:
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/legacy.orders_daily.json":`{
  "entrypoint": "query.sql",
  "gates": [],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_daily",
  "target": "legacy.orders_daily",
  "version": "1.0.0"
}`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:2,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},"2c3a5f08bd207ddf":{exported_at:"2026-12-21T16:44:11.870886700+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:11.870886700+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '2946470667725867682'
  last_published_at: 2026-12-21T16:44:10.519961100+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:10.519961100+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:11.870886700+00:00
tables:
  site-a/mart.orders_revenue:
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},"2e41b448cb7d0c98":{assets:[],critical_count:0,healthy_count:0,overall_score:100,total_assets:0,warning_count:0},"2ec7e52fa23a4356":{catalog_id:"site-b",namespaces:[]},"346ef17021145190":{exported_at:"2026-12-21T16:44:05.184324600+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:05.184324600+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.318404500+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:02.318404500+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:05.184324600+00:00
tables:
  site-a/mart.orders_revenue:
    feat_v2_enrichment:
      snapshot-id: 2946470667725867682
      type: branch
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},"347bfe4177f74430":{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"2.0.0",max_ref_age_ms:null,name:"feat_v2_enrichment",ref_type:"branch",role:"candidate",row_count:3,schema_id:1,snapshot_id:"2946470667725867682"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:19,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{feat_v2_enrichment:{"snapshot-id":0x28e3f77612e88a00,type:"branch"},hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"feat_v2_enrichment",snapshot_id:"2946470667725867682",type:"branch"},{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{feat_v2_enrichment:"branch"},refs:["feat_v2_enrichment"],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},"3578ec5d27b77a65":{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:21,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{},refs:[],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},"3689f577fce61c47":{code:"NOT_FOUND",error:'Health record for "mart.orders_revenue" not found'},"3753b132ae95eaf8":{approvals:[],approvals_detail:[],author:"legacy-team",base_snapshots:{"legacy.orders_daily":"1196534159253526980"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"legacy.orders_daily",transitive_dependents:[]},branch_name:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",catalog_id:"site-a",created_at:"2026-12-21T16:44:17.621429600+00:00",description:"",diff_summary:{awaiting_review:[],code_diff:`--- /dev/null
+++ manifest.json
@@ -1,0 +1,11 @@
+{
+  "entrypoint": "query.sql",
+  "gates": [],
+  "inputs": {
+    "orders": "raw.orders"
+  },
+  "kind": "sql",
+  "name": "orders_daily",
+  "target": "legacy.orders_daily",
+  "version": "1.0.0"
+}

--- /dev/null
+++ query.sql
@@ -1,0 +1,1 @@
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:null,mode:"main_snapshot",note:"main has no code attached, so the branch is compared with main's rows as they are."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:0,head_rows:3,sample_added:[],sample_removed:[]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:17.621429600+00:00",git_commit_sha:null,git_ref:null,git_repo_id:null,head_snapshots:{"legacy.orders_daily":"7508402988301724742"},id:"c8efdaf5-241c-4718-863f-bf81c5daa132",merged_at:null,number:3,out_of_date:!1,status:"READY",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it",updated_at:"2026-12-21T16:44:17.621429600+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:17.945087100+00:00",id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",pr_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",started_at:"2026-12-21T16:44:17.872671900+00:00",status:"PASSED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:17.881062700+00:00",id:"baa3e786-bfd3-4aa7-8b66-66a3729cd7ec",log_text:"Verified Ed25519 bundle signature: sha256=5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"1.0.0"},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.872796300+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.881417400+00:00",id:"f441ffb3-e65a-4c22-89f1-4547663d123f",log_text:"Using branch build 'pr_3' (run_id=20ff28a556bf, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",kind:"sql",outputs:[{gate_failures:[],name:"orders_daily",rows:3,sandbox_mode:null,snapshot_id:7508402988301725e3,target:"legacy.orders_daily",warning:null}],pins:{orders:3079398947281288e3,orders_daily:7508402988301725e3},run_id:"20ff28a556bf",timings_ms:{"compute:orders_daily":40,total:210,verify:8,"write:orders_daily":156},version:"1.0.0",warnings:[]},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881381400+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.881573900+00:00",id:"83b6c349-31d3-4db3-9032-4b86e2936fff",log_text:"All manifest quality gates passed",name:"Run Manifest Quality Gates",output_json:{failures:[],outputs:[{gate_failures:[],rows:3,target:"legacy.orders_daily"}],passed:!0},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881555300+00:00",status:"PASSED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:62,exit_code:0,finished_at:"2026-12-21T16:44:17.943941900+00:00",id:"e416b96b-62b7-4112-bf43-8de66ed7c487",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=0)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"legacy.orders_daily":{added_sample:[],left_only_count:0,removed_sample:[],right_only_count:0,symmetric_diff_count:0}},schema_diffs:{"legacy.orders_daily":{added_columns:[],classification:"none",has_any_changes:!1,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881728200+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.944749100+00:00",id:"2e09918d-0658-465c-b24f-711225eb4494",log_text:"All guardrails passed",name:"Evaluate Guardrails & Blast Radius",output_json:{awaiting_review:[],blast_radius:{"legacy.orders_daily":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],root_fqn:"legacy.orders_daily",scheduled_pipelines_impacted:[],transitive_dependents:[]}},guardrails:{branch_age_hours:0,effective_policy:{id:"guardrail-global",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!1,require_approvals:0,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!1,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"global",updated_at:"2026-12-21T16:43:58.758968700+00:00"},max_observed_row_delta_percent:0,passed:!0,policy_scope:"global",violations:[]}},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.944326400+00:00",status:"PASSED",step_index:4}],summary_json:{guardrails_passed:!0,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"pr_3",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},"37919f07852e7fe0":{broken_event_id:null,checked_events:10,error:null,head_hash:"d21715a4e4e0a2dcf7532850f5c16b6a8bef4416139f2ee7c59b451e1dd46b46",total_events:10,valid:!0},"3831546506d82204":{affected_catalogs:["site-a"],affected_schemas:["legacy","mart"],affected_views:[],direct_dependents:["legacy.orders_daily","mart.orders_revenue"],held_tables:[],scheduled_pipelines_impacted:["mart.orders_revenue"],target:"raw.orders",transitive_dependents:[{catalog_id:"site-a",depth:1,fqn:"legacy.orders_daily"},{catalog_id:"site-a",depth:1,fqn:"mart.orders_revenue"}]},"3831fdaf9e9fb840":{broken_event_id:null,checked_events:5,error:null,head_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",total_events:5,valid:!0},"39605ae7ade342e2":{columns:["day","orders","revenue"],elapsed_ms:42,row_count:3,rows:[{day:"2026-12-20",orders:2,revenue:1e3},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-18",orders:2,revenue:400}]},"3b990095fb7a5f42":{columns:["day","orders","revenue"],elapsed_ms:73,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"3bc09e4930244fd0":{columns:["day","orders","revenue"],elapsed_ms:65,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"3c07d751596f3b28":[{approvals:["data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:19.187302700+00:00",approver:"data-steward"}],author:"legacy-team",base_snapshots:{"legacy.orders_daily":"1196534159253526980"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"legacy.orders_daily",transitive_dependents:[]},branch_name:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",catalog_id:"site-a",created_at:"2026-12-21T16:44:17.621429600+00:00",description:"",diff_summary:{awaiting_review:[],code_diff:`--- /dev/null
+++ manifest.json
@@ -1,0 +1,11 @@
+{
+  "entrypoint": "query.sql",
+  "gates": [],
+  "inputs": {
+    "orders": "raw.orders"
+  },
+  "kind": "sql",
+  "name": "orders_daily",
+  "target": "legacy.orders_daily",
+  "version": "1.0.0"
+}

--- /dev/null
+++ query.sql
@@ -1,0 +1,1 @@
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:null,mode:"main_snapshot",note:"main has no code attached, so the branch is compared with main's rows as they are."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:0,head_rows:3,sample_added:[],sample_removed:[]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:17.621429600+00:00",git_commit_sha:null,git_ref:null,git_repo_id:null,head_snapshots:{"legacy.orders_daily":"7508402988301724742"},id:"c8efdaf5-241c-4718-863f-bf81c5daa132",merged_at:null,number:3,out_of_date:!1,status:"READY",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it",updated_at:"2026-12-21T16:44:19.187317700+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:17.945087100+00:00",id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",pr_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",started_at:"2026-12-21T16:44:17.872671900+00:00",status:"PASSED",summary_json:{guardrails_passed:!0,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"pr_3",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!1,status:"CHECKS_FAILING",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:11.774802+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:"2026-12-21T16:44:09.267114200+00:00",number:1,out_of_date:!1,status:"MERGED",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:09.267114200+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]}],"3c64f064320a2182":{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:17,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{},refs:[],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},"3e10168e468e8201":{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"2.0.0",max_ref_age_ms:null,name:"feat_v2_enrichment",ref_type:"branch",role:"candidate",row_count:3,schema_id:1,snapshot_id:"2946470667725867682"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:15,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{feat_v2_enrichment:{"snapshot-id":0x28e3f77612e88a00,type:"branch"},hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"feat_v2_enrichment",snapshot_id:"2946470667725867682",type:"branch"},{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{feat_v2_enrichment:"branch"},refs:["feat_v2_enrichment"],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},"3f1f44284ea64624":{active_catalog:"site-a",auth_mode:"dev_header",catalogs_count:2,db_backend:"sqlite",db_ha_ready:!1,dev_mode:!0,last_tick_at:null,overall_health_score:null,runtimes:{bash:!0,docker_sandbox:!0,node:!0,python:!0,sql:!0,wasm:!0},sail_reachable:!0,scheduler_fencing_token:1,scheduler_holder_id:"iceage-6681744e",scheduler_leader:!0,scheduler_paused:!1,status:"ok",unread_alerts:0,version:"0.1.0"},"40098c5a9b3fad0b":{broken_event_id:null,checked_events:9,error:null,head_hash:"cce627144b9ea6b7f280f5b45e693cb653f303af266e6ab2d468ca9841896da0",total_events:9,valid:!0},"4053dd1f0814a86d":[{id:"guardrail-global",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!1,require_approvals:0,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!1,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"global",updated_at:"2026-12-21T16:43:58.758968700+00:00"},{id:"e711680e-00a0-4959-9948-fceac3076dcf",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!0,require_approvals:1,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!0,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"table:mart.orders_revenue",updated_at:"2026-12-21T16:44:00.831669200+00:00"}],"40950cfc06431f2d":{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "2.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"2.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:1,snapshot_id:"2946470667725867682"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:02.542+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"2946470667725867682",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue","avg_order_value"],elapsed_ms:28,row_count:3,rows:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28e3f77612e88a00,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"2946470667725867682",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"},{id:4,name:"avg_order_value",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",release_v1_0:"tag"},refs:["lts_v1","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{main:"branch"},refs:["main"],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},"48efeed17487433d":{auth_method:"dev_header",permissions:{admin:!1,approve_or_merge:!0,read:!0,write_data:!0},role:"approver",subject:"data-steward",token_id:null},"4917e685db4476dc":[{config_json:{allow_http:!0,bucket_name:"othersite",endpoint:"http://127.0.0.1:19000",path_style:!0,region:"us-east-1"},created_at:"2026-12-21T16:43:58.758968700+00:00",credentials_json:{access_key_id:"admin",secret_access_key:"[redacted]"},id:"route-othersite",name:"minio-othersite",prefix:"s3://othersite/",provider:"minio",scheme:"s3"},{config_json:{allow_http:!0,bucket_name:"warehouse",endpoint:"http://127.0.0.1:19000",path_style:!0,region:"us-east-1"},created_at:"2026-12-21T16:43:58.758968700+00:00",credentials_json:{access_key_id:"admin",secret_access_key:"[redacted]"},id:"route-warehouse",name:"minio-warehouse",prefix:"s3://warehouse/",provider:"minio",scheme:"s3"},{config_json:{allow_http:!0,bucket_name:"jobs",endpoint:"http://127.0.0.1:19000",path_style:!0,region:"us-east-1"},created_at:"2026-12-21T16:43:58.758968700+00:00",credentials_json:{access_key_id:"admin",secret_access_key:"[redacted]"},id:"route-jobs",name:"minio-jobs",prefix:"s3://jobs/",provider:"minio",scheme:"s3"}],"4b7e7aa09d35e806":{catalog_id:"site-a",namespaces:[{assets:[{asset_kind:"mv",branches:["hotfix_bad_nulls","lts_v1","main","release_v1_0"],code_kind:"sql",code_status:"SIGNED_VERIFIED",code_version:"2.0.0",current_snapshot_id:"2946470667725867682",fqn:"mart.orders_revenue",health_score:null,hold:!1,name:"orders_revenue",namespace:"mart",snapshot_count:3,total_records:3},{asset_kind:"view",branches:[],code_kind:null,code_status:"NONE",code_version:null,current_snapshot_id:null,fqn:"mart.orders_revenue_v1_lts",health_score:null,hold:!1,name:"orders_revenue_v1_lts",namespace:"mart",snapshot_count:0,total_records:null}],namespace:"mart"},{assets:[{asset_kind:"table",branches:["main"],code_kind:null,code_status:"UNMANAGED_WRITE",code_version:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",health_score:null,hold:!1,name:"orders",namespace:"raw",snapshot_count:1,total_records:6}],namespace:"raw"}]},"4bfe32d4748c0713":{auth_method:"dev_default",permissions:{admin:!0,approve_or_merge:!0,read:!0,write_data:!0},role:"admin",subject:"local-dev",token_id:null},"4c64f8551cda0d3b":{columns:["day","orders","revenue"],elapsed_ms:59,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"4c85aa80f99bb6a6":[{action:"pr.approve",actor:"iceage-release-bot",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"FORBIDDEN",reason:"Forbidden: self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR (require_independent_approver is enabled)"},event_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",id:"d3e8189a-9c6a-4ab3-8e1f-2c0cba98c959",outcome:"DENIED",prev_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:403,ts:"2026-12-21T16:44:06.976502200+00:00"},{action:"branch.fast_forward",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:null,details_json:{code:"CONFLICT",reason:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},event_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",id:"c4fe9259-e286-4bdb-8abd-e67b4f44cf67",outcome:"DENIED",prev_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",resource_id:"mart.orders_revenue@hotfix_bad_nulls",resource_label:null,resource_type:"branch",status_code:409,ts:"2026-12-21T16:44:05.884842400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],"4d26aeec217347b1":{columns:["order_id","day","amount","region"],elapsed_ms:36,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},"4ea5407747a8ba66":{columns:["day","orders","revenue"],elapsed_ms:35,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"4ea75494ca3db9da":{code:"CONFLICT",error:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},"4f53cda18c2baa0c":[],"4fe8238a0dad352e":{columns:["day","orders","revenue"],elapsed_ms:38,row_count:3,rows:[{day:"2026-12-20",orders:2,revenue:1e3},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-18",orders:2,revenue:400}]},"50207d71db3e5875":{auth_method:"dev_header",permissions:{admin:!1,approve_or_merge:!1,read:!0,write_data:!0},role:"engineer",subject:"legacy-team",token_id:null},"50c74b20dfb01081":[{action:"pr.approve",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{approver:"data-steward",pr_number:3,status:"READY"},event_hash:"d21715a4e4e0a2dcf7532850f5c16b6a8bef4416139f2ee7c59b451e1dd46b46",id:"13b1dee4-4f59-4952-8713-f96b2690143a",outcome:"SUCCESS",prev_hash:"cce627144b9ea6b7f280f5b45e693cb653f303af266e6ab2d468ca9841896da0",resource_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",resource_label:"PR #3",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:19.188015400+00:00"},{action:"pr.open",actor:"legacy-team",actor_role:"engineer",auth_method:"dev_header",catalog_id:"site-a",details_json:{author:"legacy-team",pr_number:3,status:"READY",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it"},event_hash:"cce627144b9ea6b7f280f5b45e693cb653f303af266e6ab2d468ca9841896da0",id:"e4f36bb6-8d3a-42e0-a63b-68c4881138b0",outcome:"SUCCESS",prev_hash:"10639fc1491da3014b70ab5d45992b5c47985c8ec795a4b824aefc51b3772293",resource_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",resource_label:"PR #3",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:17.951988100+00:00"},{action:"table.revert",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{hold:!1,reason:"Roll back v2.0.0: avg_order_value is not signed off by finance yet",reverted_to_snapshot_id:"183039448665007068",run_id:null},event_hash:"10639fc1491da3014b70ab5d45992b5c47985c8ec795a4b824aefc51b3772293",id:"f209951f-118d-4545-834e-b928e1b2910e",outcome:"SUCCESS",prev_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",resource_id:"mart.orders_revenue",resource_label:null,resource_type:"table",status_code:200,ts:"2026-12-21T16:44:11.513800800+00:00"},{action:"channel.backport",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{backport_id:"2f691758-a3ce-4b43-926d-a77d09d08347",status:"SUCCEEDED"},event_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",id:"67729ff1-442b-4916-a799-aa11e46a1742",outcome:"SUCCESS",prev_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",resource_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",resource_label:"channel mart.orders_revenue v1-lts",resource_type:"release_channel",status_code:200,ts:"2026-12-21T16:44:10.520412400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{branch:"feat_v2_enrichment",pr_number:1},event_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",id:"a7cb0b8c-bdda-4109-b66b-71490f60235c",outcome:"SUCCESS",prev_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:09.267700200+00:00"},{action:"pr.approve",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{approver:"data-steward",pr_number:1,status:"READY"},event_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",id:"2c8cbea5-7692-4dc3-bacb-f1ecdec4ac89",outcome:"SUCCESS",prev_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:08.121700200+00:00"},{action:"pr.approve",actor:"iceage-release-bot",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"FORBIDDEN",reason:"Forbidden: self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR (require_independent_approver is enabled)"},event_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",id:"d3e8189a-9c6a-4ab3-8e1f-2c0cba98c959",outcome:"DENIED",prev_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:403,ts:"2026-12-21T16:44:06.976502200+00:00"},{action:"branch.fast_forward",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:null,details_json:{code:"CONFLICT",reason:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},event_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",id:"c4fe9259-e286-4bdb-8abd-e67b4f44cf67",outcome:"DENIED",prev_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",resource_id:"mart.orders_revenue@hotfix_bad_nulls",resource_label:null,resource_type:"branch",status_code:409,ts:"2026-12-21T16:44:05.884842400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],"5238671b3aaf7d6e":{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.337339600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:null,number:1,out_of_date:!1,status:"READY",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:08.120806700+00:00"},"56d97805da39c162":{code:"NOT_FOUND",error:'Health record for "legacy.orders_daily" not found'},"5711d47d0f2bef55":{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"2.0.0",max_ref_age_ms:null,name:"feat_v2_enrichment",ref_type:"branch",role:"candidate",row_count:3,schema_id:1,snapshot_id:"2946470667725867682"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:17,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{feat_v2_enrichment:{"snapshot-id":0x28e3f77612e88a00,type:"branch"},hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"feat_v2_enrichment",snapshot_id:"2946470667725867682",type:"branch"},{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{feat_v2_enrichment:"branch"},refs:["feat_v2_enrichment"],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},"5bab59f75b1b52c0":{columns:["day","orders","revenue"],elapsed_ms:37,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"5fb041684aa0d339":[{asset_fqn:"mart.orders_revenue",catalog_id:"site-a",category:"migration",created_at:"2026-12-21T16:44:11.513378500+00:00",details:{hold_applied:!1,reverted_targets:{"mart.orders_revenue":0x28a4968a58fa3e0},run_id:null},id:"32d7c8c3-a6f6-477a-af51-a611d04fc3bc",message:"Rolled back mart.orders_revenue to snapshot 183039448665007068",resolved_at:null,severity:"warning",status:"OPEN",title:"Reverted mart.orders_revenue"}],"5fe1e36ebf51c561":{broken_event_id:null,checked_events:2,error:null,head_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",total_events:2,valid:!0},"6056d93e1d225c00":{columns:["day","orders","revenue"],elapsed_ms:42,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"629af9d6ec0534c8":[{auth_type:"none",created_at:"2026-12-21T16:43:58.758968700+00:00",id:"site-a",is_default:!0,name:"site-a (MinIO warehouse + LakeSail)",sail_remote:"sc://127.0.0.1:15051",storage_route_id:"route-warehouse",uri:"http://127.0.0.1:18181",warehouse:"s3://warehouse/"},{auth_type:"none",created_at:"2026-12-21T16:43:58.758968700+00:00",id:"site-b",is_default:!1,name:"site-b (MinIO othersite)",sail_remote:null,storage_route_id:"route-othersite",uri:"http://127.0.0.1:18182",warehouse:"s3://othersite/"}],"64202db2c9567b34":{edges:[{alias:"orders",edge_type:"input",from:"raw.orders",to:"mart.orders_revenue"}],nodes:[{catalog_id:"site-a",fqn:"legacy.orders_daily",health_score:null,hold:!1,id:"legacy.orders_daily",name:"orders_daily",namespace:"legacy",node_type:"Table"},{catalog_id:"site-a",code_status:"SIGNED_VERIFIED",fqn:"mart.orders_revenue",health_score:null,hold:!1,id:"mart.orders_revenue",name:"orders_revenue",namespace:"mart",node_type:"MaterializedView"},{catalog_id:"site-a",fqn:"mart.orders_revenue_v1_lts",health_score:null,hold:!1,id:"mart.orders_revenue_v1_lts",name:"orders_revenue_v1_lts",namespace:"mart",node_type:"View"},{catalog_id:"site-a",fqn:"raw.orders",health_score:null,hold:!1,id:"raw.orders",name:"orders",namespace:"raw",node_type:"Table"}]},"6539415fdfb5b3e9":{exported_at:"2026-12-21T16:44:16.806666900+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:16.806666900+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '2946470667725867682'
  last_published_at: 2026-12-21T16:44:10.519961100+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:10.519961100+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:16.806666900+00:00
tables:
  site-a/legacy.orders_daily:
    main:
      snapshot-id: 1196534159253526980
      type: branch
  site-a/mart.orders_revenue:
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},"66066da6b5213d90":{columns:["day","orders","revenue","avg_order_value"],elapsed_ms:52,row_count:3,rows:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}]},"6748934d183f8868":{exported_at:"2026-12-21T16:44:07.371261500+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:07.371261500+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.318404500+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:02.318404500+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:07.371261500+00:00
tables:
  site-a/mart.orders_revenue:
    feat_v2_enrichment:
      snapshot-id: 2946470667725867682
      type: branch
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},"6a566f2bbf9ea423":{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.337339600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:null,number:1,out_of_date:!1,status:"READY",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:08.120806700+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:02.784555800+00:00",id:"46f5c1b0-dd6d-4d9a-b354-dabef5e2c51b",log_text:"Verified Ed25519 bundle signature: sha256=95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"2.0.0"},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.776258100+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.795690300+00:00",id:"94ba6697-8a28-4ad9-9e92-655799a252de",log_text:"Using branch build 'feat_v2_enrichment' (run_id=86f4d0e61560, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",kind:"sql",outputs:[{gate_failures:[],name:"orders_revenue",rows:3,sandbox_mode:null,snapshot_id:0x28e3f77612e88a00,target:"mart.orders_revenue",warning:null}],pins:{orders:3079398947281288e3,orders_revenue:0x28e3f77612e88a00},run_id:"86f4d0e61560",timings_ms:{"compute:orders_revenue":26,total:347,verify:8,"write:orders_revenue":258},version:"2.0.0",warnings:[]},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.795620900+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.795956500+00:00",id:"5929309c-1e11-4e28-a7f8-dc59fccc8f5e",log_text:"All manifest quality gates passed",name:"Run Manifest Quality Gates",output_json:{failures:[],outputs:[{gate_failures:[],rows:3,target:"mart.orders_revenue"}],passed:!0},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.795919300+00:00",status:"PASSED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:109,exit_code:0,finished_at:"2026-12-21T16:44:02.905797200+00:00",id:"3e9f0daa-2d93-448d-afdf-8eb3695b6d21",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=6)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"mart.orders_revenue":{added_sample:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],left_only_count:3,removed_sample:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}],right_only_count:3,symmetric_diff_count:6}},schema_diffs:{"mart.orders_revenue":{added_columns:[{data_type:"double",name:"avg_order_value",required:!1}],classification:"additive_nullable",has_any_changes:!0,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.796197400+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.906796100+00:00",id:"2280a624-b1aa-4267-bab2-44ea4936a6d3",log_text:"Guardrails passed; awaiting review: schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval; PR has 0 distinct approval(s), requires at least 1",name:"Evaluate Guardrails & Blast Radius",output_json:{awaiting_review:["schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval","PR has 0 distinct approval(s), requires at least 1"],blast_radius:{"mart.orders_revenue":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],root_fqn:"mart.orders_revenue",scheduled_pipelines_impacted:[],transitive_dependents:[]}},guardrails:{branch_age_hours:0,effective_policy:{id:"e711680e-00a0-4959-9948-fceac3076dcf",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!0,require_approvals:1,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!0,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"table:mart.orders_revenue",updated_at:"2026-12-21T16:44:00.831669200+00:00"},max_observed_row_delta_percent:0,passed:!1,policy_scope:"table:mart.orders_revenue",violations:[{message:"schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval",rule:"schema_change_policy",target:"mart.orders_revenue"},{message:"PR has 0 distinct approval(s), requires at least 1",rule:"require_approvals"}]}},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.906287600+00:00",status:"PASSED",step_index:4}],summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},"6b8ed707a785d60b":{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:20,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{},refs:[],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},"6cc9205bdad1c702":{catalog_id:"site-a",namespaces:[{assets:[{asset_kind:"mv",branches:["feat_v2_enrichment","hotfix_bad_nulls","lts_v1","main","release_v1_0"],code_kind:"sql",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",health_score:null,hold:!1,name:"orders_revenue",namespace:"mart",snapshot_count:3,total_records:3},{asset_kind:"view",branches:[],code_kind:null,code_status:"NONE",code_version:null,current_snapshot_id:null,fqn:"mart.orders_revenue_v1_lts",health_score:null,hold:!1,name:"orders_revenue_v1_lts",namespace:"mart",snapshot_count:0,total_records:null}],namespace:"mart"},{assets:[{asset_kind:"table",branches:["main"],code_kind:null,code_status:"UNMANAGED_WRITE",code_version:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",health_score:null,hold:!1,name:"orders",namespace:"raw",snapshot_count:1,total_records:6}],namespace:"raw"}]},"6ce064b9b6ab723c":{broken_event_id:null,checked_events:11,error:null,head_hash:"4fb88481a3027c777b192de321a1579da69390e1cdb0a804cacbbbabb4fbe934",total_events:11,valid:!0},"6d1698914cc2372d":[{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{branch:"feat_v2_enrichment",pr_number:1},event_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",id:"a7cb0b8c-bdda-4109-b66b-71490f60235c",outcome:"SUCCESS",prev_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:09.267700200+00:00"},{action:"pr.approve",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{approver:"data-steward",pr_number:1,status:"READY"},event_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",id:"2c8cbea5-7692-4dc3-bacb-f1ecdec4ac89",outcome:"SUCCESS",prev_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:08.121700200+00:00"},{action:"pr.approve",actor:"iceage-release-bot",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"FORBIDDEN",reason:"Forbidden: self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR (require_independent_approver is enabled)"},event_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",id:"d3e8189a-9c6a-4ab3-8e1f-2c0cba98c959",outcome:"DENIED",prev_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:403,ts:"2026-12-21T16:44:06.976502200+00:00"},{action:"branch.fast_forward",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:null,details_json:{code:"CONFLICT",reason:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},event_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",id:"c4fe9259-e286-4bdb-8abd-e67b4f44cf67",outcome:"DENIED",prev_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",resource_id:"mart.orders_revenue@hotfix_bad_nulls",resource_label:null,resource_type:"branch",status_code:409,ts:"2026-12-21T16:44:05.884842400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],"6f36e673e61fbe48":[{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!1,status:"CHECKS_FAILING",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:11.774802+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:"2026-12-21T16:44:09.267114200+00:00",number:1,out_of_date:!1,status:"MERGED",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:09.267114200+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]}],"6f929ea878d90d69":{columns:["order_id","day","amount","region"],elapsed_ms:35,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},"7003159c0bd2d52a":{backports:[{error:null,finished_at:"2026-12-21T16:44:10.519961100+00:00",id:"2f691758-a3ce-4b43-926d-a77d09d08347",source_channel_id:"3900454f-349d-4d61-9658-13240c66c49c",source_snapshot_id:"2946470667725867682",started_at:"2026-12-21T16:44:10.438077900+00:00",status:"SUCCEEDED",target_channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",target_snapshot_id:"2946470667725867682",trigger_kind:"manual"}],channel:{auto_backport:!0,backing_mode:"compat_view",catalog_id:"site-a",channel_name:"v1-lts",channel_tier:"LTS",consumer_progress_pct:33.3,consumers_dual_reading:1,consumers_migrated:1,consumers_on_lts:1,consumers_total:3,consumers_waived:0,created_at:"2026-12-21T16:44:02.318404500+00:00",days_to_sunset:161,iceberg_ref:"lts_v1",id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",last_published_at:"2026-12-21T16:44:10.519961100+00:00",last_published_snapshot_id:"2946470667725867682",latest_backport:{error:null,finished_at:"2026-12-21T16:44:10.519961100+00:00",id:"2f691758-a3ce-4b43-926d-a77d09d08347",source_channel_id:"3900454f-349d-4d61-9658-13240c66c49c",source_snapshot_id:"2946470667725867682",started_at:"2026-12-21T16:44:10.438077900+00:00",status:"SUCCEEDED",target_channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",target_snapshot_id:"2946470667725867682",trigger_kind:"manual"},logical_asset:"mart.orders_revenue",migration_id:null,overdue:!1,pinned_bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",reads_24h:420,reads_total:420,schema_version:"1.0.0",sunset_at:"2027-06-01T00:00:00Z",sunset_policy:"WARN_ONLY",target_fqn:"mart.orders_revenue_v1_lts",traffic_progress_pct:50,updated_at:"2026-12-21T16:44:10.519961100+00:00"},consumers:[{channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",consumer_kind:"dbt_model",consumer_name:"dbt:finance_close_mart",contact_channel:"#data-platform",first_seen_at:"2026-12-21T16:44:02.328048900+00:00",id:"3dd73260-c744-442b-943c-e61b8cc34646",last_seen_at:"2026-12-21T16:44:02.328048900+00:00",metadata_json:{seeded:!0},migrated_at:"2026-12-21T16:44:02.328048900+00:00",migration_status:"MIGRATED",owner:"data-eng",read_count_24h:210,read_count_total:210},{channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",consumer_kind:"bi_dashboard",consumer_name:"looker:cfo_daily_revenue",contact_channel:"#finance-bi",first_seen_at:"2026-12-21T16:44:02.327454100+00:00",id:"068a31fc-768d-42af-9385-4933070488de",last_seen_at:"2026-12-21T16:44:02.327454100+00:00",metadata_json:{seeded:!0},migrated_at:null,migration_status:"ON_LTS",owner:"finance-bi",read_count_24h:142,read_count_total:142},{channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",consumer_kind:"bi_dashboard",consumer_name:"tableau:regional_ops",contact_channel:"#ops-data",first_seen_at:"2026-12-21T16:44:02.327770500+00:00",id:"480cbaec-3245-4093-845b-0b0ccc7bd1ea",last_seen_at:"2026-12-21T16:44:02.327770500+00:00",metadata_json:{seeded:!0},migrated_at:null,migration_status:"DUAL_READING",owner:"ops-analytics",read_count_24h:68,read_count_total:68}]},"720c0a677693dc44":{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_daily",
  "target": "legacy.orders_daily",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_daily",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:null,schema_contract:null,target:"legacy.orders_daily",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"7508402988301724742"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"7508402988301724742",fqn:"legacy.orders_daily",git_provenance:null,hold:!1,location:"s3://warehouse/legacy/orders_daily",preview:{columns:["day","orders","revenue"],elapsed_ms:37,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":7508402988301725e3,type:"branch"}},refs:[{name:"main",snapshot_id:"7508402988301724742",type:"branch"}],schema:[{id:1,name:"day",required:!1,type:"string"},{id:2,name:"orders",required:!1,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:null,ref_types:{},refs:[],schema_id:0,sequence_number:1,signer:null,snapshot_id:"1929295194781465585",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"1","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"1334","total-position-deletes":"0","total-records":"1"},timestamp_ms:1797871453334},{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:"1929295194781465585",ref_types:{},refs:[],schema_id:0,sequence_number:2,signer:null,snapshot_id:"3894040580939780166",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"2","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"2668","total-position-deletes":"0","total-records":"2"},timestamp_ms:1797871453419},{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:"3894040580939780166",ref_types:{},refs:[],schema_id:0,sequence_number:3,signer:null,snapshot_id:"1196534159253526980",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"3","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"4002","total-position-deletes":"0","total-records":"3"},timestamp_ms:1797871453491},{bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_daily",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:null,schema_contract:null,target:"legacy.orders_daily",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:"1196534159253526980",ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:4,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"7508402988301724742",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"3","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da","table-code.version":"1.0.0","total-data-files":"1","total-delete-files":"0","total-equality-deletes":"0","total-position-deletes":"0","total-records":"3"},timestamp_ms:1797871458512}]},"72c597a7bcda473d":[{approvals:["data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:19.187302700+00:00",approver:"data-steward"}],author:"legacy-team",base_snapshots:{"legacy.orders_daily":"1196534159253526980"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"legacy.orders_daily",transitive_dependents:[]},branch_name:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",catalog_id:"site-a",created_at:"2026-12-21T16:44:17.621429600+00:00",description:"",diff_summary:{awaiting_review:[],code_diff:`--- /dev/null
+++ manifest.json
@@ -1,0 +1,11 @@
+{
+  "entrypoint": "query.sql",
+  "gates": [],
+  "inputs": {
+    "orders": "raw.orders"
+  },
+  "kind": "sql",
+  "name": "orders_daily",
+  "target": "legacy.orders_daily",
+  "version": "1.0.0"
+}

--- /dev/null
+++ query.sql
@@ -1,0 +1,1 @@
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:null,mode:"main_snapshot",note:"main has no code attached, so the branch is compared with main's rows as they are."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:0,head_rows:3,sample_added:[],sample_removed:[]},schema_diff:[],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:null,git_repo_id:null,head_snapshots:{"legacy.orders_daily":"7508402988301724742"},id:"c8efdaf5-241c-4718-863f-bf81c5daa132",merged_at:"2026-12-21T16:44:20.815861100+00:00",number:3,out_of_date:!1,status:"MERGED",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it",updated_at:"2026-12-21T16:44:20.815861100+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:17.945087100+00:00",id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",pr_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",started_at:"2026-12-21T16:44:17.872671900+00:00",status:"PASSED",summary_json:{guardrails_passed:!0,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"pr_3",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!1,status:"CHECKS_FAILING",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:11.774802+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:"2026-12-21T16:44:09.267114200+00:00",number:1,out_of_date:!1,status:"MERGED",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:09.267114200+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]}],"7393c6130d4d98a7":{columns:["order_id","day","amount","region"],elapsed_ms:49,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},"765d732a6cbcee5f":{code:"GUARDRAIL_BLOCKED",error:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},"78633a5476f79ebd":{broken_event_id:null,checked_events:8,error:null,head_hash:"10639fc1491da3014b70ab5d45992b5c47985c8ec795a4b824aefc51b3772293",total_events:8,valid:!0},"78ae5dcf3387cacf":{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"1196534159253526980"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"pr_3",ref_type:"branch",role:"candidate",row_count:3,schema_id:0,snapshot_id:"7508402988301724742"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"1196534159253526980",fqn:"legacy.orders_daily",git_provenance:null,hold:!1,location:"s3://warehouse/legacy/orders_daily",preview:{columns:["day","orders","revenue"],elapsed_ms:46,row_count:3,rows:[{day:"2026-12-20",orders:2,revenue:1e3},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-18",orders:2,revenue:400}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":1196534159253527e3,type:"branch"},pr_3:{"snapshot-id":7508402988301725e3,type:"branch"}},refs:[{name:"main",snapshot_id:"1196534159253526980",type:"branch"},{name:"pr_3",snapshot_id:"7508402988301724742",type:"branch"}],schema:[{id:1,name:"day",required:!1,type:"string"},{id:2,name:"orders",required:!1,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:null,ref_types:{},refs:[],schema_id:0,sequence_number:1,signer:null,snapshot_id:"1929295194781465585",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"1","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"1334","total-position-deletes":"0","total-records":"1"},timestamp_ms:1797871453334},{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:"1929295194781465585",ref_types:{},refs:[],schema_id:0,sequence_number:2,signer:null,snapshot_id:"3894040580939780166",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"2","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"2668","total-position-deletes":"0","total-records":"2"},timestamp_ms:1797871453419},{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:"3894040580939780166",ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:3,signer:null,snapshot_id:"1196534159253526980",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"3","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"4002","total-position-deletes":"0","total-records":"3"},timestamp_ms:1797871453491},{bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_daily",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:null,schema_contract:null,target:"legacy.orders_daily",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:"1196534159253526980",ref_types:{pr_3:"branch"},refs:["pr_3"],schema_id:0,sequence_number:4,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"7508402988301724742",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"3","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da","table-code.version":"1.0.0","total-data-files":"1","total-delete-files":"0","total-equality-deletes":"0","total-position-deletes":"0","total-records":"3"},timestamp_ms:1797871458512}]},"7ab9cb58ed2b7a60":{approvals:["data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:19.187302700+00:00",approver:"data-steward"}],author:"legacy-team",base_snapshots:{"legacy.orders_daily":"1196534159253526980"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"legacy.orders_daily",transitive_dependents:[]},branch_name:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",catalog_id:"site-a",created_at:"2026-12-21T16:44:17.621429600+00:00",description:"",diff_summary:{awaiting_review:[],code_diff:`--- /dev/null
+++ manifest.json
@@ -1,0 +1,11 @@
+{
+  "entrypoint": "query.sql",
+  "gates": [],
+  "inputs": {
+    "orders": "raw.orders"
+  },
+  "kind": "sql",
+  "name": "orders_daily",
+  "target": "legacy.orders_daily",
+  "version": "1.0.0"
+}

--- /dev/null
+++ query.sql
@@ -1,0 +1,1 @@
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:null,mode:"main_snapshot",note:"main has no code attached, so the branch is compared with main's rows as they are."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:0,head_rows:3,sample_added:[],sample_removed:[]},schema_diff:[],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:null,git_repo_id:null,head_snapshots:{"legacy.orders_daily":"7508402988301724742"},id:"c8efdaf5-241c-4718-863f-bf81c5daa132",merged_at:"2026-12-21T16:44:20.815861100+00:00",number:3,out_of_date:!1,status:"MERGED",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it",updated_at:"2026-12-21T16:44:20.815861100+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:17.945087100+00:00",id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",pr_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",started_at:"2026-12-21T16:44:17.872671900+00:00",status:"PASSED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:17.881062700+00:00",id:"baa3e786-bfd3-4aa7-8b66-66a3729cd7ec",log_text:"Verified Ed25519 bundle signature: sha256=5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"1.0.0"},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.872796300+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.881417400+00:00",id:"f441ffb3-e65a-4c22-89f1-4547663d123f",log_text:"Using branch build 'pr_3' (run_id=20ff28a556bf, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",kind:"sql",outputs:[{gate_failures:[],name:"orders_daily",rows:3,sandbox_mode:null,snapshot_id:7508402988301725e3,target:"legacy.orders_daily",warning:null}],pins:{orders:3079398947281288e3,orders_daily:7508402988301725e3},run_id:"20ff28a556bf",timings_ms:{"compute:orders_daily":40,total:210,verify:8,"write:orders_daily":156},version:"1.0.0",warnings:[]},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881381400+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.881573900+00:00",id:"83b6c349-31d3-4db3-9032-4b86e2936fff",log_text:"All manifest quality gates passed",name:"Run Manifest Quality Gates",output_json:{failures:[],outputs:[{gate_failures:[],rows:3,target:"legacy.orders_daily"}],passed:!0},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881555300+00:00",status:"PASSED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:62,exit_code:0,finished_at:"2026-12-21T16:44:17.943941900+00:00",id:"e416b96b-62b7-4112-bf43-8de66ed7c487",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=0)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"legacy.orders_daily":{added_sample:[],left_only_count:0,removed_sample:[],right_only_count:0,symmetric_diff_count:0}},schema_diffs:{"legacy.orders_daily":{added_columns:[],classification:"none",has_any_changes:!1,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881728200+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.944749100+00:00",id:"2e09918d-0658-465c-b24f-711225eb4494",log_text:"All guardrails passed",name:"Evaluate Guardrails & Blast Radius",output_json:{awaiting_review:[],blast_radius:{"legacy.orders_daily":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],root_fqn:"legacy.orders_daily",scheduled_pipelines_impacted:[],transitive_dependents:[]}},guardrails:{branch_age_hours:0,effective_policy:{id:"guardrail-global",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!1,require_approvals:0,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!1,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"global",updated_at:"2026-12-21T16:43:58.758968700+00:00"},max_observed_row_delta_percent:0,passed:!0,policy_scope:"global",violations:[]}},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.944326400+00:00",status:"PASSED",step_index:4}],summary_json:{guardrails_passed:!0,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"pr_3",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},"7c73dd87de7bb324":{broken_event_id:null,checked_events:3,error:null,head_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",total_events:3,valid:!0},"7cfc4550a039d92b":{approvals:["release-reviewer"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.337339600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:null,number:1,out_of_date:!1,status:"READY",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:02.918679800+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:02.784555800+00:00",id:"46f5c1b0-dd6d-4d9a-b354-dabef5e2c51b",log_text:"Verified Ed25519 bundle signature: sha256=95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"2.0.0"},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.776258100+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.795690300+00:00",id:"94ba6697-8a28-4ad9-9e92-655799a252de",log_text:"Using branch build 'feat_v2_enrichment' (run_id=86f4d0e61560, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",kind:"sql",outputs:[{gate_failures:[],name:"orders_revenue",rows:3,sandbox_mode:null,snapshot_id:0x28e3f77612e88a00,target:"mart.orders_revenue",warning:null}],pins:{orders:3079398947281288e3,orders_revenue:0x28e3f77612e88a00},run_id:"86f4d0e61560",timings_ms:{"compute:orders_revenue":26,total:347,verify:8,"write:orders_revenue":258},version:"2.0.0",warnings:[]},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.795620900+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.795956500+00:00",id:"5929309c-1e11-4e28-a7f8-dc59fccc8f5e",log_text:"All manifest quality gates passed",name:"Run Manifest Quality Gates",output_json:{failures:[],outputs:[{gate_failures:[],rows:3,target:"mart.orders_revenue"}],passed:!0},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.795919300+00:00",status:"PASSED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:109,exit_code:0,finished_at:"2026-12-21T16:44:02.905797200+00:00",id:"3e9f0daa-2d93-448d-afdf-8eb3695b6d21",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=6)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"mart.orders_revenue":{added_sample:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],left_only_count:3,removed_sample:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}],right_only_count:3,symmetric_diff_count:6}},schema_diffs:{"mart.orders_revenue":{added_columns:[{data_type:"double",name:"avg_order_value",required:!1}],classification:"additive_nullable",has_any_changes:!0,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.796197400+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.906796100+00:00",id:"2280a624-b1aa-4267-bab2-44ea4936a6d3",log_text:"Guardrails passed; awaiting review: schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval; PR has 0 distinct approval(s), requires at least 1",name:"Evaluate Guardrails & Blast Radius",output_json:{awaiting_review:["schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval","PR has 0 distinct approval(s), requires at least 1"],blast_radius:{"mart.orders_revenue":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],root_fqn:"mart.orders_revenue",scheduled_pipelines_impacted:[],transitive_dependents:[]}},guardrails:{branch_age_hours:0,effective_policy:{id:"e711680e-00a0-4959-9948-fceac3076dcf",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!0,require_approvals:1,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!0,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"table:mart.orders_revenue",updated_at:"2026-12-21T16:44:00.831669200+00:00"},max_observed_row_delta_percent:0,passed:!1,policy_scope:"table:mart.orders_revenue",violations:[{message:"schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval",rule:"schema_change_policy",target:"mart.orders_revenue"},{message:"PR has 0 distinct approval(s), requires at least 1",rule:"require_approvals"}]}},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.906287600+00:00",status:"PASSED",step_index:4}],summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},"7fb49ae5ac50f23e":[{action:"pr.approve",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{approver:"data-steward",pr_number:1,status:"READY"},event_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",id:"2c8cbea5-7692-4dc3-bacb-f1ecdec4ac89",outcome:"SUCCESS",prev_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:08.121700200+00:00"},{action:"pr.approve",actor:"iceage-release-bot",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"FORBIDDEN",reason:"Forbidden: self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR (require_independent_approver is enabled)"},event_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",id:"d3e8189a-9c6a-4ab3-8e1f-2c0cba98c959",outcome:"DENIED",prev_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:403,ts:"2026-12-21T16:44:06.976502200+00:00"},{action:"branch.fast_forward",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:null,details_json:{code:"CONFLICT",reason:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},event_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",id:"c4fe9259-e286-4bdb-8abd-e67b4f44cf67",outcome:"DENIED",prev_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",resource_id:"mart.orders_revenue@hotfix_bad_nulls",resource_label:null,resource_type:"branch",status_code:409,ts:"2026-12-21T16:44:05.884842400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],"80f4cb1f72f07beb":{catalog_id:"site-a",namespaces:[{assets:[{asset_kind:"mv",branches:["hotfix_bad_nulls","lts_v1","main","release_v1_0"],code_kind:"sql",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",health_score:null,hold:!1,name:"orders_revenue",namespace:"mart",snapshot_count:3,total_records:3},{asset_kind:"view",branches:[],code_kind:null,code_status:"NONE",code_version:null,current_snapshot_id:null,fqn:"mart.orders_revenue_v1_lts",health_score:null,hold:!1,name:"orders_revenue_v1_lts",namespace:"mart",snapshot_count:0,total_records:null}],namespace:"mart"},{assets:[{asset_kind:"table",branches:["main"],code_kind:null,code_status:"UNMANAGED_WRITE",code_version:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",health_score:null,hold:!1,name:"orders",namespace:"raw",snapshot_count:1,total_records:6}],namespace:"raw"}]},"810be411fb0dfdee":[{created_at:"2026-12-21T16:44:00.831354400+00:00",default_branch:"main",id:"22e8b708-13dc-4059-acc9-16986a622957",last_synced_at:"2026-12-21T16:44:00.831354400+00:00",local_checkout_path:"<data-dir>/gitops-demo-repo",location:"<data-dir>/gitops-demo-repo",name:"gitops-demo-repo",source_type:"local",transforms_root:null}],"83375b1307899c46":[{author:"IceAge Release Bot",email:"[email redacted]",files:["README.md"],message:"chore: initialize IceAge GitOps demo repository",sha:"5a82782bdf5cfe40cf6e27738ac1bb9da9ccb3ce",short_sha:"5a82782",timestamp:"2026-12-21T11:44:00-05:00"}],"85964e2f62d9763b":{columns:["day","orders","revenue"],elapsed_ms:55,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"867955bda1f02b59":{affected_catalogs:["site-a"],affected_schemas:["mart"],affected_views:[],direct_dependents:["mart.orders_revenue"],held_tables:[],scheduled_pipelines_impacted:["mart.orders_revenue"],target:"raw.orders",transitive_dependents:[{catalog_id:"site-a",depth:1,fqn:"mart.orders_revenue"}]},"868a75dbad85b899":{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:6,schema_id:0,snapshot_id:"3079398947281288314"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",git_provenance:null,hold:!1,location:"s3://warehouse/raw/orders",preview:{columns:["order_id","day","amount","region"],elapsed_ms:18,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":3079398947281288e3,type:"branch"}},refs:[{name:"main",snapshot_id:"3079398947281288314",type:"branch"}],schema:[{id:1,name:"order_id",required:!0,type:"long"},{id:2,name:"day",required:!0,type:"string"},{id:3,name:"amount",required:!0,type:"double"},{id:4,name:"region",required:!0,type:"string"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"overwrite",parent_snapshot_id:null,ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:1,signer:null,snapshot_id:"3079398947281288314",summary:{"added-data-files":"1","added-records":"6",operation:"overwrite","total-data-files":"1","total-records":"6"},timestamp_ms:1797871441723}]},"88f702da25877b0d":[{action:"pr.open",actor:"legacy-team",actor_role:"engineer",auth_method:"dev_header",catalog_id:"site-a",details_json:{author:"legacy-team",pr_number:3,status:"READY",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it"},event_hash:"cce627144b9ea6b7f280f5b45e693cb653f303af266e6ab2d468ca9841896da0",id:"e4f36bb6-8d3a-42e0-a63b-68c4881138b0",outcome:"SUCCESS",prev_hash:"10639fc1491da3014b70ab5d45992b5c47985c8ec795a4b824aefc51b3772293",resource_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",resource_label:"PR #3",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:17.951988100+00:00"},{action:"table.revert",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{hold:!1,reason:"Roll back v2.0.0: avg_order_value is not signed off by finance yet",reverted_to_snapshot_id:"183039448665007068",run_id:null},event_hash:"10639fc1491da3014b70ab5d45992b5c47985c8ec795a4b824aefc51b3772293",id:"f209951f-118d-4545-834e-b928e1b2910e",outcome:"SUCCESS",prev_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",resource_id:"mart.orders_revenue",resource_label:null,resource_type:"table",status_code:200,ts:"2026-12-21T16:44:11.513800800+00:00"},{action:"channel.backport",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{backport_id:"2f691758-a3ce-4b43-926d-a77d09d08347",status:"SUCCEEDED"},event_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",id:"67729ff1-442b-4916-a799-aa11e46a1742",outcome:"SUCCESS",prev_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",resource_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",resource_label:"channel mart.orders_revenue v1-lts",resource_type:"release_channel",status_code:200,ts:"2026-12-21T16:44:10.520412400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{branch:"feat_v2_enrichment",pr_number:1},event_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",id:"a7cb0b8c-bdda-4109-b66b-71490f60235c",outcome:"SUCCESS",prev_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:09.267700200+00:00"},{action:"pr.approve",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{approver:"data-steward",pr_number:1,status:"READY"},event_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",id:"2c8cbea5-7692-4dc3-bacb-f1ecdec4ac89",outcome:"SUCCESS",prev_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:08.121700200+00:00"},{action:"pr.approve",actor:"iceage-release-bot",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"FORBIDDEN",reason:"Forbidden: self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR (require_independent_approver is enabled)"},event_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",id:"d3e8189a-9c6a-4ab3-8e1f-2c0cba98c959",outcome:"DENIED",prev_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:403,ts:"2026-12-21T16:44:06.976502200+00:00"},{action:"branch.fast_forward",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:null,details_json:{code:"CONFLICT",reason:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},event_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",id:"c4fe9259-e286-4bdb-8abd-e67b4f44cf67",outcome:"DENIED",prev_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",resource_id:"mart.orders_revenue@hotfix_bad_nulls",resource_label:null,resource_type:"branch",status_code:409,ts:"2026-12-21T16:44:05.884842400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],"8a395901280789d7":{columns:["day","orders","revenue"],elapsed_ms:46,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"8ba0f678b8805767":{columns:["day","orders","revenue"],elapsed_ms:33,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"8bea37ee6887db6a":{exported_at:"2026-12-21T16:44:10.854759200+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:10.854759200+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '2946470667725867682'
  last_published_at: 2026-12-21T16:44:10.519961100+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:10.519961100+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:10.854759200+00:00
tables:
  site-a/mart.orders_revenue:
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 2946470667725867682
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "2.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},"8c9bc0c86cf9d6e0":{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:28,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{},refs:[],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},"8ce95d41bf0c6013":{auth_mode:"dev_header",db_backend:"sqlite",db_ha_ready:!1,db_notes:"Using the embedded SQLite state store (.iceage/state.db). Run a single IceAge replica.",dev_mode:!0,last_tick_at:null,lease_acquired_at:"2026-12-21T16:43:58.798465600+00:00",lease_expires_at:"2026-12-21T16:44:58.796+00:00",local_node_id:"iceage-6681744e",paused:!1,scheduler_fencing_token:1,scheduler_holder_id:"iceage-6681744e",scheduler_leader:!0},"8dc435669edd4f37":[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"},{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}],"8fde2ee10b3886cc":{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"1196534159253526980"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"pr_3",ref_type:"branch",role:"candidate",row_count:3,schema_id:0,snapshot_id:"7508402988301724742"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"1196534159253526980",fqn:"legacy.orders_daily",git_provenance:null,hold:!1,location:"s3://warehouse/legacy/orders_daily",preview:{columns:["day","orders","revenue"],elapsed_ms:45,row_count:3,rows:[{day:"2026-12-20",orders:2,revenue:1e3},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-18",orders:2,revenue:400}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":1196534159253527e3,type:"branch"},pr_3:{"snapshot-id":7508402988301725e3,type:"branch"}},refs:[{name:"main",snapshot_id:"1196534159253526980",type:"branch"},{name:"pr_3",snapshot_id:"7508402988301724742",type:"branch"}],schema:[{id:1,name:"day",required:!1,type:"string"},{id:2,name:"orders",required:!1,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:null,ref_types:{},refs:[],schema_id:0,sequence_number:1,signer:null,snapshot_id:"1929295194781465585",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"1","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"1334","total-position-deletes":"0","total-records":"1"},timestamp_ms:1797871453334},{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:"1929295194781465585",ref_types:{},refs:[],schema_id:0,sequence_number:2,signer:null,snapshot_id:"3894040580939780166",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"2","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"2668","total-position-deletes":"0","total-records":"2"},timestamp_ms:1797871453419},{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:"3894040580939780166",ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:3,signer:null,snapshot_id:"1196534159253526980",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"3","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"4002","total-position-deletes":"0","total-records":"3"},timestamp_ms:1797871453491},{bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_daily",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:null,schema_contract:null,target:"legacy.orders_daily",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:"1196534159253526980",ref_types:{pr_3:"branch"},refs:["pr_3"],schema_id:0,sequence_number:4,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"7508402988301724742",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"3","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da","table-code.version":"1.0.0","total-data-files":"1","total-delete-files":"0","total-equality-deletes":"0","total-position-deletes":"0","total-records":"3"},timestamp_ms:1797871458512}]},"905c634e232aa030":{columns:["day","orders","revenue"],elapsed_ms:41,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},"909376cc2a689f12":{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:6,schema_id:0,snapshot_id:"3079398947281288314"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",git_provenance:null,hold:!1,location:"s3://warehouse/raw/orders",preview:{columns:["order_id","day","amount","region"],elapsed_ms:32,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":3079398947281288e3,type:"branch"}},refs:[{name:"main",snapshot_id:"3079398947281288314",type:"branch"}],schema:[{id:1,name:"order_id",required:!0,type:"long"},{id:2,name:"day",required:!0,type:"string"},{id:3,name:"amount",required:!0,type:"double"},{id:4,name:"region",required:!0,type:"string"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"overwrite",parent_snapshot_id:null,ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:1,signer:null,snapshot_id:"3079398947281288314",summary:{"added-data-files":"1","added-records":"6",operation:"overwrite","total-data-files":"1","total-records":"6"},timestamp_ms:1797871441723}]},"90f6b7dc042808c0":{columns:["order_id","day","amount","region"],elapsed_ms:29,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},"9256cb30d0fe299e":[{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{branch:"pr_3",pr_number:3},event_hash:"4fb88481a3027c777b192de321a1579da69390e1cdb0a804cacbbbabb4fbe934",id:"c08e2685-cf87-44b3-934f-ed1417b02459",outcome:"SUCCESS",prev_hash:"d21715a4e4e0a2dcf7532850f5c16b6a8bef4416139f2ee7c59b451e1dd46b46",resource_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",resource_label:"PR #3",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:20.816525+00:00"},{action:"pr.approve",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{approver:"data-steward",pr_number:3,status:"READY"},event_hash:"d21715a4e4e0a2dcf7532850f5c16b6a8bef4416139f2ee7c59b451e1dd46b46",id:"13b1dee4-4f59-4952-8713-f96b2690143a",outcome:"SUCCESS",prev_hash:"cce627144b9ea6b7f280f5b45e693cb653f303af266e6ab2d468ca9841896da0",resource_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",resource_label:"PR #3",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:19.188015400+00:00"},{action:"pr.open",actor:"legacy-team",actor_role:"engineer",auth_method:"dev_header",catalog_id:"site-a",details_json:{author:"legacy-team",pr_number:3,status:"READY",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it"},event_hash:"cce627144b9ea6b7f280f5b45e693cb653f303af266e6ab2d468ca9841896da0",id:"e4f36bb6-8d3a-42e0-a63b-68c4881138b0",outcome:"SUCCESS",prev_hash:"10639fc1491da3014b70ab5d45992b5c47985c8ec795a4b824aefc51b3772293",resource_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",resource_label:"PR #3",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:17.951988100+00:00"},{action:"table.revert",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{hold:!1,reason:"Roll back v2.0.0: avg_order_value is not signed off by finance yet",reverted_to_snapshot_id:"183039448665007068",run_id:null},event_hash:"10639fc1491da3014b70ab5d45992b5c47985c8ec795a4b824aefc51b3772293",id:"f209951f-118d-4545-834e-b928e1b2910e",outcome:"SUCCESS",prev_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",resource_id:"mart.orders_revenue",resource_label:null,resource_type:"table",status_code:200,ts:"2026-12-21T16:44:11.513800800+00:00"},{action:"channel.backport",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{backport_id:"2f691758-a3ce-4b43-926d-a77d09d08347",status:"SUCCEEDED"},event_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",id:"67729ff1-442b-4916-a799-aa11e46a1742",outcome:"SUCCESS",prev_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",resource_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",resource_label:"channel mart.orders_revenue v1-lts",resource_type:"release_channel",status_code:200,ts:"2026-12-21T16:44:10.520412400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{branch:"feat_v2_enrichment",pr_number:1},event_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",id:"a7cb0b8c-bdda-4109-b66b-71490f60235c",outcome:"SUCCESS",prev_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:09.267700200+00:00"},{action:"pr.approve",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{approver:"data-steward",pr_number:1,status:"READY"},event_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",id:"2c8cbea5-7692-4dc3-bacb-f1ecdec4ac89",outcome:"SUCCESS",prev_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:08.121700200+00:00"},{action:"pr.approve",actor:"iceage-release-bot",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"FORBIDDEN",reason:"Forbidden: self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR (require_independent_approver is enabled)"},event_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",id:"d3e8189a-9c6a-4ab3-8e1f-2c0cba98c959",outcome:"DENIED",prev_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:403,ts:"2026-12-21T16:44:06.976502200+00:00"},{action:"branch.fast_forward",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:null,details_json:{code:"CONFLICT",reason:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},event_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",id:"c4fe9259-e286-4bdb-8abd-e67b4f44cf67",outcome:"DENIED",prev_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",resource_id:"mart.orders_revenue@hotfix_bad_nulls",resource_label:null,resource_type:"branch",status_code:409,ts:"2026-12-21T16:44:05.884842400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],"9305dee360ffcca8":[{created_at:"2026-12-21T16:43:58.758968700+00:00",definition_yaml:`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`,enabled:!0,id:"wf-data-ci",name:"iceage-data-ci",source_path:".iceage/workflows/iceage-data-ci.yaml",triggers:{integration:!0,manual:!0,pull_request:!0,push:!0},updated_at:"2026-12-21T16:43:58.758968700+00:00"}],"9bd862097dffc269":{columns:["order_id","day","amount","region"],elapsed_ms:32,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},"9c530b8417dd43a2":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},"9e72d72279b134d3":{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:6,schema_id:0,snapshot_id:"3079398947281288314"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",git_provenance:null,hold:!1,location:"s3://warehouse/raw/orders",preview:{columns:["order_id","day","amount","region"],elapsed_ms:30,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":3079398947281288e3,type:"branch"}},refs:[{name:"main",snapshot_id:"3079398947281288314",type:"branch"}],schema:[{id:1,name:"order_id",required:!0,type:"long"},{id:2,name:"day",required:!0,type:"string"},{id:3,name:"amount",required:!0,type:"double"},{id:4,name:"region",required:!0,type:"string"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"overwrite",parent_snapshot_id:null,ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:1,signer:null,snapshot_id:"3079398947281288314",summary:{"added-data-files":"1","added-records":"6",operation:"overwrite","total-data-files":"1","total-records":"6"},timestamp_ms:1797871441723}]},a14f80fcd674bc16:{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:6,schema_id:0,snapshot_id:"3079398947281288314"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",git_provenance:null,hold:!1,location:"s3://warehouse/raw/orders",preview:{columns:["order_id","day","amount","region"],elapsed_ms:20,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":3079398947281288e3,type:"branch"}},refs:[{name:"main",snapshot_id:"3079398947281288314",type:"branch"}],schema:[{id:1,name:"order_id",required:!0,type:"long"},{id:2,name:"day",required:!0,type:"string"},{id:3,name:"amount",required:!0,type:"double"},{id:4,name:"region",required:!0,type:"string"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"overwrite",parent_snapshot_id:null,ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:1,signer:null,snapshot_id:"3079398947281288314",summary:{"added-data-files":"1","added-records":"6",operation:"overwrite","total-data-files":"1","total-records":"6"},timestamp_ms:1797871441723}]},a530eacd01770aac:{approvals:["data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:19.187302700+00:00",approver:"data-steward"}],author:"legacy-team",base_snapshots:{"legacy.orders_daily":"1196534159253526980"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"legacy.orders_daily",transitive_dependents:[]},branch_name:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",catalog_id:"site-a",created_at:"2026-12-21T16:44:17.621429600+00:00",description:"",diff_summary:{awaiting_review:[],code_diff:`--- /dev/null
+++ manifest.json
@@ -1,0 +1,11 @@
+{
+  "entrypoint": "query.sql",
+  "gates": [],
+  "inputs": {
+    "orders": "raw.orders"
+  },
+  "kind": "sql",
+  "name": "orders_daily",
+  "target": "legacy.orders_daily",
+  "version": "1.0.0"
+}

--- /dev/null
+++ query.sql
@@ -1,0 +1,1 @@
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:null,mode:"main_snapshot",note:"main has no code attached, so the branch is compared with main's rows as they are."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:0,head_rows:3,sample_added:[],sample_removed:[]},schema_diff:[],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:null,git_repo_id:null,head_snapshots:{"legacy.orders_daily":"7508402988301724742"},id:"c8efdaf5-241c-4718-863f-bf81c5daa132",merged_at:"2026-12-21T16:44:20.815861100+00:00",number:3,out_of_date:!1,status:"MERGED",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it",updated_at:"2026-12-21T16:44:20.815861100+00:00"},a53dfae99587c48a:{error:null,finished_at:"2026-12-21T16:44:10.519961100+00:00",id:"2f691758-a3ce-4b43-926d-a77d09d08347",source_channel_id:"3900454f-349d-4d61-9658-13240c66c49c",source_snapshot_id:"2946470667725867682",started_at:"2026-12-21T16:44:10.438077900+00:00",status:"SUCCEEDED",target_channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",target_snapshot_id:"2946470667725867682",trigger_kind:"manual"},a6a14a232c6c978d:{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!0,status:"OUT_OF_DATE",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:09.486516500+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:03.246964100+00:00",id:"e9dabb04-316d-4334-af67-69c1659b57a5",log_text:"Verified Ed25519 bundle signature: sha256=7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"1.0.1-hotfix-bad"},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.238683700+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:03.247220400+00:00",id:"94f2e639-6917-45de-9884-559799013d4d",log_text:"Using branch build 'hotfix_bad_nulls' (run_id=1ec97d026429, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",kind:"sql",outputs:[{gate_failures:["not_null(revenue)"],name:"orders_revenue",rows:3,sandbox_mode:null,snapshot_id:0x3a1f24c93b6e4200,target:"mart.orders_revenue",warning:null}],pins:{orders:3079398947281288e3,orders_revenue:0x3a1f24c93b6e4200},run_id:"1ec97d026429",timings_ms:{"compute:orders_revenue":21,total:261,verify:7,"write:orders_revenue":187},version:"1.0.1-hotfix-bad",warnings:[]},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247181700+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:1,finished_at:"2026-12-21T16:44:03.247455200+00:00",id:"cb5260c5-695d-419a-9172-94ce6a79efc6",log_text:'Quality gate failed: ["mart.orders_revenue: not_null(revenue)"]',name:"Run Manifest Quality Gates",output_json:{error:'Quality gate failed: ["mart.orders_revenue: not_null(revenue)"]'},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247430800+00:00",status:"FAILED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:87,exit_code:0,finished_at:"2026-12-21T16:44:03.334663100+00:00",id:"e129103d-8a5b-40ab-a0f4-074f8f2c3c97",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=6)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"mart.orders_revenue":{added_sample:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],left_only_count:3,removed_sample:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}],right_only_count:3,symmetric_diff_count:6}},schema_diffs:{"mart.orders_revenue":{added_columns:[],classification:"none",has_any_changes:!1,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247651800+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:1,finished_at:"2026-12-21T16:44:03.335929300+00:00",id:"f585a83b-5b09-4d38-b4d8-d6c23e5d18b0",log_text:"Blocked by guardrails: quality gates failed: not_null(revenue)",name:"Evaluate Guardrails & Blast Radius",output_json:{error:"Blocked by guardrails: quality gates failed: not_null(revenue)"},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.335575300+00:00",status:"FAILED",step_index:4}],summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},a6b0074c6986cb4d:{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:6,schema_id:0,snapshot_id:"3079398947281288314"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",git_provenance:null,hold:!1,location:"s3://warehouse/raw/orders",preview:{columns:["order_id","day","amount","region"],elapsed_ms:19,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":3079398947281288e3,type:"branch"}},refs:[{name:"main",snapshot_id:"3079398947281288314",type:"branch"}],schema:[{id:1,name:"order_id",required:!0,type:"long"},{id:2,name:"day",required:!0,type:"string"},{id:3,name:"amount",required:!0,type:"double"},{id:4,name:"region",required:!0,type:"string"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"overwrite",parent_snapshot_id:null,ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:1,signer:null,snapshot_id:"3079398947281288314",summary:{"added-data-files":"1","added-records":"6",operation:"overwrite","total-data-files":"1","total-records":"6"},timestamp_ms:1797871441723}]},a7db9e33a6e15640:{columns:["order_id","day","amount","region"],elapsed_ms:34,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},a950227f766cae39:{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"2.0.0",max_ref_age_ms:null,name:"feat_v2_enrichment",ref_type:"branch",role:"candidate",row_count:3,schema_id:1,snapshot_id:"2946470667725867682"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:16,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{feat_v2_enrichment:{"snapshot-id":0x28e3f77612e88a00,type:"branch"},hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"feat_v2_enrichment",snapshot_id:"2946470667725867682",type:"branch"},{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{feat_v2_enrichment:"branch"},refs:["feat_v2_enrichment"],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},afe2346335ce45b8:{exported_at:"2026-12-21T16:44:18.335712700+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:18.335712700+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '2946470667725867682'
  last_published_at: 2026-12-21T16:44:10.519961100+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:10.519961100+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:18.335712700+00:00
tables:
  site-a/legacy.orders_daily:
    main:
      snapshot-id: 1196534159253526980
      type: branch
    pr_3:
      snapshot-id: 7508402988301724742
      type: branch
  site-a/mart.orders_revenue:
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},b1b6b41f5533bd50:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue_v1_lts",transitive_dependents:[]},b218c7aab67ec83f:{backports:[{error:null,finished_at:"2026-12-21T16:44:10.519961100+00:00",id:"2f691758-a3ce-4b43-926d-a77d09d08347",source_channel_id:"3900454f-349d-4d61-9658-13240c66c49c",source_snapshot_id:"2946470667725867682",started_at:"2026-12-21T16:44:10.438077900+00:00",status:"SUCCEEDED",target_channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",target_snapshot_id:"2946470667725867682",trigger_kind:"manual"}],channel:{auto_backport:!1,backing_mode:"iceberg_branch",catalog_id:"site-a",channel_name:"v2-current",channel_tier:"CURRENT",consumer_progress_pct:100,consumers_dual_reading:0,consumers_migrated:0,consumers_on_lts:0,consumers_total:0,consumers_waived:0,created_at:"2026-12-21T16:44:02.326788600+00:00",days_to_sunset:null,iceberg_ref:"main",id:"3900454f-349d-4d61-9658-13240c66c49c",last_published_at:"2026-12-21T16:44:02.326788600+00:00",last_published_snapshot_id:"183039448665007068",latest_backport:{error:null,finished_at:"2026-12-21T16:44:10.519961100+00:00",id:"2f691758-a3ce-4b43-926d-a77d09d08347",source_channel_id:"3900454f-349d-4d61-9658-13240c66c49c",source_snapshot_id:"2946470667725867682",started_at:"2026-12-21T16:44:10.438077900+00:00",status:"SUCCEEDED",target_channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",target_snapshot_id:"2946470667725867682",trigger_kind:"manual"},logical_asset:"mart.orders_revenue",migration_id:null,overdue:!1,pinned_bundle_sha256:null,reads_24h:0,reads_total:0,schema_version:"2.0.0",sunset_at:null,sunset_policy:"WARN_ONLY",target_fqn:"mart.orders_revenue",traffic_progress_pct:100,updated_at:"2026-12-21T16:44:02.326788600+00:00"},consumers:[]},b5c220c45c22b465:{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "2.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"2.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:1,snapshot_id:"2946470667725867682"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:02.542+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"2946470667725867682",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue","avg_order_value"],elapsed_ms:22,row_count:3,rows:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28e3f77612e88a00,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"2946470667725867682",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"},{id:4,name:"avg_order_value",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",release_v1_0:"tag"},refs:["lts_v1","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{main:"branch"},refs:["main"],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},b6e58d18f4dc7fa4:{broken_event_id:null,checked_events:4,error:null,head_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",total_events:4,valid:!0},b925cbbfbf22f95b:{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:"2026-12-21T16:44:09.267114200+00:00",number:1,out_of_date:!1,status:"MERGED",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:09.267114200+00:00"},bb7220e9ab21c4cd:{columns:["day","orders","revenue","avg_order_value"],elapsed_ms:31,row_count:3,rows:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}]},bce999b09a01cdf2:{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!1,status:"CHECKS_FAILING",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:02.929553600+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:03.246964100+00:00",id:"e9dabb04-316d-4334-af67-69c1659b57a5",log_text:"Verified Ed25519 bundle signature: sha256=7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"1.0.1-hotfix-bad"},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.238683700+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:03.247220400+00:00",id:"94f2e639-6917-45de-9884-559799013d4d",log_text:"Using branch build 'hotfix_bad_nulls' (run_id=1ec97d026429, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",kind:"sql",outputs:[{gate_failures:["not_null(revenue)"],name:"orders_revenue",rows:3,sandbox_mode:null,snapshot_id:0x3a1f24c93b6e4200,target:"mart.orders_revenue",warning:null}],pins:{orders:3079398947281288e3,orders_revenue:0x3a1f24c93b6e4200},run_id:"1ec97d026429",timings_ms:{"compute:orders_revenue":21,total:261,verify:7,"write:orders_revenue":187},version:"1.0.1-hotfix-bad",warnings:[]},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247181700+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:1,finished_at:"2026-12-21T16:44:03.247455200+00:00",id:"cb5260c5-695d-419a-9172-94ce6a79efc6",log_text:'Quality gate failed: ["mart.orders_revenue: not_null(revenue)"]',name:"Run Manifest Quality Gates",output_json:{error:'Quality gate failed: ["mart.orders_revenue: not_null(revenue)"]'},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247430800+00:00",status:"FAILED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:87,exit_code:0,finished_at:"2026-12-21T16:44:03.334663100+00:00",id:"e129103d-8a5b-40ab-a0f4-074f8f2c3c97",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=6)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"mart.orders_revenue":{added_sample:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],left_only_count:3,removed_sample:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}],right_only_count:3,symmetric_diff_count:6}},schema_diffs:{"mart.orders_revenue":{added_columns:[],classification:"none",has_any_changes:!1,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247651800+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:1,finished_at:"2026-12-21T16:44:03.335929300+00:00",id:"f585a83b-5b09-4d38-b4d8-d6c23e5d18b0",log_text:"Blocked by guardrails: quality gates failed: not_null(revenue)",name:"Evaluate Guardrails & Blast Radius",output_json:{error:"Blocked by guardrails: quality gates failed: not_null(revenue)"},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.335575300+00:00",status:"FAILED",step_index:4}],summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},c0648660aff4fa79:{exported_at:"2026-12-21T16:44:03.998082700+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:03.998082700+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.318404500+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:02.318404500+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:03.998082700+00:00
tables:
  site-a/mart.orders_revenue:
    feat_v2_enrichment:
      snapshot-id: 2946470667725867682
      type: branch
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},c083030e5f5ac748:{exported_at:"2026-12-21T16:44:06.245640100+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:06.245640100+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.318404500+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:02.318404500+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:06.245640100+00:00
tables:
  site-a/mart.orders_revenue:
    feat_v2_enrichment:
      snapshot-id: 2946470667725867682
      type: branch
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 183039448665007068
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},c2ac442c06eb02bc:{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:19,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{},refs:[],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},c56bd30d547faf6b:{edges:[{alias:"orders",edge_type:"input",from:"raw.orders",to:"legacy.orders_daily"},{alias:"orders",edge_type:"input",from:"raw.orders",to:"mart.orders_revenue"}],nodes:[{catalog_id:"site-a",code_status:"SIGNED_VERIFIED",fqn:"legacy.orders_daily",health_score:null,hold:!1,id:"legacy.orders_daily",name:"orders_daily",namespace:"legacy",node_type:"MaterializedView"},{catalog_id:"site-a",code_status:"SIGNED_VERIFIED",fqn:"mart.orders_revenue",health_score:null,hold:!1,id:"mart.orders_revenue",name:"orders_revenue",namespace:"mart",node_type:"MaterializedView"},{catalog_id:"site-a",fqn:"mart.orders_revenue_v1_lts",health_score:null,hold:!1,id:"mart.orders_revenue_v1_lts",name:"orders_revenue_v1_lts",namespace:"mart",node_type:"View"},{catalog_id:"site-a",fqn:"raw.orders",health_score:null,hold:!1,id:"raw.orders",name:"orders",namespace:"raw",node_type:"Table"}]},c6c5c8ae1a427d66:{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"1196534159253526980"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"1196534159253526980",fqn:"legacy.orders_daily",git_provenance:null,hold:!1,location:"s3://warehouse/legacy/orders_daily",preview:{columns:["day","orders","revenue"],elapsed_ms:45,row_count:3,rows:[{day:"2026-12-20",orders:2,revenue:1e3},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-18",orders:2,revenue:400}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":1196534159253527e3,type:"branch"}},refs:[{name:"main",snapshot_id:"1196534159253526980",type:"branch"}],schema:[{id:1,name:"day",required:!1,type:"string"},{id:2,name:"orders",required:!1,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:null,ref_types:{},refs:[],schema_id:0,sequence_number:1,signer:null,snapshot_id:"1929295194781465585",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"1","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"1334","total-position-deletes":"0","total-records":"1"},timestamp_ms:1797871453334},{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:"1929295194781465585",ref_types:{},refs:[],schema_id:0,sequence_number:2,signer:null,snapshot_id:"3894040580939780166",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"2","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"2668","total-position-deletes":"0","total-records":"2"},timestamp_ms:1797871453419},{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"append",parent_snapshot_id:"3894040580939780166",ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:3,signer:null,snapshot_id:"1196534159253526980",summary:{"added-data-files":"1","added-files-size":"1334","added-records":"1",operation:"append","total-data-files":"3","total-delete-files":"0","total-equality-deletes":"0","total-files-size":"4002","total-position-deletes":"0","total-records":"3"},timestamp_ms:1797871453491}]},c79ce1a7313499bc:{broken_event_id:null,checked_events:1,error:null,head_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",total_events:1,valid:!0},c98c3d84bb9f4635:{columns:["day","orders","revenue"],elapsed_ms:43,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},ca54ace437b2f4e8:{columns:["day","orders","revenue"],elapsed_ms:31,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},cac453091238b2ee:[{approvals:[],approvals_detail:[],author:"legacy-team",base_snapshots:{"legacy.orders_daily":"1196534159253526980"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"legacy.orders_daily",transitive_dependents:[]},branch_name:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",catalog_id:"site-a",created_at:"2026-12-21T16:44:17.621429600+00:00",description:"",diff_summary:{awaiting_review:[],code_diff:`--- /dev/null
+++ manifest.json
@@ -1,0 +1,11 @@
+{
+  "entrypoint": "query.sql",
+  "gates": [],
+  "inputs": {
+    "orders": "raw.orders"
+  },
+  "kind": "sql",
+  "name": "orders_daily",
+  "target": "legacy.orders_daily",
+  "version": "1.0.0"
+}

--- /dev/null
+++ query.sql
@@ -1,0 +1,1 @@
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:null,mode:"main_snapshot",note:"main has no code attached, so the branch is compared with main's rows as they are."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:0,head_rows:3,sample_added:[],sample_removed:[]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:17.621429600+00:00",git_commit_sha:null,git_ref:null,git_repo_id:null,head_snapshots:{"legacy.orders_daily":"7508402988301724742"},id:"c8efdaf5-241c-4718-863f-bf81c5daa132",merged_at:null,number:3,out_of_date:!1,status:"READY",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it",updated_at:"2026-12-21T16:44:17.621429600+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:17.945087100+00:00",id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",pr_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",started_at:"2026-12-21T16:44:17.872671900+00:00",status:"PASSED",summary_json:{guardrails_passed:!0,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"pr_3",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!1,status:"CHECKS_FAILING",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:11.774802+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:"2026-12-21T16:44:09.267114200+00:00",number:1,out_of_date:!1,status:"MERGED",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:09.267114200+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]}],d163f128476abf88:[{auto_backport:!0,backing_mode:"compat_view",catalog_id:"site-a",channel_name:"v1-lts",channel_tier:"LTS",consumer_progress_pct:33.3,consumers_dual_reading:1,consumers_migrated:1,consumers_on_lts:1,consumers_total:3,consumers_waived:0,created_at:"2026-12-21T16:44:02.318404500+00:00",days_to_sunset:161,iceberg_ref:"lts_v1",id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",last_published_at:"2026-12-21T16:44:02.318404500+00:00",last_published_snapshot_id:"183039448665007068",logical_asset:"mart.orders_revenue",migration_id:null,overdue:!1,pinned_bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",reads_24h:420,reads_total:420,schema_version:"1.0.0",sunset_at:"2027-06-01T00:00:00Z",sunset_policy:"WARN_ONLY",target_fqn:"mart.orders_revenue_v1_lts",traffic_progress_pct:50,updated_at:"2026-12-21T16:44:02.318404500+00:00"},{auto_backport:!1,backing_mode:"iceberg_branch",catalog_id:"site-a",channel_name:"v2-current",channel_tier:"CURRENT",consumer_progress_pct:100,consumers_dual_reading:0,consumers_migrated:0,consumers_on_lts:0,consumers_total:0,consumers_waived:0,created_at:"2026-12-21T16:44:02.326788600+00:00",days_to_sunset:null,iceberg_ref:"main",id:"3900454f-349d-4d61-9658-13240c66c49c",last_published_at:"2026-12-21T16:44:02.326788600+00:00",last_published_snapshot_id:"183039448665007068",logical_asset:"mart.orders_revenue",migration_id:null,overdue:!1,pinned_bundle_sha256:null,reads_24h:0,reads_total:0,schema_version:"2.0.0",sunset_at:null,sunset_policy:"WARN_ONLY",target_fqn:"mart.orders_revenue",traffic_progress_pct:100,updated_at:"2026-12-21T16:44:02.326788600+00:00"}],d164aeec074cd349:{edges:[{alias:"orders",edge_type:"input",from:"raw.orders",to:"mart.orders_revenue"}],nodes:[{catalog_id:"site-a",code_status:"SIGNED_VERIFIED",fqn:"mart.orders_revenue",health_score:null,hold:!1,id:"mart.orders_revenue",name:"orders_revenue",namespace:"mart",node_type:"MaterializedView"},{catalog_id:"site-a",fqn:"mart.orders_revenue_v1_lts",health_score:null,hold:!1,id:"mart.orders_revenue_v1_lts",name:"orders_revenue_v1_lts",namespace:"mart",node_type:"View"},{catalog_id:"site-a",fqn:"raw.orders",health_score:null,hold:!1,id:"raw.orders",name:"orders",namespace:"raw",node_type:"Table"}]},d4e15084a27591cf:{code:"FORBIDDEN",error:"Forbidden: self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR (require_independent_approver is enabled)"},d690cff7b0a9b524:{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:02.784555800+00:00",id:"46f5c1b0-dd6d-4d9a-b354-dabef5e2c51b",log_text:"Verified Ed25519 bundle signature: sha256=95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"2.0.0"},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.776258100+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.795690300+00:00",id:"94ba6697-8a28-4ad9-9e92-655799a252de",log_text:"Using branch build 'feat_v2_enrichment' (run_id=86f4d0e61560, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",kind:"sql",outputs:[{gate_failures:[],name:"orders_revenue",rows:3,sandbox_mode:null,snapshot_id:0x28e3f77612e88a00,target:"mart.orders_revenue",warning:null}],pins:{orders:3079398947281288e3,orders_revenue:0x28e3f77612e88a00},run_id:"86f4d0e61560",timings_ms:{"compute:orders_revenue":26,total:347,verify:8,"write:orders_revenue":258},version:"2.0.0",warnings:[]},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.795620900+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.795956500+00:00",id:"5929309c-1e11-4e28-a7f8-dc59fccc8f5e",log_text:"All manifest quality gates passed",name:"Run Manifest Quality Gates",output_json:{failures:[],outputs:[{gate_failures:[],rows:3,target:"mart.orders_revenue"}],passed:!0},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.795919300+00:00",status:"PASSED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:109,exit_code:0,finished_at:"2026-12-21T16:44:02.905797200+00:00",id:"3e9f0daa-2d93-448d-afdf-8eb3695b6d21",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=6)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"mart.orders_revenue":{added_sample:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],left_only_count:3,removed_sample:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}],right_only_count:3,symmetric_diff_count:6}},schema_diffs:{"mart.orders_revenue":{added_columns:[{data_type:"double",name:"avg_order_value",required:!1}],classification:"additive_nullable",has_any_changes:!0,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.796197400+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.906796100+00:00",id:"2280a624-b1aa-4267-bab2-44ea4936a6d3",log_text:"Guardrails passed; awaiting review: schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval; PR has 0 distinct approval(s), requires at least 1",name:"Evaluate Guardrails & Blast Radius",output_json:{awaiting_review:["schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval","PR has 0 distinct approval(s), requires at least 1"],blast_radius:{"mart.orders_revenue":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],root_fqn:"mart.orders_revenue",scheduled_pipelines_impacted:[],transitive_dependents:[]}},guardrails:{branch_age_hours:0,effective_policy:{id:"e711680e-00a0-4959-9948-fceac3076dcf",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!0,require_approvals:1,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!0,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"table:mart.orders_revenue",updated_at:"2026-12-21T16:44:00.831669200+00:00"},max_observed_row_delta_percent:0,passed:!1,policy_scope:"table:mart.orders_revenue",violations:[{message:"schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval",rule:"schema_change_policy",target:"mart.orders_revenue"},{message:"PR has 0 distinct approval(s), requires at least 1",rule:"require_approvals"}]}},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.906287600+00:00",status:"PASSED",step_index:4}],summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"},d6bf3a702fd75fee:{columns:["day","orders","revenue"],elapsed_ms:56,row_count:3,rows:[{day:"2026-12-20",orders:2,revenue:1e3},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-18",orders:2,revenue:400}]},d73b5a8c5277fbb9:{approvals:["data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:19.187302700+00:00",approver:"data-steward"}],author:"legacy-team",base_snapshots:{"legacy.orders_daily":"1196534159253526980"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"legacy.orders_daily",transitive_dependents:[]},branch_name:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",catalog_id:"site-a",created_at:"2026-12-21T16:44:17.621429600+00:00",description:"",diff_summary:{awaiting_review:[],code_diff:`--- /dev/null
+++ manifest.json
@@ -1,0 +1,11 @@
+{
+  "entrypoint": "query.sql",
+  "gates": [],
+  "inputs": {
+    "orders": "raw.orders"
+  },
+  "kind": "sql",
+  "name": "orders_daily",
+  "target": "legacy.orders_daily",
+  "version": "1.0.0"
+}

--- /dev/null
+++ query.sql
@@ -1,0 +1,1 @@
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:null,mode:"main_snapshot",note:"main has no code attached, so the branch is compared with main's rows as they are."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:0,head_rows:3,sample_added:[],sample_removed:[]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:17.621429600+00:00",git_commit_sha:null,git_ref:null,git_repo_id:null,head_snapshots:{"legacy.orders_daily":"7508402988301724742"},id:"c8efdaf5-241c-4718-863f-bf81c5daa132",merged_at:null,number:3,out_of_date:!1,status:"READY",targets:["legacy.orders_daily"],title:"Adopt legacy.orders_daily: attach the code that builds it",updated_at:"2026-12-21T16:44:19.187317700+00:00"},d8a47f26564c0150:[{action:"table.revert",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{hold:!1,reason:"Roll back v2.0.0: avg_order_value is not signed off by finance yet",reverted_to_snapshot_id:"183039448665007068",run_id:null},event_hash:"10639fc1491da3014b70ab5d45992b5c47985c8ec795a4b824aefc51b3772293",id:"f209951f-118d-4545-834e-b928e1b2910e",outcome:"SUCCESS",prev_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",resource_id:"mart.orders_revenue",resource_label:null,resource_type:"table",status_code:200,ts:"2026-12-21T16:44:11.513800800+00:00"},{action:"channel.backport",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{backport_id:"2f691758-a3ce-4b43-926d-a77d09d08347",status:"SUCCEEDED"},event_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",id:"67729ff1-442b-4916-a799-aa11e46a1742",outcome:"SUCCESS",prev_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",resource_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",resource_label:"channel mart.orders_revenue v1-lts",resource_type:"release_channel",status_code:200,ts:"2026-12-21T16:44:10.520412400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{branch:"feat_v2_enrichment",pr_number:1},event_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",id:"a7cb0b8c-bdda-4109-b66b-71490f60235c",outcome:"SUCCESS",prev_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:09.267700200+00:00"},{action:"pr.approve",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{approver:"data-steward",pr_number:1,status:"READY"},event_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",id:"2c8cbea5-7692-4dc3-bacb-f1ecdec4ac89",outcome:"SUCCESS",prev_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:08.121700200+00:00"},{action:"pr.approve",actor:"iceage-release-bot",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"FORBIDDEN",reason:"Forbidden: self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR (require_independent_approver is enabled)"},event_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",id:"d3e8189a-9c6a-4ab3-8e1f-2c0cba98c959",outcome:"DENIED",prev_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:403,ts:"2026-12-21T16:44:06.976502200+00:00"},{action:"branch.fast_forward",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:null,details_json:{code:"CONFLICT",reason:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},event_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",id:"c4fe9259-e286-4bdb-8abd-e67b4f44cf67",outcome:"DENIED",prev_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",resource_id:"mart.orders_revenue@hotfix_bad_nulls",resource_label:null,resource_type:"branch",status_code:409,ts:"2026-12-21T16:44:05.884842400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],da9e089310bbe7eb:{columns:["day","orders","revenue"],elapsed_ms:44,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},db08abeb7c6135c8:{columns:["day","orders","revenue"],elapsed_ms:54,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},dbde1b5820c590fb:{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:03.246964100+00:00",id:"e9dabb04-316d-4334-af67-69c1659b57a5",log_text:"Verified Ed25519 bundle signature: sha256=7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"1.0.1-hotfix-bad"},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.238683700+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:03.247220400+00:00",id:"94f2e639-6917-45de-9884-559799013d4d",log_text:"Using branch build 'hotfix_bad_nulls' (run_id=1ec97d026429, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",kind:"sql",outputs:[{gate_failures:["not_null(revenue)"],name:"orders_revenue",rows:3,sandbox_mode:null,snapshot_id:0x3a1f24c93b6e4200,target:"mart.orders_revenue",warning:null}],pins:{orders:3079398947281288e3,orders_revenue:0x3a1f24c93b6e4200},run_id:"1ec97d026429",timings_ms:{"compute:orders_revenue":21,total:261,verify:7,"write:orders_revenue":187},version:"1.0.1-hotfix-bad",warnings:[]},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247181700+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:1,finished_at:"2026-12-21T16:44:03.247455200+00:00",id:"cb5260c5-695d-419a-9172-94ce6a79efc6",log_text:'Quality gate failed: ["mart.orders_revenue: not_null(revenue)"]',name:"Run Manifest Quality Gates",output_json:{error:'Quality gate failed: ["mart.orders_revenue: not_null(revenue)"]'},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247430800+00:00",status:"FAILED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:87,exit_code:0,finished_at:"2026-12-21T16:44:03.334663100+00:00",id:"e129103d-8a5b-40ab-a0f4-074f8f2c3c97",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=6)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"mart.orders_revenue":{added_sample:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],left_only_count:3,removed_sample:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}],right_only_count:3,symmetric_diff_count:6}},schema_diffs:{"mart.orders_revenue":{added_columns:[],classification:"none",has_any_changes:!1,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.247651800+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:1,finished_at:"2026-12-21T16:44:03.335929300+00:00",id:"f585a83b-5b09-4d38-b4d8-d6c23e5d18b0",log_text:"Blocked by guardrails: quality gates failed: not_null(revenue)",name:"Evaluate Guardrails & Blast Radius",output_json:{error:"Blocked by guardrails: quality gates failed: not_null(revenue)"},run_id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",started_at:"2026-12-21T16:44:03.335575300+00:00",status:"FAILED",step_index:4}],summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"},dc0f9f71b8ab61c6:{broken_event_id:null,checked_events:6,error:null,head_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",total_events:6,valid:!0},e0446d7b586d936d:{backports:[],channel:{auto_backport:!1,backing_mode:"iceberg_branch",catalog_id:"site-a",channel_name:"v2-current",channel_tier:"CURRENT",consumer_progress_pct:100,consumers_dual_reading:0,consumers_migrated:0,consumers_on_lts:0,consumers_total:0,consumers_waived:0,created_at:"2026-12-21T16:44:02.326788600+00:00",days_to_sunset:null,iceberg_ref:"main",id:"3900454f-349d-4d61-9658-13240c66c49c",last_published_at:"2026-12-21T16:44:02.326788600+00:00",last_published_snapshot_id:"183039448665007068",logical_asset:"mart.orders_revenue",migration_id:null,overdue:!1,pinned_bundle_sha256:null,reads_24h:0,reads_total:0,schema_version:"2.0.0",sunset_at:null,sunset_policy:"WARN_ONLY",target_fqn:"mart.orders_revenue",traffic_progress_pct:100,updated_at:"2026-12-21T16:44:02.326788600+00:00"},consumers:[]},e32a7860ba6a903d:[{auto_backport:!0,backing_mode:"compat_view",catalog_id:"site-a",channel_name:"v1-lts",channel_tier:"LTS",consumer_progress_pct:33.3,consumers_dual_reading:1,consumers_migrated:1,consumers_on_lts:1,consumers_total:3,consumers_waived:0,created_at:"2026-12-21T16:44:02.318404500+00:00",days_to_sunset:161,iceberg_ref:"lts_v1",id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",last_published_at:"2026-12-21T16:44:10.519961100+00:00",last_published_snapshot_id:"2946470667725867682",latest_backport:{error:null,finished_at:"2026-12-21T16:44:10.519961100+00:00",id:"2f691758-a3ce-4b43-926d-a77d09d08347",source_channel_id:"3900454f-349d-4d61-9658-13240c66c49c",source_snapshot_id:"2946470667725867682",started_at:"2026-12-21T16:44:10.438077900+00:00",status:"SUCCEEDED",target_channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",target_snapshot_id:"2946470667725867682",trigger_kind:"manual"},logical_asset:"mart.orders_revenue",migration_id:null,overdue:!1,pinned_bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",reads_24h:420,reads_total:420,schema_version:"1.0.0",sunset_at:"2027-06-01T00:00:00Z",sunset_policy:"WARN_ONLY",target_fqn:"mart.orders_revenue_v1_lts",traffic_progress_pct:50,updated_at:"2026-12-21T16:44:10.519961100+00:00"},{auto_backport:!1,backing_mode:"iceberg_branch",catalog_id:"site-a",channel_name:"v2-current",channel_tier:"CURRENT",consumer_progress_pct:100,consumers_dual_reading:0,consumers_migrated:0,consumers_on_lts:0,consumers_total:0,consumers_waived:0,created_at:"2026-12-21T16:44:02.326788600+00:00",days_to_sunset:null,iceberg_ref:"main",id:"3900454f-349d-4d61-9658-13240c66c49c",last_published_at:"2026-12-21T16:44:02.326788600+00:00",last_published_snapshot_id:"183039448665007068",latest_backport:{error:null,finished_at:"2026-12-21T16:44:10.519961100+00:00",id:"2f691758-a3ce-4b43-926d-a77d09d08347",source_channel_id:"3900454f-349d-4d61-9658-13240c66c49c",source_snapshot_id:"2946470667725867682",started_at:"2026-12-21T16:44:10.438077900+00:00",status:"SUCCEEDED",target_channel_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",target_snapshot_id:"2946470667725867682",trigger_kind:"manual"},logical_asset:"mart.orders_revenue",migration_id:null,overdue:!1,pinned_bundle_sha256:null,reads_24h:0,reads_total:0,schema_version:"2.0.0",sunset_at:null,sunset_policy:"WARN_ONLY",target_fqn:"mart.orders_revenue",traffic_progress_pct:100,updated_at:"2026-12-21T16:44:02.326788600+00:00"}],e361a32638455f5a:{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:6,schema_id:0,snapshot_id:"3079398947281288314"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",git_provenance:null,hold:!1,location:"s3://warehouse/raw/orders",preview:{columns:["order_id","day","amount","region"],elapsed_ms:16,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":3079398947281288e3,type:"branch"}},refs:[{name:"main",snapshot_id:"3079398947281288314",type:"branch"}],schema:[{id:1,name:"order_id",required:!0,type:"long"},{id:2,name:"day",required:!0,type:"string"},{id:3,name:"amount",required:!0,type:"double"},{id:4,name:"region",required:!0,type:"string"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"overwrite",parent_snapshot_id:null,ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:1,signer:null,snapshot_id:"3079398947281288314",summary:{"added-data-files":"1","added-records":"6",operation:"overwrite","total-data-files":"1","total-records":"6"},timestamp_ms:1797871441723}]},e6f4c943e94497ef:{code:"NOT_FOUND",error:'Health record for "mart.orders_revenue_v1_lts" not found'},e8810b87ee2d7025:{code:"NOT_FOUND",error:'Health record for "raw.orders" not found'},e8de72450eeb64f8:{active_code_status:"UNMANAGED_WRITE",active_files:{},active_manifest:null,active_signer:null,active_source:null,asset_kind:"table",branch_summaries:[{channel_tier:"CURRENT",code_status:"UNMANAGED_WRITE",code_version:null,max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:6,schema_id:0,snapshot_id:"3079398947281288314"}],catalog_id:"site-a",cron_status:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",git_provenance:null,hold:!1,location:"s3://warehouse/raw/orders",preview:{columns:["order_id","day","amount","region"],elapsed_ms:17,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{main:{"snapshot-id":3079398947281288e3,type:"branch"}},refs:[{name:"main",snapshot_id:"3079398947281288314",type:"branch"}],schema:[{id:1,name:"order_id",required:!0,type:"long"},{id:2,name:"day",required:!0,type:"string"},{id:3,name:"amount",required:!0,type:"double"},{id:4,name:"region",required:!0,type:"string"}],snapshots:[{bundle_sha256:null,code_status:"UNMANAGED_WRITE",entrypoint_preview:null,git_provenance:null,has_puffin_stats:!1,manifest:null,operation:"overwrite",parent_snapshot_id:null,ref_types:{main:"branch"},refs:["main"],schema_id:0,sequence_number:1,signer:null,snapshot_id:"3079398947281288314",summary:{"added-data-files":"1","added-records":"6",operation:"overwrite","total-data-files":"1","total-records":"6"},timestamp_ms:1797871441723}]},ecd68957aa058e39:[{approvals:[],approvals_detail:[],author:"hotfix-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"hotfix_bad_nulls",bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.929553600+00:00",description:"Demonstrates IceAge branch quarantine: introduces NULL revenue rows and is automatically blocked by not_null(revenue) quality gate.",diff_summary:{awaiting_review:["PR has 0 distinct approval(s), requires at least 1"],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "1.0.1-hotfix-bad"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!1,violations:["quality gates failed: not_null(revenue)","PR has 0 distinct approval(s), requires at least 1"],warnings:["mart.orders_revenue: not_null(revenue)"]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{day:"2026-12-18",orders:2,revenue:null},{day:"2026-12-19",orders:2,revenue:null},{day:"2026-12-20",orders:2,revenue:null}],sample_removed:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[],weakened_checks:[]},expires_at:"2026-12-22T16:44:02.929553600+00:00",git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"4188106625181958890"},id:"7e9b40d6-4485-4597-82cb-5f543c24473c",merged_at:null,number:2,out_of_date:!0,status:"OUT_OF_DATE",targets:["mart.orders_revenue"],title:"hotfix(mart.orders_revenue): broken revenue null cast [QUARANTINED]",updated_at:"2026-12-21T16:44:09.486516500+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:"2026-12-21T16:44:09.267114200+00:00",number:1,out_of_date:!1,status:"MERGED",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:09.267114200+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]}],ed5f94bb34e7a21c:{finished_at:"2026-12-21T16:44:17.945087100+00:00",id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",pr_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",started_at:"2026-12-21T16:44:17.872671900+00:00",status:"PASSED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:17.881062700+00:00",id:"baa3e786-bfd3-4aa7-8b66-66a3729cd7ec",log_text:"Verified Ed25519 bundle signature: sha256=5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"1.0.0"},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.872796300+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.881417400+00:00",id:"f441ffb3-e65a-4c22-89f1-4547663d123f",log_text:"Using branch build 'pr_3' (run_id=20ff28a556bf, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"pr_3",bundle_sha256:"5bf030e3271f3668a45968b68918886d9025271ec9a81bdaec18014847adc5da",kind:"sql",outputs:[{gate_failures:[],name:"orders_daily",rows:3,sandbox_mode:null,snapshot_id:7508402988301725e3,target:"legacy.orders_daily",warning:null}],pins:{orders:3079398947281288e3,orders_daily:7508402988301725e3},run_id:"20ff28a556bf",timings_ms:{"compute:orders_daily":40,total:210,verify:8,"write:orders_daily":156},version:"1.0.0",warnings:[]},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881381400+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.881573900+00:00",id:"83b6c349-31d3-4db3-9032-4b86e2936fff",log_text:"All manifest quality gates passed",name:"Run Manifest Quality Gates",output_json:{failures:[],outputs:[{gate_failures:[],rows:3,target:"legacy.orders_daily"}],passed:!0},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881555300+00:00",status:"PASSED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:62,exit_code:0,finished_at:"2026-12-21T16:44:17.943941900+00:00",id:"e416b96b-62b7-4112-bf43-8de66ed7c487",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=0)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"legacy.orders_daily":{added_sample:[],left_only_count:0,removed_sample:[],right_only_count:0,symmetric_diff_count:0}},schema_diffs:{"legacy.orders_daily":{added_columns:[],classification:"none",has_any_changes:!1,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.881728200+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:17.944749100+00:00",id:"2e09918d-0658-465c-b24f-711225eb4494",log_text:"All guardrails passed",name:"Evaluate Guardrails & Blast Radius",output_json:{awaiting_review:[],blast_radius:{"legacy.orders_daily":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],root_fqn:"legacy.orders_daily",scheduled_pipelines_impacted:[],transitive_dependents:[]}},guardrails:{branch_age_hours:0,effective_policy:{id:"guardrail-global",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!1,require_approvals:0,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!1,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"global",updated_at:"2026-12-21T16:43:58.758968700+00:00"},max_observed_row_delta_percent:0,passed:!0,policy_scope:"global",violations:[]}},run_id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",started_at:"2026-12-21T16:44:17.944326400+00:00",status:"PASSED",step_index:4}],summary_json:{guardrails_passed:!0,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"pr_3",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"},ee416907fa499e7b:[{action:"branch.fast_forward",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:null,details_json:{code:"CONFLICT",reason:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},event_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",id:"c4fe9259-e286-4bdb-8abd-e67b4f44cf67",outcome:"DENIED",prev_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",resource_id:"mart.orders_revenue@hotfix_bad_nulls",resource_label:null,resource_type:"branch",status_code:409,ts:"2026-12-21T16:44:05.884842400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],ee95043b818e9949:[{actions:[{description:"Compile dbt project models and evaluate dbt schema tests against LakeSail/Iceberg or static/sample validation",inputs_schema:{project_dir:"string",select:"string",target_profile:"string",use_dbt_cli:"boolean"},name:"compile_and_test"},{description:"Package compiled dbt model SQL, lineage inputs, and quality gates into an IceAge manifest patch and bundle payload for a Data PR",inputs_schema:{project_dir:"string",schedule:"string",select:"string",target_table:"string",use_dbt_cli:"boolean"},name:"run_model_pr"},{description:"Verify dbt-iceage plugin readiness, project discovery, and optional dbt CLI availability",inputs_schema:{project_dir:"string"},name:"health_check"}],capabilities:["workflow_action","quality_check","table_transform"],description:"Run dbt models and schema tests and register compiled SQL, lineage, and gates into IceAge Data PRs",enabled:!0,entrypoint:"./run.py",id:"dbt-iceage",kind:"cli_jsonrpc",name:"dbt Adapter for IceAge",version:"0.1.0"}],f05341ecab7a89c0:{exported_at:"2026-12-21T16:44:09.589523300+00:00",files:{"SECRETS_TEMPLATE.env.example":`# IceAge GitOps Secrets Template
# Populate these environment variables before running \`iceage gitops import\`.
# NEVER commit real secret values to Git.

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY=

# Secret value for secret_access_key
ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY=

`,"iceage-deployment.yaml":`version: 1
exported_at: 2026-12-21T16:44:09.589523300+00:00
catalogs:
- id: site-a
  name: site-a (MinIO warehouse + LakeSail)
  uri: http://127.0.0.1:18181
  warehouse: s3://warehouse/
  storage_route_id: route-warehouse
  sail_remote: sc://127.0.0.1:15051
  auth_type: none
  auth_config_json: {}
  is_default: true
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: site-b
  name: site-b (MinIO othersite)
  uri: http://127.0.0.1:18182
  warehouse: s3://othersite/
  storage_route_id: route-othersite
  sail_remote: null
  auth_type: none
  auth_config_json: {}
  is_default: false
  created_at: 2026-12-21T16:43:58.758968700+00:00
storage_routes:
- id: route-othersite
  name: minio-othersite
  scheme: s3
  prefix: s3://othersite/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: othersite
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-warehouse
  name: minio-warehouse
  scheme: s3
  prefix: s3://warehouse/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: warehouse
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
- id: route-jobs
  name: minio-jobs
  scheme: s3
  prefix: s3://jobs/
  provider: minio
  config_json:
    allow_http: true
    bucket_name: jobs
    endpoint: http://127.0.0.1:19000
    path_style: true
    region: us-east-1
  credentials_json:
    access_key_id: admin
    secret_access_key: \${ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY}
  created_at: 2026-12-21T16:43:58.758968700+00:00
guardrails:
- id: guardrail-global
  scope: global
  require_signed_bundle: true
  require_active_signer: false
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 0
  require_independent_approver: false
  updated_at: 2026-12-21T16:43:58.758968700+00:00
- id: e711680e-00a0-4959-9948-fceac3076dcf
  scope: table:mart.orders_revenue
  require_signed_bundle: true
  require_active_signer: true
  require_gates_pass: true
  schema_change_policy: require_approval
  max_row_delta_percent: null
  require_git_clean: false
  max_branch_age_hours: 24
  require_approvals: 1
  require_independent_approver: true
  updated_at: 2026-12-21T16:44:00.831669200+00:00
hooks: []
integrations: []
migrations: []
release_channels:
- id: 3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v1-lts
  channel_tier: LTS
  backing_mode: compat_view
  target_fqn: mart.orders_revenue_v1_lts
  iceberg_ref: lts_v1
  schema_version: 1.0.0
  pinned_bundle_sha256: 62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7
  migration_id: null
  auto_backport: true
  sunset_at: 2027-06-01T00:00:00Z
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.318404500+00:00
  created_at: 2026-12-21T16:44:02.318404500+00:00
  updated_at: 2026-12-21T16:44:02.318404500+00:00
- id: 3900454f-349d-4d61-9658-13240c66c49c
  catalog_id: site-a
  logical_asset: mart.orders_revenue
  channel_name: v2-current
  channel_tier: CURRENT
  backing_mode: iceberg_branch
  target_fqn: mart.orders_revenue
  iceberg_ref: main
  schema_version: 2.0.0
  pinned_bundle_sha256: null
  migration_id: null
  auto_backport: false
  sunset_at: null
  sunset_policy: WARN_ONLY
  last_published_snapshot_id: '183039448665007068'
  last_published_at: 2026-12-21T16:44:02.326788600+00:00
  created_at: 2026-12-21T16:44:02.326788600+00:00
  updated_at: 2026-12-21T16:44:02.326788600+00:00
webhooks: []
role_bindings: []
trusted_keys:
- key_id: b21c5f5a88a5a326
  public_key_hex: b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678
  label: iceage-release-bot
  owner: [email redacted]
  status: ACTIVE
  created_at: 2026-12-21T16:44:00.707491100+00:00
  rotated_at: null
  revoked_at: null
  reason: null
  provider: local_ed25519
  algorithm: ed25519
  provider_config: {}
`,"inventory/table-refs.yaml":`exported_at: 2026-12-21T16:44:09.589523300+00:00
tables:
  site-a/mart.orders_revenue:
    hotfix_bad_nulls:
      snapshot-id: 4188106625181958890
      type: branch
    lts_v1:
      snapshot-id: 183039448665007068
      type: branch
    main:
      snapshot-id: 2946470667725867682
      type: branch
    release_v1_0:
      snapshot-id: 183039448665007068
      type: tag
  site-a/raw.orders:
    main:
      snapshot-id: 3079398947281288314
      type: branch
`,"manifests/site-a/mart.orders_revenue.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "2.0.0"
}`,"workflows/iceage-data-ci.yaml":`name: iceage-data-ci
on:
  pull_request: {}
  push:
    branches: [main]
  integration: {}
  manual: {}
jobs:
  validate_and_diff:
    steps:
      - name: Verify Bundle Signature & Keyring
        uses: iceage/verify-signature@v1
      - name: Build on Ephemeral Iceberg Branch
        uses: iceage/build-branch@v1
      - name: Run Manifest Quality Gates
        uses: iceage/quality-gates@v1
      - name: Compute Schema & Row Diff (EXCEPT ALL)
        uses: iceage/diff-branch@v1
      - name: Evaluate Guardrails & Blast Radius
        uses: iceage/evaluate-guardrails@v1
`},secret_placeholders:["ICEAGE_SECRET_ROUTE_ROUTE_JOBS_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_OTHERSITE_SECRET_ACCESS_KEY","ICEAGE_SECRET_ROUTE_ROUTE_WAREHOUSE_SECRET_ACCESS_KEY"],summary:{catalogs:2,guardrails:2,hooks:0,integrations:0,manifests:1,migrations:0,release_channels:2,role_bindings:0,secret_placeholders:3,storage_routes:3,trusted_keys:1,webhooks:0,workflows:1}},f1b160f554ae1858:{catalog_id:"site-a",namespaces:[{assets:[{asset_kind:"table",branches:["main"],code_kind:null,code_status:"UNMANAGED_WRITE",code_version:null,current_snapshot_id:"1196534159253526980",fqn:"legacy.orders_daily",health_score:null,hold:!1,name:"orders_daily",namespace:"legacy",snapshot_count:3,total_records:3}],namespace:"legacy"},{assets:[{asset_kind:"mv",branches:["hotfix_bad_nulls","lts_v1","main","release_v1_0"],code_kind:"sql",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",health_score:null,hold:!1,name:"orders_revenue",namespace:"mart",snapshot_count:3,total_records:3},{asset_kind:"view",branches:[],code_kind:null,code_status:"NONE",code_version:null,current_snapshot_id:null,fqn:"mart.orders_revenue_v1_lts",health_score:null,hold:!1,name:"orders_revenue_v1_lts",namespace:"mart",snapshot_count:0,total_records:null}],namespace:"mart"},{assets:[{asset_kind:"table",branches:["main"],code_kind:null,code_status:"UNMANAGED_WRITE",code_version:null,current_snapshot_id:"3079398947281288314",fqn:"raw.orders",health_score:null,hold:!1,name:"orders",namespace:"raw",snapshot_count:1,total_records:6}],namespace:"raw"}]},f2306d5238a1d114:{broken_event_id:null,checked_events:7,error:null,head_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",total_events:7,valid:!0},f2761180cbdfe3d1:{active_code_status:"NONE",active_files:{},active_manifest:null,active_signer:null,active_source:"SELECT `day` , `orders` , `revenue` FROM mart . orders_revenue ",asset_kind:"view",branch_summaries:[],catalog_id:"site-a",cron_status:null,current_snapshot_id:null,fqn:"mart.orders_revenue_v1_lts",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue_v1_lts",preview:null,properties:{},raw_refs:{},refs:[],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[]},f4e2faa6220c88a7:[{action:"channel.backport",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{backport_id:"2f691758-a3ce-4b43-926d-a77d09d08347",status:"SUCCEEDED"},event_hash:"0e60d7f76a7e58209cb270c31ed069a8d44476794640ff9772d3412906947470",id:"67729ff1-442b-4916-a799-aa11e46a1742",outcome:"SUCCESS",prev_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",resource_id:"3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8",resource_label:"channel mart.orders_revenue v1-lts",resource_type:"release_channel",status_code:200,ts:"2026-12-21T16:44:10.520412400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{branch:"feat_v2_enrichment",pr_number:1},event_hash:"6b38ab02ea7bb1873d9740262d8f8db42fc27a7bbc2a6ea7831e49687c85acbf",id:"a7cb0b8c-bdda-4109-b66b-71490f60235c",outcome:"SUCCESS",prev_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:09.267700200+00:00"},{action:"pr.approve",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:"site-a",details_json:{approver:"data-steward",pr_number:1,status:"READY"},event_hash:"02d50a753f0b658a81fa142c3ef19bdbbea78829994e4921895c439803a08f56",id:"2c8cbea5-7692-4dc3-bacb-f1ecdec4ac89",outcome:"SUCCESS",prev_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:200,ts:"2026-12-21T16:44:08.121700200+00:00"},{action:"pr.approve",actor:"iceage-release-bot",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"FORBIDDEN",reason:"Forbidden: self-approval forbidden: PR #1 author 'iceage-release-bot' cannot approve their own PR (require_independent_approver is enabled)"},event_hash:"48915eb178a5b35b56cad7014ded0d35c6b08d58fcb0ff0fa3f4cfa3d9625fdc",id:"d3e8189a-9c6a-4ab3-8e1f-2c0cba98c959",outcome:"DENIED",prev_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",resource_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",resource_label:"PR #1",resource_type:"pull_request",status_code:403,ts:"2026-12-21T16:44:06.976502200+00:00"},{action:"branch.fast_forward",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:null,details_json:{code:"CONFLICT",reason:"Conflict: branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply"},event_hash:"e1324f1f80d802c2728bf36df97d1c2b4a77b30b60afc59ce3b22f152efb8cce",id:"c4fe9259-e286-4bdb-8abd-e67b4f44cf67",outcome:"DENIED",prev_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",resource_id:"mart.orders_revenue@hotfix_bad_nulls",resource_label:null,resource_type:"branch",status_code:409,ts:"2026-12-21T16:44:05.884842400+00:00"},{action:"pr.merge",actor:"data-steward",actor_role:"approver",auth_method:"dev_header",catalog_id:null,details_json:{code:"GUARDRAIL_BLOCKED",reason:"Blocked by guardrails: quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1"},event_hash:"b55c010ea2af3819620df7c7155afa84639f24f8dcc2e767de699d840ecfce24",id:"4d6c0319-09cf-4d67-a42b-f74e81ca47fa",outcome:"DENIED",prev_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",resource_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",resource_label:"PR #2",resource_type:"pull_request",status_code:422,ts:"2026-12-21T16:44:04.746464600+00:00"},{action:"demo.seed_multibranch",actor:"local-dev",actor_role:"admin",auth_method:"dev_default",catalog_id:"site-a",details_json:{branches:["main","lts_v1","release_v1_0","feat_v2_enrichment","hotfix_bad_nulls"],channels:["mart.orders_revenue:v1-lts","mart.orders_revenue:v2-current"],prs_count:2,target_table:"mart.orders_revenue"},event_hash:"490b6ce28495a96485ebb83a0d23bc3c63236ad6a0b3b7e802b57f70e4ec720f",id:"03e4454e-b281-475f-86fd-db482ed958c5",outcome:"SUCCESS",prev_hash:"GENESIS",resource_id:"site-a",resource_label:null,resource_type:"catalog",status_code:200,ts:"2026-12-21T16:44:03.344742100+00:00"}],f58ea70ffe465501:[{algorithm:"ed25519",created_at:"2026-12-21T16:44:00.707491100+00:00",key_id:"b21c5f5a88a5a326",label:"iceage-release-bot",owner:"[email redacted]",provider:"local_ed25519",provider_config:{},public_key_hex:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",reason:null,revoked_at:null,rotated_at:null,status:"ACTIVE"}],f5f601586348141c:{edges:[],nodes:[]},f728e62ea2ec2757:[{finished_at:"2026-12-21T16:44:17.945087100+00:00",id:"cb121e92-6ca0-4db6-8ee8-1b519d041b58",pr_id:"c8efdaf5-241c-4718-863f-bf81c5daa132",started_at:"2026-12-21T16:44:17.872671900+00:00",status:"PASSED",summary_json:{guardrails_passed:!0,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"pr_3",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"},{finished_at:"2026-12-21T16:44:03.336106900+00:00",id:"7dde5584-4787-4ee3-9d66-42f7061d29c2",pr_id:"7e9b40d6-4485-4597-82cb-5f543c24473c",started_at:"2026-12-21T16:44:03.238564900+00:00",status:"FAILED",summary_json:{guardrails_passed:!1,steps_failed:2,steps_passed:3,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"hotfix_bad_nulls",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"},{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}],f88afe7edfa0e0f9:{auth_method:"dev_header",permissions:{admin:!1,approve_or_merge:!0,read:!0,write_data:!0},role:"approver",subject:"iceage-release-bot",token_id:null},f9e1813205d07b32:{active_code_status:"SIGNED_VERIFIED",active_files:{"manifest.json":`{
  "entrypoint": "query.sql",
  "gates": [
    {
      "check": "not_null",
      "column": "revenue"
    },
    {
      "check": "min_rows",
      "value": 1
    }
  ],
  "inputs": {
    "orders": "raw.orders"
  },
  "kind": "sql",
  "name": "orders_revenue",
  "schedule": "cron(*/10 * * * ? *)",
  "target": "mart.orders_revenue",
  "version": "1.0.0"
}`,"query.sql":"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day"},active_manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},active_signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",active_source:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",asset_kind:"mv",branch_summaries:[{channel_tier:"CURRENT",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"main",ref_type:"branch",role:"production",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:"LTS",code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"lts_v1",ref_type:"branch",role:"lts",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.0",max_ref_age_ms:null,name:"release_v1_0",ref_type:"tag",role:"release_tag",row_count:3,schema_id:0,snapshot_id:"183039448665007068"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"2.0.0",max_ref_age_ms:null,name:"feat_v2_enrichment",ref_type:"branch",role:"candidate",row_count:3,schema_id:1,snapshot_id:"2946470667725867682"},{channel_tier:null,code_status:"SIGNED_VERIFIED",code_version:"1.0.1-hotfix-bad",max_ref_age_ms:null,name:"hotfix_bad_nulls",ref_type:"branch",role:"quarantined",row_count:3,schema_id:0,snapshot_id:"4188106625181958890"}],catalog_id:"site-a",cron_status:{held:!1,is_due:!1,last_run:"2026-12-21T16:44:01.944+00:00",next_fire:"2026-12-21T16:50:00+00:00",schedule:"cron(*/10 * * * ? *)"},current_snapshot_id:"183039448665007068",fqn:"mart.orders_revenue",git_provenance:null,hold:!1,location:"s3://warehouse/mart/orders_revenue",preview:{columns:["day","orders","revenue"],elapsed_ms:21,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},properties:{"write.parquet.compression-codec":"zstd"},raw_refs:{feat_v2_enrichment:{"snapshot-id":0x28e3f77612e88a00,type:"branch"},hotfix_bad_nulls:{"snapshot-id":0x3a1f24c93b6e4200,type:"branch"},lts_v1:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},main:{"snapshot-id":0x28a4968a58fa3e0,type:"branch"},release_v1_0:{"snapshot-id":0x28a4968a58fa3e0,type:"tag"}},refs:[{name:"feat_v2_enrichment",snapshot_id:"2946470667725867682",type:"branch"},{name:"hotfix_bad_nulls",snapshot_id:"4188106625181958890",type:"branch"},{name:"lts_v1",snapshot_id:"183039448665007068",type:"branch"},{name:"main",snapshot_id:"183039448665007068",type:"branch"},{name:"release_v1_0",snapshot_id:"183039448665007068",type:"tag"}],schema:[{id:1,name:"day",required:!0,type:"string"},{id:2,name:"orders",required:!0,type:"long"},{id:3,name:"revenue",required:!1,type:"double"}],snapshots:[{bundle_sha256:"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.0"},operation:"overwrite",parent_snapshot_id:null,ref_types:{lts_v1:"branch",main:"branch",release_v1_0:"tag"},refs:["lts_v1","main","release_v1_0"],schema_id:0,sequence_number:1,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"183039448665007068",summary:{"added-data-files":"1","added-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"62a83f1ad468b2e93799588d522cc76b718f3dbfb41b7f4773331a3cb4592bf7","table-code.version":"1.0.0","total-data-files":"1","total-records":"3"},timestamp_ms:1797871441944},{bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"2.0.0"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{feat_v2_enrichment:"branch"},refs:["feat_v2_enrichment"],schema_id:1,sequence_number:2,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"2946470667725867682",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085","table-code.version":"2.0.0","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871442542},{bundle_sha256:"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f",code_status:"SIGNED_VERIFIED",entrypoint_preview:"SELECT day, COUNT(*) AS orders, CAST(NULL AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day",git_provenance:null,has_puffin_stats:!0,manifest:{after:[],entrypoint:"query.sql",gates:[{check:"not_null",column:"revenue"},{check:"min_rows",value:1}],git:null,inputs:{orders:"raw.orders"},kind:"sql",migration:null,name:"orders_revenue",output_schema:{},outputs:[],protocol:"arrow",runtime:null,schedule:"cron(*/10 * * * ? *)",schema_contract:null,target:"mart.orders_revenue",triggers:null,version:"1.0.1-hotfix-bad"},operation:"overwrite",parent_snapshot_id:"183039448665007068",ref_types:{hotfix_bad_nulls:"branch"},refs:["hotfix_bad_nulls"],schema_id:0,sequence_number:3,signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",snapshot_id:"4188106625181958890",summary:{"added-data-files":"1","added-records":"3","deleted-data-files":"1","deleted-records":"3",operation:"overwrite","table-code.inputs":'{"orders":3079398947281288314}',"table-code.sha256":"7a219dea3e2860566ed9537a88aa006bdda95b20c0fbf9e3e87987e8e869d85f","table-code.version":"1.0.1-hotfix-bad","total-data-files":"1","total-delete-files":"0","total-records":"3"},timestamp_ms:1797871443069}]},fa6fdc04b7c1c6ea:{columns:["order_id","day","amount","region"],elapsed_ms:30,row_count:6,rows:[{amount:120,day:"2026-12-18",order_id:1001,region:"us-east"},{amount:280,day:"2026-12-18",order_id:1002,region:"eu-west"},{amount:450,day:"2026-12-19",order_id:1003,region:"us-east"},{amount:150,day:"2026-12-19",order_id:1004,region:"ap-south"},{amount:620,day:"2026-12-20",order_id:1005,region:"us-west"},{amount:380,day:"2026-12-20",order_id:1006,region:"eu-west"}]},fae341e6dce2385f:{auth_mode:"dev_header",bootstrap_admin_token_configured:!1,db_backend:{backend:"sqlite",configured:!0,ha_ready:!1,notes:"Using the embedded SQLite state store (.iceage/state.db). Run a single IceAge replica."},github_sso_configured:!1,oidc_client_id:null,oidc_configured:!1,oidc_issuer:null},fdb10c53eeceff67:{approvals:["release-reviewer","data-steward"],approvals_detail:[{approved_at:"2026-12-21T16:44:02.918668700+00:00",approver:"release-reviewer"},{approved_at:"2026-12-21T16:44:08.120788700+00:00",approver:"data-steward"}],author:"iceage-release-bot",base_snapshots:{"mart.orders_revenue":"183039448665007068"},blast_radius:{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],scheduled_pipelines_impacted:[],target:"mart.orders_revenue",transitive_dependents:[]},branch_name:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",catalog_id:"site-a",created_at:"2026-12-21T16:44:02.337339600+00:00",description:"Adds nullable avg_order_value metric on ephemeral branch feat_v2_enrichment while keeping v1-lts compat view intact.",diff_summary:{awaiting_review:[],code_diff:`--- a/manifest.json
+++ b/manifest.json
@@ -1,21 +1,21 @@
 {
   "entrypoint": "query.sql",
   "gates": [
     {
       "check": "not_null",
       "column": "revenue"
     },
     {
       "check": "min_rows",
       "value": 1
     }
   ],
   "inputs": {
     "orders": "raw.orders"
   },
   "kind": "sql",
   "name": "orders_revenue",
   "schedule": "cron(*/10 * * * ? *)",
   "target": "mart.orders_revenue",
-  "version": "1.0.0"
+  "version": "2.0.0"
 }

--- a/query.sql
+++ b/query.sql
@@ -1,1 +1,1 @@
-SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue FROM {{orders}} GROUP BY day ORDER BY day
+SELECT day, COUNT(*) AS orders, CAST(SUM(amount) AS DOUBLE) AS revenue, CAST(ROUND(SUM(amount) / COUNT(*), 2) AS DOUBLE) AS avg_order_value FROM {{orders}} GROUP BY day ORDER BY day
`,comparison:{candidate_inputs:{orders:"3079398947281288314"},control_snapshot_id:null,main_inputs:{orders:"3079398947281288314"},mode:"main_snapshot",note:"main was built from the same input snapshots, so the row diff shows only the effect of the code change."},guardrail_verdict:{passed:!0,violations:[],warnings:[]},row_diff:{base_rows:3,delta_percent:0,except_all_count:6,head_rows:3,sample_added:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],sample_removed:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}]},schema_diff:[{after_type:"double",before_type:null,breaking:!1,change:"added",column:"avg_order_value"}],weakened_checks:[]},expires_at:null,git_commit_sha:null,git_ref:"main",git_repo_id:"22e8b708-13dc-4059-acc9-16986a622957",head_snapshots:{"mart.orders_revenue":"2946470667725867682"},id:"396035fa-fc94-414c-8a36-f883fd51d4cb",merged_at:"2026-12-21T16:44:09.267114200+00:00",number:1,out_of_date:!1,status:"MERGED",targets:["mart.orders_revenue"],title:"feat(mart.orders_revenue): v2.0.0 add avg_order_value enrichment",updated_at:"2026-12-21T16:44:09.267114200+00:00",workflow_runs:[{finished_at:"2026-12-21T16:44:02.907196100+00:00",id:"a5a925af-94a4-4993-b474-29bcadda34fd",pr_id:"396035fa-fc94-414c-8a36-f883fd51d4cb",started_at:"2026-12-21T16:44:02.776140100+00:00",status:"PASSED",steps:[{action_type:"iceage/verify-signature@v1",duration_ms:8,exit_code:0,finished_at:"2026-12-21T16:44:02.784555800+00:00",id:"46f5c1b0-dd6d-4d9a-b354-dabef5e2c51b",log_text:"Verified Ed25519 bundle signature: sha256=95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085, signer=b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678, status=ACTIVE",name:"Verify Bundle Signature & Keyring",output_json:{key_status:"ACTIVE",kind:"sql",signer:"b21c5f5a88a5a326099b5b754cbffd4dd6d8966bd997928ac3c5c301702e8678",version:"2.0.0"},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.776258100+00:00",status:"PASSED",step_index:0},{action_type:"iceage/build-branch@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.795690300+00:00",id:"94ba6697-8a28-4ad9-9e92-655799a252de",log_text:"Using branch build 'feat_v2_enrichment' (run_id=86f4d0e61560, outputs=1)",name:"Build on Ephemeral Iceberg Branch",output_json:{branch:"feat_v2_enrichment",bundle_sha256:"95a8952961e39e7a41a3bf6d60fcdbe37825627ff3407923ebf8a7ba124a4085",kind:"sql",outputs:[{gate_failures:[],name:"orders_revenue",rows:3,sandbox_mode:null,snapshot_id:0x28e3f77612e88a00,target:"mart.orders_revenue",warning:null}],pins:{orders:3079398947281288e3,orders_revenue:0x28e3f77612e88a00},run_id:"86f4d0e61560",timings_ms:{"compute:orders_revenue":26,total:347,verify:8,"write:orders_revenue":258},version:"2.0.0",warnings:[]},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.795620900+00:00",status:"PASSED",step_index:1},{action_type:"iceage/quality-gates@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.795956500+00:00",id:"5929309c-1e11-4e28-a7f8-dc59fccc8f5e",log_text:"All manifest quality gates passed",name:"Run Manifest Quality Gates",output_json:{failures:[],outputs:[{gate_failures:[],rows:3,target:"mart.orders_revenue"}],passed:!0},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.795919300+00:00",status:"PASSED",step_index:2},{action_type:"iceage/diff-branch@v1",duration_ms:109,exit_code:0,finished_at:"2026-12-21T16:44:02.905797200+00:00",id:"3e9f0daa-2d93-448d-afdf-8eb3695b6d21",log_text:"Computed schema & row diffs across 1 target(s) (symmetric_diff_rows=6)",name:"Compute Schema & Row Diff (EXCEPT ALL)",output_json:{row_diffs:{"mart.orders_revenue":{added_sample:[{avg_order_value:200,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:300,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:500,day:"2026-12-20",orders:2,revenue:1e3}],left_only_count:3,removed_sample:[{avg_order_value:null,day:"2026-12-18",orders:2,revenue:400},{avg_order_value:null,day:"2026-12-19",orders:2,revenue:600},{avg_order_value:null,day:"2026-12-20",orders:2,revenue:1e3}],right_only_count:3,symmetric_diff_count:6}},schema_diffs:{"mart.orders_revenue":{added_columns:[{data_type:"double",name:"avg_order_value",required:!1}],classification:"additive_nullable",has_any_changes:!0,has_breaking_changes:!1,nullability_tightened:[],removed_columns:[],renamed_candidates:[],type_changes:[]}}},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.796197400+00:00",status:"PASSED",step_index:3},{action_type:"iceage/evaluate-guardrails@v1",duration_ms:0,exit_code:0,finished_at:"2026-12-21T16:44:02.906796100+00:00",id:"2280a624-b1aa-4267-bab2-44ea4936a6d3",log_text:"Guardrails passed; awaiting review: schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval; PR has 0 distinct approval(s), requires at least 1",name:"Evaluate Guardrails & Blast Radius",output_json:{awaiting_review:["schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval","PR has 0 distinct approval(s), requires at least 1"],blast_radius:{"mart.orders_revenue":{affected_catalogs:[],affected_schemas:[],affected_views:[],direct_dependents:[],held_tables:[],root_fqn:"mart.orders_revenue",scheduled_pipelines_impacted:[],transitive_dependents:[]}},guardrails:{branch_age_hours:0,effective_policy:{id:"e711680e-00a0-4959-9948-fceac3076dcf",max_branch_age_hours:24,max_row_delta_percent:null,require_active_signer:!0,require_approvals:1,require_gates_pass:!0,require_git_clean:!1,require_independent_approver:!0,require_signed_bundle:!0,schema_change_policy:"require_approval",scope:"table:mart.orders_revenue",updated_at:"2026-12-21T16:44:00.831669200+00:00"},max_observed_row_delta_percent:0,passed:!1,policy_scope:"table:mart.orders_revenue",violations:[{message:"schema change (additive_nullable) on mart.orders_revenue requires explicit independent approval",rule:"schema_change_policy",target:"mart.orders_revenue"},{message:"PR has 0 distinct approval(s), requires at least 1",rule:"require_approvals"}]}},run_id:"a5a925af-94a4-4993-b474-29bcadda34fd",started_at:"2026-12-21T16:44:02.906287600+00:00",status:"PASSED",step_index:4}],summary_json:{guardrails_passed:!1,steps_failed:0,steps_passed:5,steps_total:5,workflow_name:"iceage-data-ci"},trigger_ref:"feat_v2_enrichment",trigger_type:"pull_request",workflow_id:"wf-data-ci",workflow_name:"iceage-data-ci"}]},fdee2ce3c978d73f:{columns:["day","orders","revenue"],elapsed_ms:39,row_count:3,rows:[{day:"2026-12-18",orders:2,revenue:400},{day:"2026-12-19",orders:2,revenue:600},{day:"2026-12-20",orders:2,revenue:1e3}]},feef830cee4de18b:{auth_mode:"dev_header",db_backend:"sqlite",db_ha_ready:!1,db_notes:"Using the embedded SQLite state store (.iceage/state.db). Run a single IceAge replica.",dev_mode:!0,last_tick_at:null,lease_acquired_at:"2026-12-21T16:43:58.798465600+00:00",lease_expires_at:"2026-12-21T16:44:43.798465600+00:00",local_node_id:"iceage-6681744e",paused:!1,scheduler_fencing_token:1,scheduler_holder_id:"iceage-6681744e",scheduler_leader:!0}},t={iceage_version:"0.1.0",recorded_at:"2026-12-21T16:44:22+00:00",revert_reason:"Roll back v2.0.0: avg_order_value is not signed off by finance yet"},r=[{id:"s0",label:"fresh demo seed-multibranch",responses:{"GET /api/alerts":{body:"4f53cda18c2baa0c",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"c79ce1a7313499bc",status:200},"GET /api/audit-events?limit=100":{body:"0d226e24f9078463",status:200},"GET /api/audit-events?limit=12":{body:"0d226e24f9078463",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"d164aeec074cd349",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"3e10168e468e8201",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"a6b0074c6986cb4d",status:200},"GET /api/catalogs/site-a/tree":{body:"6cc9205bdad1c702",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"d163f128476abf88",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"e0446d7b586d936d",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"0f95ef8718079b45",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"c0648660aff4fa79",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"3f1f44284ea64624",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"12f66970c9a09066",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"7cfc4550a039d92b",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"bce999b09a01cdf2",status:200},"GET /api/scheduler/status":{body:"feef830cee4de18b",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"8dc435669edd4f37",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"ca54ace437b2f4e8",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"fdee2ce3c978d73f",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"02c205b6280b7f64",status:200}}},{id:"s1",label:"after: Merge PR #2 (hotfix with nulls)",responses:{"GET /api/alerts":{body:"4f53cda18c2baa0c",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"5fe1e36ebf51c561",status:200},"GET /api/audit-events?limit=100":{body:"1488aed8e183a1bc",status:200},"GET /api/audit-events?limit=12":{body:"1488aed8e183a1bc",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"d164aeec074cd349",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"f9e1813205d07b32",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"e361a32638455f5a",status:200},"GET /api/catalogs/site-a/tree":{body:"6cc9205bdad1c702",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"d163f128476abf88",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"e0446d7b586d936d",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"0f95ef8718079b45",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"346ef17021145190",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"3f1f44284ea64624",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"12f66970c9a09066",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"7cfc4550a039d92b",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"bce999b09a01cdf2",status:200},"GET /api/scheduler/status":{body:"feef830cee4de18b",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"8dc435669edd4f37",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"6056d93e1d225c00",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"db08abeb7c6135c8",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"6f929ea878d90d69",status:200}}},{id:"s2",label:"after: Admin calls the fast-forward API for hotfix_bad_nulls",responses:{"GET /api/alerts":{body:"4f53cda18c2baa0c",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"7c73dd87de7bb324",status:200},"GET /api/audit-events?limit=100":{body:"ee416907fa499e7b",status:200},"GET /api/audit-events?limit=12":{body:"ee416907fa499e7b",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"d164aeec074cd349",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"347bfe4177f74430",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"e361a32638455f5a",status:200},"GET /api/catalogs/site-a/tree":{body:"6cc9205bdad1c702",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"d163f128476abf88",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"e0446d7b586d936d",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"0f95ef8718079b45",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"c083030e5f5ac748",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"3f1f44284ea64624",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"12f66970c9a09066",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"7cfc4550a039d92b",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"bce999b09a01cdf2",status:200},"GET /api/scheduler/status":{body:"feef830cee4de18b",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"8dc435669edd4f37",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"8ba0f678b8805767",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"c98c3d84bb9f4635",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"9bd862097dffc269",status:200}}},{id:"s3",label:"after: Author approves their own PR #1",responses:{"GET /api/alerts":{body:"4f53cda18c2baa0c",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"b6e58d18f4dc7fa4",status:200},"GET /api/audit-events?limit=100":{body:"4c85aa80f99bb6a6",status:200},"GET /api/audit-events?limit=12":{body:"4c85aa80f99bb6a6",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"d164aeec074cd349",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"5711d47d0f2bef55",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"e8de72450eeb64f8",status:200},"GET /api/catalogs/site-a/tree":{body:"6cc9205bdad1c702",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"d163f128476abf88",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"e0446d7b586d936d",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"0f95ef8718079b45",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"6748934d183f8868",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"3f1f44284ea64624",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"12f66970c9a09066",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"7cfc4550a039d92b",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"bce999b09a01cdf2",status:200},"GET /api/scheduler/status":{body:"feef830cee4de18b",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"8dc435669edd4f37",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"1d22cb38a8facea5",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"c98c3d84bb9f4635",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"6f929ea878d90d69",status:200}}},{id:"s4",label:"after: Reviewer approves PR #1",responses:{"GET /api/alerts":{body:"4f53cda18c2baa0c",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"3831fdaf9e9fb840",status:200},"GET /api/audit-events?limit=100":{body:"7fb49ae5ac50f23e",status:200},"GET /api/audit-events?limit=12":{body:"7fb49ae5ac50f23e",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"d164aeec074cd349",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"a950227f766cae39",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"868a75dbad85b899",status:200},"GET /api/catalogs/site-a/tree":{body:"6cc9205bdad1c702",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"d163f128476abf88",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"e0446d7b586d936d",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"0f95ef8718079b45",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"04718a568788a9ba",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"3f1f44284ea64624",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"0f8c5f659cc080e8",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"6a566f2bbf9ea423",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"bce999b09a01cdf2",status:200},"GET /api/scheduler/status":{body:"feef830cee4de18b",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"8dc435669edd4f37",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"8ba0f678b8805767",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"c98c3d84bb9f4635",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"fa6fdc04b7c1c6ea",status:200}}},{id:"s5",label:"after: Merge PR #1 (v2.0.0)",responses:{"GET /api/alerts":{body:"4f53cda18c2baa0c",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"dc0f9f71b8ab61c6",status:200},"GET /api/audit-events?limit=100":{body:"6d1698914cc2372d",status:200},"GET /api/audit-events?limit=12":{body:"6d1698914cc2372d",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"d164aeec074cd349",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"40950cfc06431f2d",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"9e72d72279b134d3",status:200},"GET /api/catalogs/site-a/tree":{body:"4b7e7aa09d35e806",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"d163f128476abf88",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"e0446d7b586d936d",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"0f95ef8718079b45",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"f05341ecab7a89c0",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"3f1f44284ea64624",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"ecd68957aa058e39",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"fdb10c53eeceff67",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"a6a14a232c6c978d",status:200},"GET /api/scheduler/status":{body:"feef830cee4de18b",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"8dc435669edd4f37",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"66066da6b5213d90",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"10bc9631c3d1e0ae",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"7393c6130d4d98a7",status:200}}},{id:"s6",label:"after: Refresh the v1-lts channel",responses:{"GET /api/alerts":{body:"4f53cda18c2baa0c",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"f2306d5238a1d114",status:200},"GET /api/audit-events?limit=100":{body:"f4e2faa6220c88a7",status:200},"GET /api/audit-events?limit=12":{body:"f4e2faa6220c88a7",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"d164aeec074cd349",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"b5c220c45c22b465",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"e361a32638455f5a",status:200},"GET /api/catalogs/site-a/tree":{body:"4b7e7aa09d35e806",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"e32a7860ba6a903d",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"b218c7aab67ec83f",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"7003159c0bd2d52a",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"8bea37ee6887db6a",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"3f1f44284ea64624",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"ecd68957aa058e39",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"fdb10c53eeceff67",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"a6a14a232c6c978d",status:200},"GET /api/scheduler/status":{body:"feef830cee4de18b",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"8dc435669edd4f37",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"bb7220e9ab21c4cd",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"905c634e232aa030",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"fa6fdc04b7c1c6ea",status:200}}},{id:"s7",label:"after: Revert mart.orders_revenue to v1 with a reason",responses:{"GET /api/alerts":{body:"5fb041684aa0d339",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"78633a5476f79ebd",status:200},"GET /api/audit-events?limit=100":{body:"d8a47f26564c0150",status:200},"GET /api/audit-events?limit=12":{body:"d8a47f26564c0150",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"d164aeec074cd349",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"3578ec5d27b77a65",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"868a75dbad85b899",status:200},"GET /api/catalogs/site-a/tree":{body:"80f4cb1f72f07beb",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"e32a7860ba6a903d",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"b218c7aab67ec83f",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"7003159c0bd2d52a",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"2c3a5f08bd207ddf",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"18ff801399a52c38",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"6f36e673e61fbe48",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"fdb10c53eeceff67",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"12a0e2c1f9c2f09c",status:200},"GET /api/scheduler/status":{body:"feef830cee4de18b",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"8dc435669edd4f37",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"5bab59f75b1b52c0",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"3bc09e4930244fd0",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"90f6b7dc042808c0",status:200}}},{id:"s8",label:"after: PyIceberg writes legacy.orders_daily",responses:{"GET /api/alerts":{body:"5fb041684aa0d339",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/legacy.orders_daily":{body:"56d97805da39c162",status:404},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"78633a5476f79ebd",status:200},"GET /api/audit-events?limit=100":{body:"d8a47f26564c0150",status:200},"GET /api/audit-events?limit=12":{body:"d8a47f26564c0150",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"64202db2c9567b34",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/legacy.orders_daily":{body:"07cac60858a1adff",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/legacy.orders_daily":{body:"c6c5c8ae1a427d66",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"3c64f064320a2182",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"868a75dbad85b899",status:200},"GET /api/catalogs/site-a/tree":{body:"f1b160f554ae1858",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"e32a7860ba6a903d",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"b218c7aab67ec83f",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"7003159c0bd2d52a",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"6539415fdfb5b3e9",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"18ff801399a52c38",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"6f36e673e61fbe48",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"fdb10c53eeceff67",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"12a0e2c1f9c2f09c",status:200},"GET /api/scheduler/status":{body:"8ce95d41bf0c6013",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"8dc435669edd4f37",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/legacy.orders_daily/sql {"sql": "SELECT * FROM legacy.orders_daily LIMIT 50"}':{body:"4fe8238a0dad352e",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"da9e089310bbe7eb",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"4ea5407747a8ba66",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"9bd862097dffc269",status:200}}},{id:"s9",label:"after: Legacy team opens PR #3 to attach code",responses:{"GET /api/alerts":{body:"5fb041684aa0d339",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/legacy.orders_daily":{body:"56d97805da39c162",status:404},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"40098c5a9b3fad0b",status:200},"GET /api/audit-events?limit=100":{body:"88f702da25877b0d",status:200},"GET /api/audit-events?limit=12":{body:"88f702da25877b0d",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"64202db2c9567b34",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/legacy.orders_daily":{body:"07cac60858a1adff",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/legacy.orders_daily":{body:"8fde2ee10b3886cc",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"6b8ed707a785d60b",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"a14f80fcd674bc16",status:200},"GET /api/catalogs/site-a/tree":{body:"2178c2ea02e02e5f",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"e32a7860ba6a903d",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"b218c7aab67ec83f",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"7003159c0bd2d52a",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"afe2346335ce45b8",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"18ff801399a52c38",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"cac453091238b2ee",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"fdb10c53eeceff67",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"12a0e2c1f9c2f09c",status:200},"GET /api/prs/c8efdaf5-241c-4718-863f-bf81c5daa132":{body:"3753b132ae95eaf8",status:200},"GET /api/scheduler/status":{body:"8ce95d41bf0c6013",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"f728e62ea2ec2757",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflow-runs/cb121e92-6ca0-4db6-8ee8-1b519d041b58":{body:"ed5f94bb34e7a21c",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/legacy.orders_daily/sql {"sql": "SELECT * FROM legacy.orders_daily LIMIT 50"}':{body:"39605ae7ade342e2",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"5bab59f75b1b52c0",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"6056d93e1d225c00",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"4d26aeec217347b1",status:200}}},{id:"s10",label:"after: Reviewer approves PR #3",responses:{"GET /api/alerts":{body:"5fb041684aa0d339",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/legacy.orders_daily":{body:"56d97805da39c162",status:404},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"37919f07852e7fe0",status:200},"GET /api/audit-events?limit=100":{body:"50c74b20dfb01081",status:200},"GET /api/audit-events?limit=12":{body:"50c74b20dfb01081",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"64202db2c9567b34",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/legacy.orders_daily":{body:"07cac60858a1adff",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"867955bda1f02b59",status:200},"GET /api/catalogs/site-a/tables/legacy.orders_daily":{body:"78ae5dcf3387cacf",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"8c9bc0c86cf9d6e0",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"909376cc2a689f12",status:200},"GET /api/catalogs/site-a/tree":{body:"2178c2ea02e02e5f",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"e32a7860ba6a903d",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"b218c7aab67ec83f",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"7003159c0bd2d52a",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"1fa99e5ecc3fbae7",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"18ff801399a52c38",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"3c07d751596f3b28",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"fdb10c53eeceff67",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"12a0e2c1f9c2f09c",status:200},"GET /api/prs/c8efdaf5-241c-4718-863f-bf81c5daa132":{body:"0888811a9ba4e12b",status:200},"GET /api/scheduler/status":{body:"8ce95d41bf0c6013",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"f728e62ea2ec2757",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflow-runs/cb121e92-6ca0-4db6-8ee8-1b519d041b58":{body:"ed5f94bb34e7a21c",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/legacy.orders_daily/sql {"sql": "SELECT * FROM legacy.orders_daily LIMIT 50"}':{body:"d6bf3a702fd75fee",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"85964e2f62d9763b",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"3b990095fb7a5f42",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"a7db9e33a6e15640",status:200}}},{id:"s11",label:"after: Merge PR #3",responses:{"GET /api/alerts":{body:"5fb041684aa0d339",status:200},"GET /api/asset-health":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health/legacy.orders_daily":{body:"56d97805da39c162",status:404},"GET /api/asset-health/mart.orders_revenue":{body:"3689f577fce61c47",status:404},"GET /api/asset-health/mart.orders_revenue_v1_lts":{body:"e6f4c943e94497ef",status:404},"GET /api/asset-health/raw.orders":{body:"e8810b87ee2d7025",status:404},"GET /api/asset-health?catalog=site-a":{body:"2e41b448cb7d0c98",status:200},"GET /api/asset-health?catalog=site-b":{body:"2e41b448cb7d0c98",status:200},"GET /api/audit-events/verify":{body:"6ce064b9b6ab723c",status:200},"GET /api/audit-events?limit=100":{body:"9256cb30d0fe299e",status:200},"GET /api/audit-events?limit=12":{body:"9256cb30d0fe299e",status:200},"GET /api/auth/config":{body:"fae341e6dce2385f",status:200},"GET /api/auth/me @":{body:"4bfe32d4748c0713",status:200},"GET /api/auth/me @data-steward":{body:"48efeed17487433d",status:200},"GET /api/auth/me @iceage-release-bot":{body:"f88afe7edfa0e0f9",status:200},"GET /api/auth/me @legacy-team":{body:"50207d71db3e5875",status:200},"GET /api/auth/role-bindings":{body:"4f53cda18c2baa0c",status:200},"GET /api/auth/tokens":{body:"4f53cda18c2baa0c",status:200},"GET /api/catalogs":{body:"629af9d6ec0534c8",status:200},"GET /api/catalogs/site-a/lineage":{body:"c56bd30d547faf6b",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/legacy.orders_daily":{body:"07cac60858a1adff",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue":{body:"9c530b8417dd43a2",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/mart.orders_revenue_v1_lts":{body:"b1b6b41f5533bd50",status:200},"GET /api/catalogs/site-a/lineage/blast-radius/raw.orders":{body:"3831546506d82204",status:200},"GET /api/catalogs/site-a/tables/legacy.orders_daily":{body:"720c0a677693dc44",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue":{body:"c2ac442c06eb02bc",status:200},"GET /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts":{body:"f2761180cbdfe3d1",status:200},"GET /api/catalogs/site-a/tables/raw.orders":{body:"868a75dbad85b899",status:200},"GET /api/catalogs/site-a/tree":{body:"08be6f411235583e",status:200},"GET /api/catalogs/site-b/lineage":{body:"f5f601586348141c",status:200},"GET /api/catalogs/site-b/tree":{body:"2ec7e52fa23a4356",status:200},"GET /api/channels":{body:"e32a7860ba6a903d",status:200},"GET /api/channels/3900454f-349d-4d61-9658-13240c66c49c":{body:"b218c7aab67ec83f",status:200},"GET /api/channels/3c1edef4-7fa0-4adb-b2dd-d4855ca8e0b8":{body:"7003159c0bd2d52a",status:200},"GET /api/git-repos":{body:"810be411fb0dfdee",status:200},"GET /api/git-repos/22e8b708-13dc-4059-acc9-16986a622957/commits":{body:"83375b1307899c46",status:200},"GET /api/gitops/bundle":{body:"27965f99a494a749",status:200},"GET /api/guardrails":{body:"4053dd1f0814a86d",status:200},"GET /api/healthz":{body:"18ff801399a52c38",status:200},"GET /api/hook-executions":{body:"4f53cda18c2baa0c",status:200},"GET /api/hooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/integrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/keys":{body:"f58ea70ffe465501",status:200},"GET /api/migrations":{body:"4f53cda18c2baa0c",status:200},"GET /api/plugins":{body:"ee95043b818e9949",status:200},"GET /api/prs":{body:"72c597a7bcda473d",status:200},"GET /api/prs/396035fa-fc94-414c-8a36-f883fd51d4cb":{body:"fdb10c53eeceff67",status:200},"GET /api/prs/7e9b40d6-4485-4597-82cb-5f543c24473c":{body:"12a0e2c1f9c2f09c",status:200},"GET /api/prs/c8efdaf5-241c-4718-863f-bf81c5daa132":{body:"7ab9cb58ed2b7a60",status:200},"GET /api/scheduler/status":{body:"8ce95d41bf0c6013",status:200},"GET /api/storage-routes":{body:"4917e685db4476dc",status:200},"GET /api/webhooks":{body:"4f53cda18c2baa0c",status:200},"GET /api/workflow-runs":{body:"f728e62ea2ec2757",status:200},"GET /api/workflow-runs/7dde5584-4787-4ee3-9d66-42f7061d29c2":{body:"dbde1b5820c590fb",status:200},"GET /api/workflow-runs/a5a925af-94a4-4993-b474-29bcadda34fd":{body:"d690cff7b0a9b524",status:200},"GET /api/workflow-runs/cb121e92-6ca0-4db6-8ee8-1b519d041b58":{body:"ed5f94bb34e7a21c",status:200},"GET /api/workflows":{body:"9305dee360ffcca8",status:200},'POST /api/catalogs/site-a/tables/legacy.orders_daily/sql {"sql": "SELECT * FROM legacy.orders_daily LIMIT 50"}':{body:"4c64f8551cda0d3b",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue/sql {"sql": "SELECT * FROM mart.orders_revenue LIMIT 50"}':{body:"1ec7e58626706932",status:200},'POST /api/catalogs/site-a/tables/mart.orders_revenue_v1_lts/sql {"sql": "SELECT * FROM mart.orders_revenue_v1_lts LIMIT 50"}':{body:"8a395901280789d7",status:200},'POST /api/catalogs/site-a/tables/raw.orders/sql {"sql": "SELECT * FROM raw.orders LIMIT 50"}':{body:"02c205b6280b7f64",status:200}}}],s={actions:e,bodies:a,meta:t,states:r};export{s as r};
