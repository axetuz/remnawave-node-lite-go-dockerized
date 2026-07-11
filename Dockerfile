# --- Stage 1 - Build bins ---
FROM golang:1.26-alpine AS builder

WORKDIR /app
RUN apk add --no-cache git
RUN git clone --depth 1 https://github.com/ike-sh/remnawave-node-lite-go.git .

RUN CGO_ENABLED=0 GOOS=linux go build -ldflags="-s -w" -o remnanode-lite ./cmd/remnanode-lite

# Util for gen ASN-bases
RUN CGO_ENABLED=0 GOOS=linux go build -ldflags="-s -w" -o asn-builder ./cmd/asn-builder

# --- Stage 2 - gen ASN-bases (asn-prefixes.bin) ---
FROM alpine:3.19 AS asn-data
RUN apk add --no-cache curl
COPY --from=builder /app/asn-builder /usr/local/bin/asn-builder
RUN mkdir -p /usr/local/share/asn && \
    curl -fsSL https://iptoasn.com/data/ip2asn-combined.tsv.gz -o /tmp/ip2asn.tsv.gz && \
    gunzip -c /tmp/ip2asn.tsv.gz > /tmp/ip2asn.tsv && \
    asn-builder -in /tmp/ip2asn.tsv -out /usr/local/share/asn/asn-prefixes.bin && \
    rm -f /tmp/ip2asn.tsv.gz /tmp/ip2asn.tsv

# --- Stage 3 - final build ---
FROM alpine:3.19

WORKDIR /app

RUN apk add --no-cache ca-certificates curl nftables iproute2 bash unzip

RUN mkdir -p /etc/remnanode /var/lib/remnanode /var/log/remnanode /usr/local/share/xray /usr/local/share/asn /run/remnanode

# rw-core
RUN ARCH=$(uname -m) && \
    if [ "$ARCH" = "x86_64" ]; then XRAY_ARCH="64"; \
    elif [ "$ARCH" = "aarch64" ]; then XRAY_ARCH="arm64-v8a"; \
    else XRAY_ARCH="64"; fi && \
    curl -L -o /tmp/xray.zip "https://github.com/XTLS/Xray-core/releases/download/v26.6.27/Xray-linux-${XRAY_ARCH}.zip" && \
    unzip /tmp/xray.zip -d /tmp && \
    mv /tmp/xray /usr/local/bin/rw-core && \
    mv /tmp/geoip.dat /tmp/geosite.dat /usr/local/share/xray/ && \
    chmod +x /usr/local/bin/rw-core && \
    rm -rf /tmp/xray*

# Ready ASN-base
COPY --from=asn-data /usr/local/share/asn/asn-prefixes.bin /usr/local/share/asn/asn-prefixes.bin

COPY --from=builder /app/remnanode-lite /usr/local/bin/remnanode-lite
RUN chmod +x /usr/local/bin/remnanode-lite

# entrypoint
RUN cat > /entrypoint.sh << 'EOF'
#!/bin/sh
echo "=== Starting remnanode-lite ==="
echo "NODE_PORT=$NODE_PORT"
echo "SECRET_KEY_FILE=$SECRET_KEY_FILE"
echo "ASN_DB_PATH=$ASN_DB_PATH"
exec /usr/local/bin/remnanode-lite
EOF
RUN chmod +x /entrypoint.sh

EXPOSE 2222
VOLUME ["/var/lib/remnanode", "/var/log/remnanode"]

ENTRYPOINT ["/entrypoint.sh"]
