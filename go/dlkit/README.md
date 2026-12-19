# dlkit (Go)

Go twin of dl-rt-client / dl-config / dl-log for Go consumers (cc-admin). Standard library only.

- `rtclient`: Request Tracking hub client over the MCP `run` tool (paging, SSE, envelope).
- `config`: layered config, defaults then JSON file then env (`PREFIX_A__B` -> `a.b`); same rules as dl-config.
- `config.Load[T]` / `config.Watcher[T]`: typed JSON snapshot (camelCase keys only), poll reload, last good snapshot kept on parse error.
- `log.NewStd`: logger with the Go log prefix `2006/01/02 15:04:05`.
- `rtclient.Sprints`: list_sprints; `Request` carries description, kind, created_at, waiting_until, sprint_id.
- `log`: slog JSON/text logger with secret scrubbing of common token keys.
