#!/usr/bin/env sh
# Local Horizon 26.4.1 server runner (Linux/macOS shell counterpart of start.bat).
#
# The engine folder is assembled on Windows by prepare-engine.ps1. On Linux/macOS build a
# standalone dedicated-server engine with `horizon-launcher native-build <mod-folder>
# --server-output DIR --version TAG --trust-native-code` and point engine.path in server.toml at it.
set -eu

DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
HORIZON_SERVER="${HORIZON_SERVER:-$DIR/horizon/horizon-server}"
if [ ! -x "$HORIZON_SERVER" ]; then
    if command -v horizon-server >/dev/null 2>&1; then
        HORIZON_SERVER="$(command -v horizon-server)"
    else
        echo "horizon-server not found. Put it in test-server/horizon/ or set HORIZON_SERVER." >&2
        exit 1
    fi
fi

if [ ! -f "$DIR/resources/horizon-resources.json" ]; then
    echo "Prepared game files not found in test-server/resources." >&2
    echo "Run: horizon-prepare --prepare --server-jar PATH --output \"$DIR/resources\"" >&2
    exit 1
fi

exec "$HORIZON_SERVER" --dir "$DIR" run "$@"
