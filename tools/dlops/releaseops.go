package main

// dlops warm-setup and dlops client-copy (RT-3608, replace scripts/release/warm-setup.sh and
// client-copy.sh). verify.ps1 stays a Windows-side asset: it runs on the win-run machine.

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

// toolchainLabel is the first 12 hex chars of sha256(Dockerfile + setup.sh); fly-build checks it.
func toolchainLabel(root string) (string, error) {
	h := sha256.New()
	for _, p := range []string{"scripts/xbuild/Dockerfile", "scripts/xbuild/setup.sh"} {
		b, err := os.ReadFile(filepath.Join(root, p))
		if err != nil {
			return "", err
		}
		h.Write(b)
	}
	return hex.EncodeToString(h.Sum(nil))[:12], nil
}

// cmdWarmSetup builds the toolchain image on Fly's remote builder and points the warm machine
// dl-xbuild-warm (volume dlxcache at /cache) at it.
func cmdWarmSetup([]string) error {
	root, err := repoRoot()
	if err != nil {
		return err
	}
	e := newRelEnv(root)
	tok, err := need("FLY_API_TOKEN", "deploy token of the Fly app")
	if err != nil {
		return err
	}
	app, region := envDef("FLY_BUILD_APP", "dl-xbuild"), envDef("FLY_BUILD_REGION", "sin")
	api := "https://api.machines.dev/v1/apps/" + app
	label, err := toolchainLabel(root)
	if err != nil {
		return err
	}
	tmp, err := os.MkdirTemp("", "warm-setup-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(tmp)
	for _, p := range []string{"Dockerfile", "setup.sh"} {
		b, err := os.ReadFile(filepath.Join(root, "scripts/xbuild", p))
		if err != nil {
			return err
		}
		if err := os.WriteFile(filepath.Join(tmp, p), b, 0o644); err != nil {
			return err
		}
	}
	toml := fmt.Sprintf("app = %q\n[build]\n  dockerfile = \"Dockerfile\"\n", app)
	if err := os.WriteFile(filepath.Join(tmp, "fly.toml"), []byte(toml), 0o644); err != nil {
		return err
	}
	fmt.Printf("building registry.fly.io/%s:tc-%s\n", app, label)
	c := exec.Command("flyctl", "deploy", "--build-only", "--push", "--remote-only", "-a", app, "-c", "fly.toml", "--image-label", "tc-"+label)
	c.Dir = tmp
	logb, err := c.CombinedOutput()
	if err != nil {
		ls := strings.Split(strings.TrimRight(string(logb), "\n"), "\n")
		if len(ls) > 30 {
			ls = ls[len(ls)-30:]
		}
		fmt.Fprintln(os.Stderr, strings.Join(ls, "\n"))
		return fmt.Errorf("image build failed")
	}
	// The Machines API does not resolve the bare tag of a --build-only push; the digest does.
	dm := regexp.MustCompile(regexp.QuoteMeta(app+":tc-"+label) + `@(sha256:[0-9a-f]{64})`).FindSubmatch(logb)
	if dm == nil {
		return fmt.Errorf("no image digest in the build output")
	}
	image := fmt.Sprintf("registry.fly.io/%s:tc-%s@%s", app, label, dm[1])
	get := func(path string, into any) error {
		st, b, err := e.call("GET", api+path, map[string]string{"Authorization": "Bearer " + tok}, nil)
		if err != nil || st != 200 {
			return fmt.Errorf("GET %s: HTTP %d %v", path, st, err)
		}
		return json.Unmarshal(b, into)
	}
	post := func(path string, v any) ([]byte, error) {
		body, _ := json.Marshal(v)
		st, b, err := e.call("POST", api+path, map[string]string{"Authorization": "Bearer " + tok, "content-type": "application/json"}, body)
		if err != nil || st != 200 {
			return nil, fmt.Errorf("POST %s: HTTP %d %v", path, st, err)
		}
		return b, nil
	}
	var ms []struct{ ID, Name string }
	if err := get("/machines", &ms); err != nil {
		return err
	}
	var vs []struct{ ID, Name, State string }
	if err := get("/volumes", &vs); err != nil {
		return err
	}
	id, vol := "", ""
	for _, m := range ms {
		if m.Name == "dl-xbuild-warm" {
			id = m.ID
		}
	}
	for _, v := range vs {
		if v.Name == "dlxcache" && v.State != "destroyed" {
			vol = v.ID
		}
	}
	if vol == "" {
		gb := 30
		fmt.Sscan(os.Getenv("FLY_BUILD_VOLUME_GB"), &gb)
		b, err := post("/volumes", map[string]any{"name": "dlxcache", "region": region, "size_gb": gb})
		if err != nil {
			return err
		}
		var r struct {
			ID string `json:"id"`
		}
		if json.Unmarshal(b, &r) != nil || r.ID == "" {
			return fmt.Errorf("volume create: no id")
		}
		vol = r.ID
		fmt.Printf("volume %s created\n", vol)
	}
	conf := map[string]any{
		"image": image, "restart": map[string]string{"policy": "no"},
		"guest":    map[string]any{"cpu_kind": "performance", "cpus": 8, "memory_mb": 16384},
		"mounts":   []map[string]string{{"volume": vol, "path": "/cache"}},
		"init":     map[string]any{"exec": []string{"/bin/bash", "-c", "echo warm machine idle"}},
		"metadata": map[string]string{"purpose": "dl-agent-xbuild-warm", "toolchain": image},
	}
	if id == "" {
		if _, err := post("/machines", map[string]any{"name": "dl-xbuild-warm", "region": region, "skip_launch": true, "config": conf}); err != nil {
			return err
		}
		fmt.Printf("machine dl-xbuild-warm created (stopped) on %s\n", image)
		return nil
	}
	if _, err := post("/machines/"+id, map[string]any{"config": conf, "skip_launch": true}); err != nil {
		return err
	}
	fmt.Printf("machine %s now on %s (cache volume kept)\n", id, image)
	return nil
}

var (
	ccOldRe = regexp.MustCompile(`^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$`)
	ccNewRe = regexp.MustCompile(`^(canary|stable|[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?)$`)
	ccOkRe  = regexp.MustCompile(`"ok": *true`)
)

// cmdClientCopy drives a one-shot Windows machine (win-run) that installs an old dl-agent and
// upgrades it to the build about to be released: client-copy <old-version> <new-target> [out-dir].
func cmdClientCopy(args []string) error {
	if len(args) < 2 {
		return fmt.Errorf("usage: client-copy <old-version> <canary|stable|new-version> [out-dir]")
	}
	old, nw := args[0], args[1]
	root, err := repoRoot()
	if err != nil {
		return err
	}
	e := newRelEnv(root)
	out := filepath.Join(root, "win-run-out", "client-copy-"+time.Now().Format("20060102-150405"))
	if len(args) > 2 {
		out = args[2]
	}
	sqllink := envDef("DL_CC_SQL_LINK", "https://go.microsoft.com/fwlink/?linkid=853017")
	if !ccOldRe.MatchString(old) {
		return fmt.Errorf("old version '%s' is not a version", old)
	}
	if !ccNewRe.MatchString(nw) {
		return fmt.Errorf("new target '%s' is not canary, stable or a version", nw)
	}
	if _, err := exec.LookPath("win-run"); err != nil {
		return fmt.Errorf("win-run is not on PATH")
	}
	if st, _, err := e.admin("PUT", "/admin/tenants/client-copy", []byte(`{"name":"Client copy (disposable test machines)"}`)); err != nil || st >= 300 {
		return fmt.Errorf("could not create the client-copy tenant on the hub")
	}
	body := fmt.Sprintf(`{"tenant_id":"client-copy","site_id":"cc-%d","ttl_seconds":3600}`, time.Now().Unix())
	st, b, err := e.admin("POST", "/admin/enroll-codes", []byte(body))
	if err != nil || st >= 300 {
		return fmt.Errorf("could not mint an enrolment code")
	}
	var er struct {
		Code string `json:"code"`
	}
	if json.Unmarshal(b, &er) != nil || er.Code == "" {
		return fmt.Errorf("the hub answered without a code")
	}
	work, err := os.MkdirTemp("", "client-copy-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(work)
	tpl, err := os.ReadFile(filepath.Join(root, "scripts/release/client-copy/verify.ps1"))
	if err != nil {
		return err
	}
	// The one-time code (1 h, one machine) is the only value written into the script that goes up.
	ps := strings.NewReplacer("@OLD@", old, "@NEW@", nw, "@CODE@", er.Code, "@HUB@", e.hub, "@SQLLINK@", sqllink).Replace(string(tpl))
	script := filepath.Join(work, "verify.ps1")
	if err := os.WriteFile(script, []byte(ps), 0o600); err != nil {
		return err
	}
	if err := os.MkdirAll(out, 0o755); err != nil {
		return err
	}
	c := exec.Command("win-run", "--repo", root, "--dotnet", "none", "--label", "rt-1107-cc", "--timeout-min", "60", "--out", out, "--cmd-file", script)
	c.Stdout, c.Stderr = os.Stdout, os.Stderr
	if err := c.Run(); err != nil {
		return fmt.Errorf("win-run: %v (the machine or its bucket may need a manual check)", err)
	}
	fmt.Printf("win-run exit 0; results in %s\n", out)
	var res string
	filepath.WalkDir(out, func(p string, d os.DirEntry, err error) error {
		if err == nil && res == "" && d.Name() == "client-copy.json" {
			res = p
		}
		return nil
	})
	if res == "" {
		return fmt.Errorf("no client-copy.json came back")
	}
	rb, err := os.ReadFile(res)
	if err != nil {
		return err
	}
	if regexp.MustCompile(`"ok": *false`).Match(rb) {
		return fmt.Errorf("client copy FAILED: see %s", res)
	}
	if n := len(ccOkRe.FindAll(rb, -1)); n < 8 {
		return fmt.Errorf("only %d steps passed; expected 8", n)
	} else {
		fmt.Printf("client copy passed: %d steps\n", n)
	}
	return nil
}
