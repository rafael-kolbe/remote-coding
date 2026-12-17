# syntax=docker/dockerfile:1
#
# The remote-coding container: the binary and what its tools need, nothing
# else. Claude Code stays on the host; it reaches the MCP server with
# `docker exec -i remote-coding remote-coding mcp`, so the desktop tools exist
# only while this container runs (see PLAN.md, "Decisões").

# Same compiler as rust-toolchain.toml, so the image builds what `make check`
# checked.
FROM rust:1.100-trixie AS build
WORKDIR /src
COPY . .
# Cache mounts keep crates and build artefacts between image builds; the
# binary is copied out because the target cache does not end up in the layer.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p remote-coding \
    && cp target/release/remote-coding /usr/local/bin/remote-coding

FROM debian:trixie-slim
# systemd-run: opened apps, URLs and files are started in the host user's
# systemd session over the shared session bus (`--launcher host-session`),
# so they appear on the PC's desktop and not inside this container.
RUN apt-get update \
    && apt-get install -y --no-install-recommends systemd \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /usr/local/bin/remote-coding /usr/local/bin/remote-coding
