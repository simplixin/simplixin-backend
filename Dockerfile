# Build from source. Cargo.toml, Cargo.lock, src/, migrations/ and templates/
# are all included by .dockerignore.
FROM rust:1.99.1 AS builder
WORKDIR /app
COPY . .
RUN cargo build --release -j 2

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/simplixin .
# Templates are loaded at runtime by Tera; migrations are embedded in the binary.
COPY --from=builder /app/templates ./templates
EXPOSE 8000
CMD ["./simplixin"]
