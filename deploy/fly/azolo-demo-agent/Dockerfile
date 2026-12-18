# syntax=docker/dockerfile:1.7
# RT-3936: Azolo Demo agent (az-azolo-demo) on Fly. The linux-x86_64 dl-agent is staged in R2
# dl-agent-builds/<version>/linux-x86_64/dl-agent; copy it next to this file before the Fly build (not committed).
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tar gzip coreutils \
    && rm -rf /var/lib/apt/lists/*
COPY dl-agent /usr/local/bin/dl-agent
# RT-3936: the hub applies config through the 2.x launcher, so the payload runs under the linux launcher
# (embeds the same dl-agent 2.0.x payload; build: docs/plans/rt-3936-hub-config-authority.md, stage it next to this file).
COPY dl-agent-launcher /usr/local/bin/dl-agent-launcher
# Entrypoint (RT-3936): first boot = no /data/.az-enrolled marker (a pre-existing identity from another tenant counts as foreign). Any foreign state in the volume is moved
# (kept, never deleted) to /data/.foreign-<ts>/, then the agent enrolls as a NEW agent of the hub tenant with the
# one-time code in the Fly secret DL_ENROLL_TOKEN, and saves its SQL login (azolo-demo-sql.internal, user dlagent,
# password from DL_AGENT_SQL_PASSWORD). Later boots keep the volume: no re-enroll, the hub owns config.
COPY <<'EOF' /entrypoint.sh
#!/bin/sh
set -eu
DATA="${DL_AGENT_DATA:-/data}"
HUB="${DL_HUB_URLS:-https://agent.pms.id.vn,https://agent-hub.vutq-sense.workers.dev}"
mkdir -p "$DATA"
if [ ! -f "$DATA/.az-enrolled" ]; then
  if [ -z "${DL_ENROLL_TOKEN:-}" ]; then
    echo "entrypoint: no identity.json and DL_ENROLL_TOKEN unset" >&2
    exit 1
  fi
  if [ -n "$(find "$DATA" -mindepth 1 -maxdepth 1 ! -name '.foreign-*' ! -name lost+found ! -name .az-enrolled 2>/dev/null | head -n 1)" ]; then
    old="$DATA/.foreign-$(date +%s)"
    mkdir -p "$old"
    find "$DATA" -mindepth 1 -maxdepth 1 ! -name '.foreign-*' ! -name lost+found -exec mv {} "$old"/ \;
    echo "entrypoint: moved foreign state to $old"
  fi
  /usr/local/bin/dl-agent enroll --hub "$HUB" --code "$DL_ENROLL_TOKEN" --data "$DATA"
  touch "$DATA/.az-enrolled"
  echo "entrypoint: enrolled"
  DL_AGENT_SQL_SERVER="${DL_AGENT_SQL_SERVER:-azolo-demo-sql.internal}" DL_AGENT_SQL_AUTH=sql \
    DL_AGENT_SQL_USER="${DL_AGENT_SQL_USER:-dlagent}" \
    /usr/local/bin/dl-agent sql-setup --databases SMILE_BO,SMILE_FO,SMILE_POS --data "$DATA" \
    || echo "entrypoint: sql-setup failed (hub config may supply it)" >&2
fi
exec /usr/local/bin/dl-agent-launcher run --data "$DATA"
EOF
RUN chmod 0755 /usr/local/bin/dl-agent /usr/local/bin/dl-agent-launcher /entrypoint.sh
ENV DL_AGENT_DATA=/data
ENTRYPOINT ["/entrypoint.sh"]
