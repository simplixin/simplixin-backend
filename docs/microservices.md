# Service architecture (Cargo workspace)

The project is a Cargo workspace producing **one container image** with five
pilot binaries. k3s/Kubernetes selects the process with `command:` in the
Deployment; all pods use the same image and the same env/ConfigMap.

## Pilot services

| Binary in image | Command in k3s | Port | Responsibility |
| --- | --- | --- | --- |
| `/app/api` | `["/app/api"]` | 8000 | Light HTTP API: auth, dashboard reads, webhooks, job enqueue |
| `/app/worker-dm` | `["/app/worker-dm"]` | 8010 | `process_automation_event` — comment-to-DM and keyword replies |
| `/app/worker-post` | `["/app/worker-post"]` | 8011 | `publish_social_post`, `sync_provider_status`, `collect_analytics`, `dispatch_webhook` |
| `/app/rag` | `["/app/rag"]` | 8001 | PDF ingest, chunking, embeddings, pgvector search, grounded answers |
| `/app/gateway` | `["/app/gateway"]` | 8012 | Inference prompt builder and chat completion caller |

Each worker runs `jobs::spawn_worker_for` with its own definition allowlist. When
`REDIS_URL`/`UPSTASH_REDIS_URL` is configured it consumes a per-service Redis
Stream; otherwise it polls the shared `job_runs` table (`FOR UPDATE SKIP LOCKED`).
The API service applies migrations on startup; other services only connect.

## Workspace crates

```
crates/common   shared config, auth, errors, provider and state re-exports
crates/db       shared sqlx pool helper + service re-exports
crates/queue    Redis Streams transport (consumer groups, ack, stale reclaim)
```

`src/lib.rs` is the shared library the binaries link. Domain code is still there;
it will move into the crates incrementally.

## Hybrid job queue

Postgres remains the **source of truth**; Redis is only the **transport**:

- `job_runs` holds idempotency, status, attempts, backoff, results, dead letters
  and workspace attribution. `job_runs.dispatched_at` marks runs handed to Redis.
- The API spawns `service::dispatch::run_dispatcher`, which scans due, undispatched
  rows and publishes only jobs with a dedicated worker:
  - `worker-dm` ← `process_automation_event`
  - `worker-post` ← `publish_social_post`, `sync_provider_status`,
    `collect_analytics`, `dispatch_webhook`
- All other definitions stay in Postgres and are claimed by the API's local poller.
- Each service stream is `{JOB_STREAM_PREFIX}:{service}` with consumer group
  `JOB_CONSUMER_GROUP`. Workers use `XREADGROUP`, `XACK` on success, and
  `XAUTOCLAIM` to recover entries left pending by a crashed consumer.
- On failure the existing executor records the retry in Postgres and clears
  `dispatched_at`, so the relay re-publishes it after backoff. A dispatch marker
  older than 10 minutes is treated as lost and reclaimed by either side.
- With no Redis URL configured everything stays Postgres-only; no behavior changes.

Tuning env vars: `JOB_STREAM_PREFIX`, `JOB_CONSUMER_GROUP`,
`JOB_RECLAIM_IDLE_MS` (default 60000), `DISPATCH_POLL_INTERVAL_MS` (default 2000).

## Internal APIs

- API → RAG: `POST /internal/knowledge/{ingest,ask}` with `x-internal-token`.
- Gateway: `POST /v1/infer` with `{prompt, system?, context[]}` and the same internal token.
- `INTERNAL_SERVICE_TOKEN` must be identical across pods.

## Database ownership

One Postgres, logical ownership:

| Owner | Tables |
| --- | --- |
| API | `auth.users`, `workspaces`, `brands`, `workspace_members`, `plans`, `entitlement_*`, `social_*`, `automation_*`, `workflows*`, `cost_*`, `job_runs`, `realtime_events` |
| RAG | `knowledge_sources`, `knowledge_documents`, `knowledge_chunks`, `embeddings`, `embedding_jobs` |

Other services call the owning service's API instead of reading its tables.

## Compact knowledge storage

- PDF bytes live in R2 only (`source_ref` / `object_key`).
- Extracted text lives once in `knowledge_chunks.content`.
- `knowledge_documents` holds metadata/status only (no `content` column).
- `embeddings` holds `chunk_id`, `workspace_id` (RLS), `provider_code`, `model_key` and the vector; no `document_id`/`dimensions` duplicates.
- HNSW cosine index on the vector.

## Deployment example (k3s)

```yaml
apiVersion: apps/v1
kind: Deployment
metadata: { name: simplixin-worker-post }
spec:
  template:
    spec:
      containers:
        - name: worker
          image: registry/simplixin:latest
          command: ["/app/worker-post"]
          envFrom: [{ configMapRef: { name: simplixin-env } }]
```

One image, five Deployments, shared Postgres/R2/Redis. Scale each Deployment
independently; RAG and workers get the most CPU/memory.

## Observability and operations (design principles)

These are target conventions; no tracing/metrics tooling is installed yet.

- **Orchestration:** k3s (lightweight Kubernetes) on Hetzner or OVHCloud. One image, five Deployments, selected by `command:`.
- **Control:** `kubectl` for apply/rollout/logs/port-forward. Manifests will live under `deploy/` (not created yet).
- **Tracing:** OpenTelemetry spans propagated between services, exported over OTLP to Jaeger. Every request carries a trace/span id; internal service calls forward it.
- **Metrics:** each service exposes `/metrics` in Prometheus format; Prometheus scrapes the pods and Grafana dashboards cover request rate, job throughput, embedding latency, and cost.
- **Health:** every service exposes `/health` for liveness/readiness probes.

Env vars reserved for the future (not used yet): `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME`, `JAEGER_ENDPOINT`, `PROMETHEUS_PORT`.

## Remaining migration work

- Move API-specific routes out of `src/handler` into the API binary crate.
- Move RAG domain code from the root library into `crates/rag` when ready.
- Add Redis pub/sub for realtime instead of polling `realtime_events`.
- Move domain code from `src/` into `crates/common` and `crates/db` when ready.
