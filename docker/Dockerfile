# The published Slug release on Debian, for trying Slug without installing it.
# See docs/reference/docker.md. The release is downloaded, not built:
#
#   docker build --build-arg SLUG_VERSION=0.9.0 -t slug docker
FROM debian:trixie-slim

ARG SLUG_VERSION
# Set by the builder to the platform being built.
ARG TARGETARCH

# `curl` fetches clutches, and `slug.db.sqlite` loads the system SQLite. `tini`
# passes signals on and reaps what a program leaves behind.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl libsqlite3-0 tini \
    && rm -rf /var/lib/apt/lists/*

RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) platform=linux-x86_64 ;; \
      arm64) platform=linux-aarch64 ;; \
      *) echo "no Slug release for $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    test -n "$SLUG_VERSION" || { echo "set --build-arg SLUG_VERSION" >&2; exit 1; }; \
    release="https://github.com/sluglang/slug-rs/releases/download/v$SLUG_VERSION"; \
    archive="slug-$SLUG_VERSION-$platform.tar.gz"; \
    cd /tmp; \
    curl --fail --silent --show-error --location --retry 3 --remote-name "$release/$archive"; \
    curl --fail --silent --show-error --location --retry 3 --remote-name "$release/SHA256SUMS"; \
    grep " $archive\$" SHA256SUMS | sha256sum --check --strict; \
    mkdir /opt/slug; \
    tar -xzf "$archive" -C /opt/slug --strip-components=1; \
    rm "$archive" SHA256SUMS

# Programs run unprivileged, in a directory of their own, where what they write
# stays. Fetched clutches go to ~/.slug.
RUN useradd --create-home --uid 10001 slug \
    && install -d -o slug -g slug /work /home/slug/.slug
USER slug
WORKDIR /work
ENV PATH=/opt/slug/bin:$PATH

ENTRYPOINT ["tini", "--", "slug"]
CMD ["--help"]
