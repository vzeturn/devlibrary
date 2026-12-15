# dlkit (Go)

Go twin of dl-rt-client / dl-config / dl-log for Go consumers (cc-admin). Standard library only.

- `rtclient`: Request Tracking hub client over the MCP `run` tool (paging, SSE, envelope).
- `config`: layered config, defaults then JSON file then env (`PREFIX_A__B` -> `a.b`); same rules as dl-config.
- `log`: slog JSON/text logger with secret scrubbing of common token keys.
