# syntax=docker/dockerfile:1

# LemmaDB in a container, on a Mac or on Linux. compose.yaml has the commands to use it with.

# It builds on the machine's own processor for any other, since the compiler needs no help to do so.
FROM --platform=$BUILDPLATFORM rust:1.98-alpine AS build
ARG TARGETARCH
# The rules of the time zones, without those that count leap seconds
RUN apk add --no-cache tzdata && rm -rf /usr/share/zoneinfo/right
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
# This gives one file that needs nothing else, not even a C library.
RUN case "$TARGETARCH" in amd64) cpu=x86_64;; arm64) cpu=aarch64;; esac \
 && target=$cpu-unknown-linux-musl \
 && rustup target add "$target" \
 && RUSTFLAGS=-Clinker=rust-lld cargo build --release --locked --package lemmadb --target "$target" \
 && install -D "target/$target/release/lemmadb" /out/lemmadb \
 && install -d -o 10001 -g 10001 /out/data
COPY LICENSE NOTICE /out/

# The database, which is one file, and the time zones for it
FROM scratch AS lemmadb
LABEL org.opencontainers.image.source=https://github.com/reachjalil/lemmadb \
      org.opencontainers.image.description="A very small PostgreSQL-compatible database, with its core in Rattle. Research preview" \
      org.opencontainers.image.licenses=Apache-2.0
COPY --from=build /out/lemmadb /out/LICENSE /out/NOTICE /
COPY --from=build /usr/share/zoneinfo /usr/share/zoneinfo
COPY --from=build --chown=10001:10001 /out/data /data
USER 10001:10001
# There is no shutdown procedure, so `docker stop` needn't wait for one.
STOPSIGNAL SIGKILL
ENTRYPOINT ["/lemmadb"]
CMD ["/data"]
