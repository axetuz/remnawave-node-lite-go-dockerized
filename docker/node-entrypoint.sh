#!/bin/sh
# Starts remnanode-lite from the volume filled by remnago-updater and restarts
# it whenever the updater publishes a new build (build.json changes).
set -u

DIR="${REMNAGO_DIR:-/opt/remnago}"
BIN="$DIR/remnanode-lite"
MARKER="$DIR/build.json"
POLL="${UPDATE_POLL_SECONDS:-15}"

log() { echo "[entrypoint] $*"; }
marker_id() { cksum "$MARKER" 2>/dev/null | cut -d' ' -f1,2; }

child=""
sleeper=""
shutdown() {
	log "получен сигнал, останавливаю remnanode-lite"
	[ -n "$sleeper" ] && kill "$sleeper" 2>/dev/null
	if [ -n "$child" ]; then
		kill -TERM "$child" 2>/dev/null
		wait "$child" 2>/dev/null
	fi
	exit 0
}
trap shutdown TERM INT

# Wait for the first build.
waited=0
while [ ! -x "$BIN" ] || [ ! -s "$MARKER" ]; do
	[ $((waited % 30)) -eq 0 ] && log "жду бинарь от remnago-updater в $DIR (первая сборка занимает 1-3 минуты)…"
	sleep 5 & sleeper=$!
	wait "$sleeper"
	sleeper=""
	waited=$((waited + 5))
done

# Geo files sanity check (xray reads them via XRAY_LOCATION_ASSET=$GEO_DIR).
for f in geoip.dat geosite.dat; do
	[ -s "${GEO_DIR:-/usr/local/share/xray}/$f" ] || log "ВНИМАНИЕ: нет ${GEO_DIR:-/usr/local/share/xray}/$f"
done
[ -s "${ASN_DB_PATH:-}" ] || log "ВНИМАНИЕ: ASN-база ${ASN_DB_PATH:-<не задана>} отсутствует — asList в плагинах будет пустым"

while :; do
	current="$(marker_id)"
	log "запуск: $("$BIN" version 2>&1 | head -n1)"
	log "NODE_PORT=${NODE_PORT:-} XRAY_BIN=${XRAY_BIN:-} GEO_DIR=${GEO_DIR:-} ASN_DB_PATH=${ASN_DB_PATH:-}"
	"$BIN" &
	child=$!
	restart=0
	while kill -0 "$child" 2>/dev/null; do
		sleep "$POLL" & sleeper=$!
		wait "$sleeper"
		sleeper=""
		new="$(marker_id)"
		if [ -n "$new" ] && [ "$new" != "$current" ] && [ -x "$BIN" ]; then
			log "обнаружена новая сборка — перезапускаю remnanode-lite"
			restart=1
			kill -TERM "$child" 2>/dev/null
			break
		fi
	done
	wait "$child"
	code=$?
	child=""
	[ "$restart" -eq 1 ] && continue
	log "remnanode-lite завершился с кодом $code"
	exit "$code"
done
