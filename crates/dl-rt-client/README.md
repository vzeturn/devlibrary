# dl-rt-client

Blocking, typed client for the Request Tracking (RT) hub. The hub speaks MCP over HTTP;
all calls go through its code-mode `run` tool (`rt.list_requests({...})` and friends).
Built on dl-http, dl-json, dl-jwt (token expiry) and dl-log; configured from dl-config
(`rt.url`, `rt.token`) or from the `mcpServers.rt` entry of `~/.claude.json`.

```rust,no_run
use dl_rt_client::{RtClient, RtConfig};
let cfg = RtConfig::from_claude_json("/home/me/.claude.json")?;
let rt = RtClient::new(cfg)?;
for r in rt.requests(&["approved"])? { println!("{} {}", r.code, r.title); }
# Ok::<(), dl_rt_client::Error>(())
```

Calls: `projects`, `requests(statuses)`, `get(id)`, `comment(id, text)`, `confirm(id, verification, tests)`,
and `run(code)` for anything else. Long replies come in pages and are joined; the
`{"result": X}` envelope is removed. Tests use a local fake server only.

Replaces: the hand-written MCP client in cc-admin (`internal/dispatch/rt.go`, Go twin: `go/dlkit/rtclient`).
