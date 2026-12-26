# Antilia Status as one static binary on an empty image: docs/installing.md. The builder is pinned by its digest, the
# tag kept to be read; it is Alpine, whose musl links the binary statically, SQLite with it.
FROM rust:1.94-alpine@sha256:77237dd363a0b127bb5ef532c2d64c0deb380b738e43a9c4bdac73398d6d0a08 AS build
RUN apk add --no-cache ca-certificates musl-dev
WORKDIR /src
COPY . .
# How many jobs compile at once: as many as the machine has processors, unless given.
ARG CARGO_BUILD_JOBS
RUN CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --release --locked \
	&& install -D -m 755 target/release/antilia-status /out/antilia-status \
	&& install -d -m 700 /empty/data

# The binary, the root certificates it checks others' with, and the folder of what it keeps, which a volume takes its
# owner and mode from. No shell and no other program. It runs as nobody (65534), also on a read-only file system: SQLite's
# temporary files go to the volume too.
FROM scratch
COPY --from=build /out/antilia-status /antilia-status
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build --chown=65534:65534 /empty/ /
USER 65534:65534
ENV ANTILIA_LISTEN=0.0.0.0:3000 ANTILIA_DATA=/data TMPDIR=/data SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt
VOLUME /data
EXPOSE 3000
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["/antilia-status", "health"]
ENTRYPOINT ["/antilia-status"]
