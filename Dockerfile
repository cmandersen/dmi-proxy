FROM rust:1-bookworm AS builder

WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY src/ src/

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/build/target \
    cargo build --release --locked \
    && cp target/release/dmi-proxy /usr/local/bin/dmi-proxy

# ---

FROM gcr.io/distroless/cc-debian12:nonroot

COPY --from=builder /usr/local/bin/dmi-proxy /dmi-proxy

ENV SERVER_HOST=0.0.0.0 \
    SERVER_PORT=80

EXPOSE 80

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 CMD ["/dmi-proxy", "up"]

ENTRYPOINT ["/dmi-proxy"]
CMD ["serve"]
