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
crates/common   config, auth, errors, providers, storage, email, AI clients,
                AppState, tracing setup and Prometheus metrics
crates/db       service layer, idempotent job enqueue, pooled connection helper
crates/queue    Redis Streams transport (consumer groups, ack, stale reclaim)
```

The migration is complete: cross-service code lives in the crates, and the root
crate re-exports it for the HTTP handlers, job executor, MCP catalog and routes.
Every binary imports `Config`/`AppState` from `simplixin-common` and its pool from
`simplixin-db`.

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

## Observability and operations

- **Orchestration:** k3s on Hetzner or OVHCloud. One image, five Deployments,
  selected by `command:`. Manifests are in `deploy/` (`kubectl apply -k deploy`).
- **Tracing:** every binary calls `init_telemetry`, which installs the
  OpenTelemetry SDK with an OTLP/gRPC exporter to Jaeger when
  `OTEL_EXPORTER_OTLP_ENDPOINT` is set. HTTP middleware and job execution create
  tracing spans automatically.
- **Metrics:** every service exposes `GET /metrics` with `simplixin_http_requests_total`,
  `simplixin_jobs_total`, `simplixin_redis_dispatched_total`,
  `simplixin_redis_reclaimed_total`, `simplixin_up` and `simplixin_uptime_seconds`.
  Prometheus scrapes all five services every 15s; the provisioned Grafana
  dashboard "Simplixin Overview" covers request rate, job outcomes and dispatch.
- **Health:** `/health` on every service, `/ready` on the API. Both are wired to
  k3s liveness/readiness probes.
- **Local stack:** `docker compose --profile observability up -d` runs Jaeger,
  Prometheus and Grafana; configs live under `observability/`. The single
  `docker-compose.yml` also has a `dev` profile for local Postgres.

See `deploy/README.md` for setup and verification commands.

### Proxy / service-mesh decision

Envoy is a Layer 3/4 and Layer 7 proxy used either as an edge ingress or as a
sidecar data plane for a service mesh. It earns its keep when you need mTLS
between services, retries/circuit breakers, canary or weighted routing, and
uniform L7 telemetry across many polyglot services — usually with an xDS control
plane such as Istio or Contour.

For this pilot it is **not enabled**: k3s already ships Traefik for edge routing,
the services are all Rust, spans are exported directly by the OpenTelemetry SDK,
and Prometheus scrapes `/metrics` from each pod. Envoy sidecars would add five
extra containers and a control plane without solving a problem we have yet.
Revisit when mTLS, traffic splitting, or multi-cluster routing becomes a
requirement; the OTel spans already carry the W3C trace context needed for
proxy-side tracing then.

## Remaining migration work

- Move API-specific routes out of `src/handler` into the API binary crate.
- Move RAG domain code from the root library into `crates/rag` when ready.
- Add Redis pub/sub for realtime instead of polling `realtime_events`.
- Propagate trace context on internal service calls (API → RAG, API → Gateway).
