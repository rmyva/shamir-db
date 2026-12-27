# Multi-stage build: rust:bookworm-slim builder → debian:bookworm-slim runtime.
#
# Why not alpine for runtime: aws-lc-rs (used by rustls) builds fine on
# musl but the resulting binary needs `libc.musl-x86_64.so.1` and we'd
# need `RUSTFLAGS=-C target-feature=-crt-static` etc. Easier path is
# a tiny debian-slim base — only ~30 MB of OS + ca-certs and curl.
#
# Build:    docker build -f deploy/Dockerfile -t shamir-db:dev .
# Run:      docker run -d --name shamir-db \
#             -v shamir-data:/var/lib/shamir-db \
#             -v $(pwd)/server.ktav:/etc/shamir/server.ktav:ro \
#             -p 7331:7331 -p 9090:9090 \
#             shamir-db:dev

FROM rust:1.95-bookworm@sha256:6258907abe69656e41cd992e0b705cdcfabcbbe3db374f92ed2d47121282d4a1 AS builder
RUN apt-get update \
 && apt-get install -y --no-install-recommends python3 \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /build
# Copy the workspace metadata first so layer caching kicks in even when
# only crate sources change (not Cargo.lock / Cargo.toml).
# This is a virtual workspace ([workspace] with no [package] in the root
# Cargo.toml, members under `crates/<group>/`) -- there is no root `src/` to copy.
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY crates ./crates
COPY vendor ./vendor
COPY packaging/licenses ./packaging/licenses
COPY LICENSE-MIT LICENSE-APACHE ./
RUN cargo build --release --locked -p shamir-server \
 && python3 -I packaging/licenses/collect.py --profile server --target x86_64-unknown-linux-gnu --output THIRD-PARTY-LICENSES

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*

RUN useradd --system --no-create-home --uid 10001 --user-group shamir
RUN mkdir -p /usr/share/doc/shamir-server \
 && cp /usr/share/doc/ca-certificates/copyright /usr/share/doc/shamir-server/ca-certificates-copyright \
 && cp /usr/share/doc/curl/copyright /usr/share/doc/shamir-server/curl-copyright \
 && dpkg-query -W -f='${binary:Package}\n' | while read -r pkg; do \
      doc="/usr/share/doc/${pkg}/copyright"; \
      if [ -f "$doc" ]; then test -s "$doc"; fi; \
    done

# Pre-create the dirs the server expects (config + data).
RUN mkdir -p /etc/shamir /var/lib/shamir-db /var/log/shamir-db \
 && chown -R shamir:shamir /var/lib/shamir-db /var/log/shamir-db

COPY --from=builder /build/target/release/shamir-server /usr/local/bin/shamir-server
COPY --from=builder /build/THIRD-PARTY-LICENSES /usr/share/doc/shamir-server/THIRD-PARTY-LICENSES
COPY --from=builder /build/LICENSE-MIT /usr/share/doc/shamir-server/LICENSE-MIT
COPY --from=builder /build/LICENSE-APACHE /usr/share/doc/shamir-server/LICENSE-APACHE

USER shamir
RUN test -r /usr/share/doc/shamir-server/THIRD-PARTY-LICENSES \
 && test -r /usr/share/doc/shamir-server/LICENSE-MIT \
 && test -r /usr/share/doc/shamir-server/LICENSE-APACHE \
 && find /usr/share/doc -name copyright -type f -exec test -r {} \;

# Convention ports — operator can remap with `-p`. 7331 = TCP+TLS,
# 7332 = WSS native, 7333 = WSS browser, 9090 = observability HTTP,
# 7331/udp = QUIC, 7333/udp = QUIC for browsers (when such a listener is configured).
EXPOSE 7331 7331/udp 7332 7333 7333/udp 9090

# Healthcheck talks to the same observability server the K8s liveness
# probe would; works inside the container without external network.
HEALTHCHECK --interval=10s --timeout=3s --start-period=15s --retries=3 \
  CMD curl -fsS http://127.0.0.1:9090/healthz || exit 1

# Volume the operator will likely mount.
VOLUME ["/var/lib/shamir-db"]

ENTRYPOINT ["shamir-server"]
CMD ["--config", "/etc/shamir/server.ktav"]
