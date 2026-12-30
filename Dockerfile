FROM rust:1-bookworm AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock build.rs LIBRARY.md hypertella.json.example ./
COPY src ./src
RUN cargo build --locked --release --no-default-features --features cli

FROM debian:bookworm-slim
COPY --from=builder /build/target/release/hypertella /usr/local/bin/
RUN mkdir /data && chown 10001:10001 /data
USER 10001:10001
WORKDIR /data
VOLUME ["/data"]
ENTRYPOINT ["hypertella"]
CMD ["run", "--config", "/data/hypertella.json"]
