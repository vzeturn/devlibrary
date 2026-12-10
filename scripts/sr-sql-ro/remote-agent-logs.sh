# shellcheck shell=bash
# Runs on the demo host (see agent-logs.sh, which sets DAY). Prints aggregates only.
set -eu
python3 - "$DAY" /srv/agent/data/logs/agent*.log <<'EOF'
import sys, re, collections
day_arg, files = sys.argv[1], sys.argv[2:]
done, timing = [], []
for path in files:
    for line in open(path, errors='replace'):
        if 'op=fo.reservation.list ' not in line:
            continue
        ts = line[:16]
        if not re.match(r'\d{4}-\d\d-\d\dT\d\d:\d\d$', ts):
            continue
        if 'agent.op.done' in line:
            m = re.search(r'status=([a-z_]+) code="?([A-Z0-9_]*)"? ms=(\d+)', line)
            if m:
                done.append((ts, m[1], m[2], int(m[3])))
        elif 'exec.op.timing' in line:
            m = re.search(r'pool_wait_ms=(\d+) sql_ms=(\d+)', line)
            if m:
                timing.append((ts, int(m[1]), int(m[2])))
done.sort()

def pcts(values):
    a = sorted(values)
    if not a:
        return '-'
    at = lambda p: a[min(len(a) - 1, int(p * len(a)))]
    return '%d/%d/%d' % (at(.5), at(.95), a[-1])

print('day results codes | ok_ms p50/p95/max | pool_wait_ms p50/p95/max | sql_ms p50/p95/max')
for day in sorted({d[0][:10] for d in done}):
    x = [d for d in done if d[0].startswith(day)]
    codes = collections.Counter(d[2] or d[1] for d in x)
    print(day, len(x), dict(codes), '|', pcts(d[3] for d in x if d[1] == 'applied'), '|',
          pcts(t[1] for t in timing if t[0].startswith(day)), '|',
          pcts(t[2] for t in timing if t[0].startswith(day)))

print('--- %s, last 40 active minutes: minute results errors max_ms' % day_arg)
minutes = collections.OrderedDict()
for d in done:
    if d[0].startswith(day_arg):
        minutes.setdefault(d[0], []).append(d)
for minute, v in list(minutes.items())[-40:]:
    print(minute, len(v), dict(collections.Counter(d[2] or d[1] for d in v if d[1] != 'applied')), max(d[3] for d in v))
EOF
