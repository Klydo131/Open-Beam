# Open Beam as a container image: a single binary on a minimal base with a
# C++ runtime (the embedded DuckDB engine needs one), run as a non-root user.
#
#   docker volume create beam
#   docker run --rm -v beam:/data -e BEAM_ADMIN_PASSWORD='a long password' \
#     ghcr.io/klydo131/open-beam create-admin admin
#   docker run -d --restart unless-stopped -p 127.0.0.1:8787:8787 -v beam:/data ghcr.io/klydo131/open-beam
#
# Published only from release tags, with a signed build attestation.

FROM rust:1.100.0-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p beam-server \
 && mkdir -p /out/data/uploads \
 && cp target/release/beam /out/beam

# Debian 12 with libstdc++, no shell or package manager, user 65532.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/beam /usr/local/bin/beam
COPY container/beam.toml /etc/open-beam/beam.toml
COPY --from=build --chown=65532:65532 /out/data /data
VOLUME ["/data"]
EXPOSE 8787
ENTRYPOINT ["/usr/local/bin/beam", "--config", "/etc/open-beam/beam.toml", "--no-browser"]
CMD ["serve"]
