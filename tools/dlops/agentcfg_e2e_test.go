package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"
)

type fakeCfgHub struct {
	mu       sync.Mutex
	tenant   string
	applies  bool
	posts    []string
	hbPolls  int
	cmdCount int
}

func (f *fakeCfgHub) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	f.mu.Lock()
	defer f.mu.Unlock()
	w.Header().Set("content-type", "application/json")
	switch {
	case r.Method == "GET" && r.URL.Path == "/admin/agents/ag1":
		f.hbPolls++
		cv, ap := 4, 4
		if f.applies && f.hbPolls > 2 && len(f.posts) > 0 {
			cv, ap = 5, 5
		}
		json.NewEncoder(w).Encode(map[string]any{"agent": map[string]any{"id": "ag1", "tenant_id": f.tenant,
			"heartbeat": map[string]any{"config_version": cv}, "launcher_cfg": map[string]any{"applied_version": ap, "digest": "d"}}})
	case r.Method == "POST":
		f.posts = append(f.posts, r.URL.Path)
		w.WriteHeader(202)
		if strings.HasSuffix(r.URL.Path, "/commands") {
			f.cmdCount++
			json.NewEncoder(w).Encode(map[string]any{"id": "c" + string(rune('0'+f.cmdCount))})
			return
		}
		w.Write([]byte(`{"config_version":5}`))
	case r.Method == "GET" && r.URL.Path == "/admin/commands":
		json.NewEncoder(w).Encode(map[string]any{"commands": []map[string]any{
			{"id": "c1", "status": "done", "result_output": "{\"written\":true}"},
			{"id": "c2", "status": "done", "result_output": "{\"v\":1}"}}})
	default:
		w.WriteHeader(404)
	}
}

func cfgEnv(t *testing.T, f *fakeCfgHub) *relEnv {
	srv := httptest.NewServer(f)
	t.Cleanup(srv.Close)
	t.Setenv("AGENT_HUB_ADMIN_TOKEN", "t")
	t.Setenv("AGENT_HUB_ACCESS_CLIENT_ID", "i")
	t.Setenv("AGENT_HUB_ACCESS_CLIENT_SECRET", "s")
	return &relEnv{hub: srv.URL, client: srv.Client()}
}

func cfgOpts() agentCfgOpts {
	return agentCfgOpts{agentID: "ag1", setting: "content_updates", value: true, timeout: 2 * time.Second, poll: time.Millisecond}
}

func TestAgentCfgE2EHappyPath(t *testing.T) {
	f := &fakeCfgHub{tenant: "az-azolo-demo", applies: true}
	var sb strings.Builder
	if err := runAgentCfgE2E(cfgEnv(t, f), &sb, cfgOpts()); err != nil {
		t.Fatal(err)
	}
	if len(f.posts) != 3 || !strings.HasSuffix(f.posts[0], "/actions/set_launcher_config") {
		t.Fatalf("posts %v", f.posts)
	}
	for _, want := range []string{"config_version 5", "apply_config: done", "launcher_state: done"} {
		if !strings.Contains(sb.String(), want) {
			t.Errorf("missing %q in %s", want, sb.String())
		}
	}
}

func TestAgentCfgE2ERefusesOtherTenants(t *testing.T) {
	for _, tn := range []string{"rt-azolo-demo-2027", "azolo-demo-2027", "other"} {
		f := &fakeCfgHub{tenant: tn, applies: true}
		err := runAgentCfgE2E(cfgEnv(t, f), &strings.Builder{}, cfgOpts())
		if err == nil || !strings.Contains(err.Error(), "refusing") {
			t.Fatalf("%s: err %v", tn, err)
		}
		if len(f.posts) != 0 {
			t.Fatalf("%s: wrote %v", tn, f.posts)
		}
	}
}

func TestAgentCfgE2ETimesOutWithoutHeartbeat(t *testing.T) {
	f := &fakeCfgHub{tenant: "az-azolo-demo"}
	o := cfgOpts()
	o.timeout = 50 * time.Millisecond
	err := runAgentCfgE2E(cfgEnv(t, f), &strings.Builder{}, o)
	if err == nil || !strings.Contains(err.Error(), "timeout") {
		t.Fatalf("err %v", err)
	}
}
