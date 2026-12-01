# syntax=docker/dockerfile:1
# Runtime image of the node. remnanode-lite itself and the ASN database are NOT
# built here: remnago-updater builds them (stripped + UPX) into the shared
# volume /opt/remnago, so this image needs no Go toolchain and rebuilds fast.

ARG ALPINE_VERSION=3.22

# --- Stage 1: fetch rw-core (Xray), geo files and geocheck, verify checksums ---
FROM alpine:${ALPINE_VERSION} AS fetch
ARG TARGETARCH
# Node 3.4.1 / remnanode-lite v1.4.0 baselines
ARG XRAY_VERSION=v26.7.28
ARG GEOCHECK_VERSION=0.3.0
RUN apk add --no-cache curl unzip
WORKDIR /fetch
RUN set -eu; \
    arch="${TARGETARCH:-$(uname -m)}"; \
    case "$arch" in \
      amd64|x86_64)  XRAY_ARCH=64;        GEO_ARCH=amd64 ;; \
      arm64|aarch64) XRAY_ARCH=arm64-v8a; GEO_ARCH=arm64 ;; \
      *) echo "unsupported architecture: $arch" >&2; exit 1 ;; \
    esac; \
    base="https://github.com/XTLS/Xray-core/releases/download/${XRAY_VERSION}/Xray-linux-${XRAY_ARCH}.zip"; \
    curl -fsSL --retry 3 -o xray.zip "$base"; \
    curl -fsSL --retry 3 -o xray.zip.dgst "$base.dgst"; \
    sha="$(sed -n 's/^SHA2-256= *//p' xray.zip.dgst)"; \
    [ -n "$sha" ] && echo "$sha  xray.zip" | sha256sum -c -; \
    unzip -q xray.zip xray geoip.dat geosite.dat; \
    test -s geoip.dat && test -s geosite.dat; \
    chmod 0755 xray && ./xray version | head -n1; \
    gbase="https://github.com/remnawave/geocheck/releases/download/v${GEOCHECK_VERSION#v}"; \
    garch="geocheck_linux_${GEO_ARCH}.tar.gz"; \
    curl -fsSL --retry 3 -o "$garch" "$gbase/$garch"; \
    curl -fsSL --retry 3 -o checksums.txt "$gbase/checksums.txt"; \
    grep -E "^[0-9a-f]{64}  ${garch}\$" checksums.txt | sha256sum -c -; \
    tar -xzf "$garch" geocheck; \
    chmod 0755 geocheck && ./geocheck --help >/dev/null 2>&1; \
    ls -la /fetch

# --- Stage 2: runtime ---
FROM alpine:${ALPINE_VERSION}

# nftables + iproute2 (ss): plugin IP blocking / connection kill (CAP_NET_ADMIN)
RUN apk add --no-cache ca-certificates tzdata nftables iproute2 \
    && mkdir -p /etc/remnanode /var/lib/remnanode /var/log/remnanode \
                /usr/local/share/xray /run/remnanode /opt/remnago

# rw-core must be a symlink to the stock core: remnanode-lite swaps it to
# xray-custom when the panel pushes a custom core and restores it back.
COPY --from=fetch --chmod=0755 /fetch/xray /usr/local/bin/xray
RUN ln -s /usr/local/bin/xray /usr/local/bin/rw-core
COPY --from=fetch --chmod=0644 /fetch/geoip.dat /fetch/geosite.dat /usr/local/share/xray/
COPY --from=fetch --chmod=0755 /fetch/geocheck /usr/local/bin/geocheck
COPY --chmod=0755 docker/node-entrypoint.sh /entrypoint.sh

ENV XRAY_BIN=/usr/local/bin/rw-core \
    GEOCHECK_BIN=/usr/local/bin/geocheck \
    GEO_DIR=/usr/local/share/xray \
    LOG_DIR=/var/log/remnanode \
    DATA_DIR=/var/lib/remnanode \
    ASN_DB_PATH=/opt/remnago/asn-prefixes.bin \
    INTERNAL_SOCKET_PATH=/run/remnanode/internal.sock

WORKDIR /var/lib/remnanode
VOLUME ["/var/lib/remnanode", "/var/log/remnanode"]
ENTRYPOINT ["/entrypoint.sh"]
