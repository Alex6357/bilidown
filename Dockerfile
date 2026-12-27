FROM rust:1-slim-bookworm AS builder
RUN apt-get update \
    && apt-get install -y --no-install-recommends git ca-certificates pkg-config build-essential \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release -p bilidown-cli

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libgcc-s1 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/bilidown /usr/local/bin/bilidown
COPY LICENSE THIRD-PARTY-NOTICES.md /usr/share/doc/bilidown/
COPY crates/bilidown-danmaku-factory/LICENSE-DanmakuFactory crates/bilidown-danmaku-factory/THIRD-PARTY-NOTICES.txt /usr/share/doc/bilidown/
WORKDIR /opt
VOLUME ["/opt/data"]
EXPOSE 19159
ENTRYPOINT ["bilidown", "server", "--bind", "0.0.0.0", "--port", "19159"]
