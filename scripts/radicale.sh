#!/bin/sh
# Starts a throwaway Radicale CalDAV server on 127.0.0.1:5232 for the
# integration test (AGENTS.md §9). Any user/password is accepted.
#   scripts/radicale.sh && TOMO_RADICALE_URL=http://127.0.0.1:5232 \
#     cargo test -p tomo-sync --test radicale
set -eu
dir=$(mktemp -d)
cat > "$dir/config" <<'CONF'
[server]
hosts = 0.0.0.0:5232
[auth]
type = none
[storage]
filesystem_folder = /data/collections
[rights]
type = owner_only
CONF
docker rm -f tomo-radicale >/dev/null 2>&1 || true
docker run -d --rm --name tomo-radicale -p 127.0.0.1:5232:5232 \
  -v "$dir/config:/etc/radicale/config:ro" python:3.12-slim \
  sh -c "pip install -q 'radicale==3.*' && python -m radicale --config /etc/radicale/config" >/dev/null
for _ in $(seq 1 60); do
  if curl -s -o /dev/null -u probe:x http://127.0.0.1:5232/; then echo "Radicale up"; exit 0; fi
  sleep 2
done
echo "Radicale did not start" >&2
exit 1
