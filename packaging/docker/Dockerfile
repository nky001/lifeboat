# Lifeboat in a container. Built by the release workflow from the release
# binaries (bin/amd64/lifeboat and bin/arm64/lifeboat), with no compilation.
#
# Lifeboat drives the host's Docker Engine and runs `docker compose` against your
# project's files, so it needs the Docker socket and the project directory at the
# same path as on the host:
#
#   docker run --rm -it \
#     -v /var/run/docker.sock:/var/run/docker.sock \
#     -v "$PWD:$PWD" -w "$PWD" \
#     -v lifeboat-state:/var/lib/lifeboat \
#     ghcr.io/nky001/lifeboat check --candidate app=example/app:2.0
#
# Access to the Docker socket is equivalent to root on the host.

# docker:28-cli includes the Docker CLI and the Compose plugin.
FROM docker:28-cli@sha256:625d9431a9f54c5a2bc90f24f0e1c3d55b1349fd857dd85035f98c2c9acbdd4d

ARG TARGETARCH
ARG VERSION
COPY --chmod=0755 bin/${TARGETARCH}/lifeboat /usr/local/bin/lifeboat

ENV LIFEBOAT_STATE_DIR=/var/lib/lifeboat
VOLUME ["/var/lib/lifeboat"]

LABEL org.opencontainers.image.title="Lifeboat" \
      org.opencontainers.image.description="Rehearse a Docker Compose upgrade on an isolated copy of your data" \
      org.opencontainers.image.url="https://lifeboat.niti.life" \
      org.opencontainers.image.source="https://github.com/nky001/lifeboat" \
      org.opencontainers.image.documentation="https://lifeboat.niti.life/install.html" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.vendor="nky001" \
      org.opencontainers.image.version="${VERSION}" \
      io.modelcontextprotocol.server.name="io.github.nky001/lifeboat"

ENTRYPOINT ["lifeboat"]
CMD ["--help"]
