package main

import (
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func adminEnvFor(t *testing.T, code int, body string) *relEnv {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(code)
		w.Write([]byte(body))
	}))
	t.Cleanup(srv.Close)
	t.Setenv("AGENT_HUB_ADMIN_TOKEN", "t")
	t.Setenv("AGENT_HUB_ACCESS_CLIENT_ID", "i")
	t.Setenv("AGENT_HUB_ACCESS_CLIENT_SECRET", "s")
	return &relEnv{hub: srv.URL, client: srv.Client()}
}

func TestAdminPrintFailsOnCloudflare403(t *testing.T) {
	e := adminEnvFor(t, 403, "<!DOCTYPE html><html><body>Cloudflare Access</body></html>")
	var err error
	out := captureStdout(t, func() { err = e.adminPrint("PUT", "/admin/releases/p/1.0.0", []byte("{}"), true) })
	if err == nil || !strings.Contains(err.Error(), "403") {
		t.Fatalf("want 403 error, got %v", err)
	}
	if !strings.Contains(out, "Cloudflare Access denied: check AGENT_HUB_ACCESS_*") || strings.Contains(out, "<html") {
		t.Fatalf("unexpected output %q", out)
	}
}

func TestAdminPrintOKAndJSONError(t *testing.T) {
	e := adminEnvFor(t, 200, "{\"ok\":true}")
	var err error
	out := captureStdout(t, func() { err = e.adminPrint("GET", "/x", nil, true) })
	if err != nil || !strings.Contains(out, "HTTP 200") {
		t.Fatalf("err=%v out=%q", err, out)
	}
	e = adminEnvFor(t, 409, "{\"error\":\"gate\"}")
	out = captureStdout(t, func() { err = e.adminPrint("GET", "/x", nil, false) })
	if err == nil || !strings.Contains(out, "gate") {
		t.Fatalf("err=%v out=%q", err, out)
	}
}

func TestCanaryStepsStopsOnHub403(t *testing.T) {
	root, dist := t.TempDir(), t.TempDir()
	if err := os.MkdirAll(filepath.Join(dist, "2.0.14"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dist, "2.0.14", "canary-launcher.json"), []byte("{}"), 0o644); err != nil {
		t.Fatal(err)
	}
	t.Setenv("DLOPS_ROOT", root)
	t.Setenv("DL_AGENT_DIST", dist)
	t.Setenv("REL_KIND", "launcher")
	e := adminEnvFor(t, 403, "<!DOCTYPE html><html>Cloudflare Access</html>")
	t.Setenv("DL_AGENT_HUB", e.hub)
	var err error
	out := captureStdout(t, func() {
		err = canarySteps("2.0.14", func(s []string) error {
			if s[0] != "canary" {
				return nil
			}
			return cmdRel(s)
		})
	})
	if err == nil || !strings.Contains(err.Error(), "403") {
		t.Fatalf("want 403 error, got %v", err)
	}
	if strings.Contains(out, "is on canary") {
		t.Fatalf("success line printed: %q", out)
	}
}

func TestAdminPrintNon401HTMLHasNoAccessHint(t *testing.T) {
	e := adminEnvFor(t, 502, "<html>Bad gateway</html>")
	var err error
	out := captureStdout(t, func() { err = e.adminPrint("GET", "/x", nil, true) })
	if err == nil || strings.Contains(out, "Cloudflare") || !strings.Contains(out, "HTTP 502") {
		t.Fatalf("err=%v out=%q", err, out)
	}
}
