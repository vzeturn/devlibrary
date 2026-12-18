package main

// RT-3936 S9: end-to-end check of the hub-held launcher config on the Azolo Demo agent.
//
//	dlops agentcfg-e2e <agent_id> [--revert] [--setting=content_updates] [--timeout=120s]
//
// Sets one launcher setting through POST /admin/agents/:id/actions/set_launcher_config (true, or
// false with --revert), waits until the heartbeat shows the new config_version and
// launcher_cfg.applied_version, enqueues apply_config and launcher_state, waits for both results
// and prints the hub agent view and the results. Allow-list: an agent of tenant az-azolo-demo
// only; every other agent (Azolo Demo 2027 included) is refused before anything is written.
// Credentials as in rel.go (AGENT_HUB_ADMIN_TOKEN + Access client id/secret).

import (
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"net/url"
	"os"
	"strings"
	"time"
)

const agentCfgTenant = "az-azolo-demo"

type agentCfgOpts struct {
	agentID, setting string
	value            bool
	timeout, poll    time.Duration
}

func cmdAgentCfgE2E(args []string) error {
	fs := flag.NewFlagSet("agentcfg-e2e", flag.ContinueOnError)
	revert := fs.Bool("revert", false, "set the setting to false instead of true")
	setting := fs.String("setting", "content_updates", "launcher setting (boolean)")
	timeout := fs.Duration("timeout", 120*time.Second, "wait per step")
	if err := fs.Parse(args); err != nil {
		return err
	}
	if fs.NArg() != 1 {
		return fmt.Errorf("usage: dlops agentcfg-e2e <agent_id> [--revert] [--setting=name] [--timeout=120s]")
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	return runAgentCfgE2E(newRelEnv(root), os.Stdout, agentCfgOpts{
		agentID: fs.Arg(0), setting: *setting, value: !*revert, timeout: *timeout, poll: 3 * time.Second,
	})
}

func (e *relEnv) adminJSON(method, path string, in any, out any) error {
	var body []byte
	if in != nil {
		body, _ = json.Marshal(in)
	}
	st, b, err := e.admin(method, path, body)
	if err != nil {
		return err
	}
	if st >= 300 {
		return fmt.Errorf("%s %s: HTTP %d", method, path, st)
	}
	if out == nil {
		return nil
	}
	return json.Unmarshal(b, out)
}

type cfgAgentView struct {
	ID          string         `json:"id"`
	TenantID    string         `json:"tenant_id"`
	Heartbeat   map[string]any `json:"heartbeat"`
	LauncherCfg map[string]any `json:"launcher_cfg"`
}

func (a *cfgAgentView) applied() (int64, bool) {
	v, ok := a.LauncherCfg["applied_version"].(float64)
	return int64(v), ok
}

func runAgentCfgE2E(e *relEnv, w io.Writer, o agentCfgOpts) error {
	var got struct {
		Agent cfgAgentView `json:"agent"`
	}
	if err := e.adminJSON("GET", "/admin/agents/"+url.PathEscape(o.agentID), nil, &got); err != nil {
		return err
	}
	if got.Agent.TenantID != agentCfgTenant {
		return fmt.Errorf("refusing agent %s: tenant %q is not %s (allow-list)", o.agentID, got.Agent.TenantID, agentCfgTenant)
	}
	fmt.Fprintf(w, "before: launcher_cfg=%s\n", mustJSON(got.Agent.LauncherCfg))

	var verb struct {
		ConfigVersion int64 `json:"config_version"`
	}
	if err := e.adminJSON("POST", "/admin/agents/"+url.PathEscape(o.agentID)+"/actions/set_launcher_config", map[string]any{o.setting: o.value}, &verb); err != nil {
		return err
	}
	fmt.Fprintf(w, "set %s=%v -> config_version %d\n", o.setting, o.value, verb.ConfigVersion)

	deadline := time.Now().Add(o.timeout)
	var view cfgAgentView
	for {
		var cur struct {
			Agent cfgAgentView `json:"agent"`
		}
		if err := e.adminJSON("GET", "/admin/agents/"+url.PathEscape(o.agentID), nil, &cur); err != nil {
			return err
		}
		view = cur.Agent
		hb, _ := view.Heartbeat["config_version"].(float64)
		if ap, ok := view.applied(); ok && ap >= verb.ConfigVersion && int64(hb) >= verb.ConfigVersion {
			break
		}
		if time.Now().After(deadline) {
			return fmt.Errorf("timeout after %s: no heartbeat applied config_version %d (launcher_cfg=%s)", o.timeout, verb.ConfigVersion, mustJSON(view.LauncherCfg))
		}
		time.Sleep(o.poll)
	}
	fmt.Fprintf(w, "heartbeat applied: launcher_cfg=%s\n", mustJSON(view.LauncherCfg))

	ids := map[string]string{}
	for _, kind := range []string{"apply_config", "launcher_state"} {
		var c struct {
			ID string `json:"id"`
		}
		if err := e.adminJSON("POST", "/admin/commands", map[string]any{"agent_id": o.agentID, "kind": kind, "args": map[string]any{}}, &c); err != nil {
			return err
		}
		ids[kind] = c.ID
	}
	for _, kind := range []string{"apply_config", "launcher_state"} {
		// --timeout is the wait per step: a command is delivered on the agent's next poll (~60 s),
		// so it gets its own window instead of what the config step left over (RT-3936).
		deadline = time.Now().Add(o.timeout)
		for {
			var list struct {
				Commands []struct {
					ID           string  `json:"id"`
					Status       string  `json:"status"`
					ResultOutput *string `json:"result_output"`
				} `json:"commands"`
			}
			if err := e.adminJSON("GET", "/admin/commands?agent_id="+url.QueryEscape(o.agentID), nil, &list); err != nil {
				return err
			}
			done := false
			for _, c := range list.Commands {
				if c.ID != ids[kind] || (c.Status != "done" && c.Status != "failed" && c.Status != "expired") {
					continue
				}
				out := ""
				if c.ResultOutput != nil {
					out = strings.TrimSpace(*c.ResultOutput)
				}
				fmt.Fprintf(w, "%s: %s %s\n", kind, c.Status, out)
				if c.Status != "done" {
					return fmt.Errorf("%s ended %s", kind, c.Status)
				}
				done = true
			}
			if done {
				break
			}
			if time.Now().After(deadline) {
				return fmt.Errorf("timeout after %s: no result for %s", o.timeout, kind)
			}
			time.Sleep(o.poll)
		}
	}
	return nil
}

func mustJSON(v any) string {
	b, _ := json.Marshal(v)
	return string(b)
}
