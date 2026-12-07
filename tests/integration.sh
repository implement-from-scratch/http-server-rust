#!/bin/sh
# Integration tests: serve a generated directory, run tests/integration.py
# against the real server, then stop it with SIGINT and require a clean exit.
# Usage: tests/integration.sh ./http_server [wrapper...]  (the same script as http-server-c's)
# A wrapper (for example "valgrind --error-exitcode=1") runs the server.
set -u

SERVER=$1
shift
case "$SERVER" in
    /*) ;;
    *) SERVER="$(pwd)/$SERVER" ;;
esac
HERE=$(cd "$(dirname "$0")" && pwd)

WORK=$(mktemp -d)
LOG="$WORK/server.log"
ROOT="$WORK/root"
SERVER_PID=""
cleanup() {
    if [ -n "$SERVER_PID" ]; then
        kill "$SERVER_PID" 2> /dev/null
        wait "$SERVER_PID" 2> /dev/null
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

# Document root: a page, a text file, a directory with an index, a large
# binary file, a file whose name needs escaping, and a symbolic link that
# points outside the root.
mkdir -p "$ROOT/docs" "$WORK/outside"
printf '<h1>home</h1>\n' > "$ROOT/index.html"
printf 'hello\n' > "$ROOT/hello.txt"
printf '<h1>docs</h1>\n' > "$ROOT/docs/index.html"
printf 'spaced\n' > "$ROOT/a b.txt"
head -c 5242880 /dev/urandom > "$ROOT/big.bin"
printf 'secret\n' > "$WORK/outside/secret.txt"
ln -s "$WORK/outside/secret.txt" "$ROOT/escape.txt"

attempt=0
while [ $attempt -lt 5 ]; do
    attempt=$((attempt + 1))
    PORT=$(( (($$ + attempt * 7919) % 20000) + 20000 ))
    : > "$LOG"
    "$@" "$SERVER" -p "$PORT" -r "$ROOT" -t 2 > "$LOG" 2>&1 &
    SERVER_PID=$!
    i=0
    while [ $i -lt 200 ] && ! grep -q "^Serving" "$LOG" && kill -0 "$SERVER_PID" 2> /dev/null; do
        sleep 0.1
        i=$((i + 1))
    done
    if grep -q "^Serving" "$LOG"; then
        break
    fi
    kill "$SERVER_PID" 2> /dev/null
    wait "$SERVER_PID" 2> /dev/null
    SERVER_PID=""
done
if [ -z "$SERVER_PID" ]; then
    echo "FAIL: server did not start"
    cat "$LOG"
    exit 1
fi

python3 "$HERE/integration.py" "$PORT" "$ROOT"
status=$?

kill -INT "$SERVER_PID"
wait "$SERVER_PID"
server_status=$?
SERVER_PID=""
if [ $server_status -ne 0 ] || ! grep -q "^Shutting down" "$LOG"; then
    echo "FAIL: server did not shut down cleanly (status $server_status)"
    status=1
fi
if [ $status -ne 0 ]; then
    echo "--- server log ---"
    tail -n 40 "$LOG"
fi
exit $status
