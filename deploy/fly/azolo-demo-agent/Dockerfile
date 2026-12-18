# syntax=docker/dockerfile:1.7
# RT-3936: Azolo Demo agent (az-azolo-demo) on Fly. The linux-x86_64 dl-agent is staged in R2
# dl-agent-builds/<version>/linux-x86_64/dl-agent; copy it next to this file before the Fly build (not committed).
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tar gzip coreutils \
    && rm -rf /var/lib/apt/lists/*
COPY dl-agent /usr/local/bin/dl-agent
# Entrypoint: first boot only, an empty data volume is seeded from AGENT_STATE_B64 (base64 of the agent
# state directory as tar or tar.gz). Later boots keep the volume: no re-enroll, the hub owns config.
COPY <<'EOF' /entrypoint.sh
#!/bin/sh
set -eu
DATA="${DL_AGENT_DATA:-/data}"
mkdir -p "$DATA"
if [ -z "$(ls -A "$DATA" 2>/dev/null)" ]; then
  if [ -z "${AGENT_STATE_B64:-}" ]; then
    echo "entrypoint: data dir empty and AGENT_STATE_B64 unset" >&2
    exit 1
  fi
  tmp="$(mktemp)"
  printf '%s' "$AGENT_STATE_B64" | base64 -d > "$tmp"
  if gzip -t "$tmp" 2>/dev/null; then tar -xzf "$tmp" -C "$DATA"; else tar -xf "$tmp" -C "$DATA"; fi
  rm -f "$tmp"
  echo "entrypoint: seeded $DATA from AGENT_STATE_B64"
fi
exec /usr/local/bin/dl-agent run --data "$DATA"
EOF
RUN chmod 0755 /usr/local/bin/dl-agent /entrypoint.sh
ENV DL_AGENT_DATA=/data
ENTRYPOINT ["/entrypoint.sh"]
