FROM rust:1-bookworm AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY tools ./tools
RUN cargo build --release --locked -p risk-bot

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates fontconfig fonts-noto-core fonts-noto-color-emoji \
    && rm -rf /var/lib/apt/lists/*
RUN useradd -r -m -d /var/lib/heydan-rs riskrieg
WORKDIR /var/lib/heydan-rs
COPY --from=builder /app/target/release/risk-bot /usr/local/bin/risk-bot
ENV RISKRIEG_HOME=/var/lib/heydan-rs
ENV RUST_LOG=info
USER riskrieg
ENTRYPOINT ["/usr/local/bin/risk-bot"]
