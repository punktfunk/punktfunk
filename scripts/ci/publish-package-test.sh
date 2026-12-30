#!/bin/sh
# Checks publish-package.sh against a registry that stores the package and still answers 500, as
# Gitea does when two uploads rebuild one index. Needs python3; run by packaging-lint.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dir=$(mktemp -d)
echo pkg >"$dir/a.deb"
cat >"$dir/registry.py" <<'PY'
import http.server, sys
fail, held = int(sys.argv[1]), False
class H(http.server.BaseHTTPRequestHandler):
    def end(self, code):
        self.send_response(code); self.send_header("Content-Length", "0"); self.end_headers()
    def do_DELETE(self):
        global held
        was, held = held, False
        self.end(204 if was else 404)
    def do_PUT(self):
        global fail, held
        self.rfile.read(int(self.headers["Content-Length"]))
        if held: return self.end(409)
        held = True
        fail -= 1
        self.end(500 if fail >= 0 else 201)
    def log_message(self, *a): pass
s = http.server.HTTPServer(("127.0.0.1", 0), H)
print(s.server_port, flush=True)
s.serve_forever()
PY
check() { # <uploads that answer 500> <expected exit code>
  python3 "$dir/registry.py" "$1" >"$dir/port" &
  pid=$!
  until [ -s "$dir/port" ]; do sleep 0.1; done
  url=http://127.0.0.1:$(cat "$dir/port")
  rc=0
  TOKEN=t PUBLISH_WAIT_S=0 sh "$here/publish-package.sh" "$url/v" "$url/upload" "$dir/a.deb" >"$dir/log" 2>&1 || rc=$?
  kill "$pid"
  wait "$pid" 2>/dev/null || true
  : >"$dir/port"
  [ "$rc" = "$2" ] || { cat "$dir/log"; echo "FAIL: $1 bad answers gave exit $rc, not $2"; exit 1; }
  echo "ok: $1 bad answers, exit $rc"
}
check 0 0
check 1 0
check 4 0
check 5 1
rm -r "$dir"
