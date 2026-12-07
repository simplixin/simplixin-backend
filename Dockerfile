# Single image containing every pilot service binary.
# k3s deployments select the process with `command: ["/app/api"]`, etc.
FROM rust:1.99.1 AS builder
WORKDIR /app
COPY . .
RUN cargo build --workspace --bins --release -j 2

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/simplixin /app/api
COPY --from=builder /app/target/release/rag /app/rag
COPY --from=builder /app/target/release/worker_dm /app/worker-dm
COPY --from=builder /app/target/release/worker_post /app/worker-post
COPY --from=builder /app/target/release/gateway /app/gateway
# Tera templates are loaded at runtime; migrations are embedded in the binaries.
COPY --from=builder /app/templates /app/templates
EXPOSE 8000 8001 8010 8011 8012
CMD ["/app/api"]
