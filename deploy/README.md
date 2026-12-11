# k3s deployment

One image (`registry.example.com/simplixin:latest`) with five binaries. Each
Deployment selects its process with `command:`.

`deploy/secret.yaml` **is the cluster's `.env`** — every credential the services
read lives there. `deploy/configmap.yaml` holds the non-secret settings; the two
objects together cover every variable in `.env.example`. Each Deployment uses
`envFrom` with both, so adding a variable means editing one of those two files
and re-applying — there is no per-pod env file.

## First-time setup

```bash
cp deploy/secret.template.yaml deploy/secret.yaml
cp deploy/observability/secret.template.yaml deploy/observability/secret.yaml
# Fill in the real values in both files. Never commit them.

kubectl apply -k deploy
kubectl -n simplixin get pods
kubectl -n observability get pods
```

`secret.yaml` and `observability/secret.yaml` are gitignored. The image must be
pushed to a registry reachable by the k3s nodes before applying; no Docker
image is built on the cluster.

## Verify

```bash
kubectl -n simplixin port-forward svc/api 8000:8000
curl localhost:8000/health
curl localhost:8000/metrics

kubectl -n simplixin port-forward svc/rag 8001:8001
kubectl -n observability port-forward svc/jaeger-ui 16686:16686
kubectl -n observability port-forward svc/grafana 3000:3000
```

The Grafana "Simplixin Overview" dashboard is provisioned from
`deploy/observability/grafana.yaml` and points at the in-cluster Prometheus.

## Observability contract

- **Tracing:** every binary calls `simplixin_common::init_telemetry`. If
  `OTEL_EXPORTER_OTLP_ENDPOINT` is set, spans go to Jaeger over OTLP/gRPC.
- **Metrics:** every binary exposes `GET /metrics` in Prometheus text format.
  Counters are process-local and scraped by Prometheus every 15s.
- **Health:** every binary exposes `GET /health`; the API also has `/ready`.

Grafana/Jaeger/Prometheus are deployed as small single-replica workloads for
the pilot. Scale the five service Deployments independently.
