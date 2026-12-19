package main

import (
	"net/http"
	"net/http/httptest"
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
	if strings.Contains(out, "is on canary") {
		t.Fatal("success line printed")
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
