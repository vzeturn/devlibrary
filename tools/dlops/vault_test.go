package main

import (
	"encoding/base64"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func fakeBin(t *testing.T, name, body string) {
	t.Helper()
	bin := t.TempDir()
	if err := os.WriteFile(filepath.Join(bin, name), []byte("#!/bin/sh\n"+body+"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin+":"+os.Getenv("PATH"))
}

func TestVaultUnsealSendsShare(t *testing.T) {
	fakeBin(t, "gpg", "echo plainshare")
	var got string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		b, _ := io.ReadAll(r.Body)
		got = r.Method + " " + r.URL.Path + " " + string(b)
		w.Write([]byte("{\"sealed\":true,\"progress\":1,\"t\":2}"))
	}))
	defer srv.Close()
	f := filepath.Join(t.TempDir(), "shares.json")
	os.WriteFile(f, []byte("{\"unseal_keys_b64_pgp\":[\""+base64.StdEncoding.EncodeToString([]byte("x"))+"\"],\"threshold\":2}"), 0o600)
	t.Setenv("BAO_ADDR", srv.URL)
	if err := vaultUnseal([]string{f, "0"}); err != nil {
		t.Fatal(err)
	}
	if got != "PUT /v1/sys/unseal {\"key\":\"plainshare\"}" {
		t.Errorf("request %q", got)
	}
	if vaultUnseal([]string{f, "7"}) == nil {
		t.Error("bad index accepted")
	}
}

func TestVaultBackupUploads(t *testing.T) {
	fakeBin(t, "bao", "echo snap >\"$5\"")
	var path, auth, body string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		b, _ := io.ReadAll(r.Body)
		path, auth, body = r.URL.Path, r.Header.Get("Authorization"), string(b)
	}))
	defer srv.Close()
	old := r2Base
	r2Base = srv.URL
	defer func() { r2Base = old }()
	t.Setenv("BAO_BACKUP_TOKEN", "t")
	t.Setenv("CLOUDFLARE_API_TOKEN", "cf")
	t.Setenv("CF_ACCOUNT_ID", "acc")
	t.Setenv("R2_BUCKET", "bk")
	if err := vaultBackup("once"); err != nil {
		t.Fatal(err)
	}
	if !strings.HasPrefix(path, "/client/v4/accounts/acc/r2/buckets/bk/objects/dl-vault/") || !strings.HasSuffix(path, ".snap") {
		t.Errorf("path %s", path)
	}
	if auth != "Bearer cf" || body != "snap\n" {
		t.Errorf("auth %q body %q", auth, body)
	}
}

func TestVaultBackupStalledServerTimesOut(t *testing.T) {
	fakeBin(t, "bao", "echo snap >\"$5\"")
	done := make(chan struct{})
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { <-done }))
	defer srv.Close()
	defer close(done)
	oldB, oldC := r2Base, vaultHTTP
	r2Base = srv.URL
	vaultHTTP = &http.Client{Timeout: 300 * time.Millisecond}
	defer func() { r2Base, vaultHTTP = oldB, oldC }()
	t.Setenv("BAO_BACKUP_TOKEN", "t")
	t.Setenv("CLOUDFLARE_API_TOKEN", "cf")
	t.Setenv("CF_ACCOUNT_ID", "acc")
	t.Setenv("R2_BUCKET", "bk")
	start := time.Now()
	if vaultBackup("once") == nil {
		t.Fatal("stalled upload reported success")
	}
	if time.Since(start) > 5*time.Second {
		t.Fatal("did not time out")
	}
}
