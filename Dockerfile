FROM rust:1.96-slim-bookworm AS builder
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev g++ ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:bookworm-slim
LABEL io.modelcontextprotocol.server.name="io.github.ax1zzdev/repo-radar" \
      org.opencontainers.image.source="https://github.com/ax1zzdev/repo-radar"
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libssl3 libstdc++6 && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 10001 radar && install -d -o radar /cache
COPY --from=builder /build/target/release/repo-radar /usr/local/bin/
ENV REPO_RADAR_CACHE_DIR=/cache
USER radar
WORKDIR /repo
ENTRYPOINT ["repo-radar"]
CMD ["mcp"]
