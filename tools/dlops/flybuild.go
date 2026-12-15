package main

// dlops fly-build <version> [targets...] (RT-3608, replaces scripts/release/fly-build.sh): builds
// dl-agent release binaries in a Fly Machine from any machine with the repo; no Docker, no flyctl.
// The machine downloads the repo at the pushed commit, runs scripts/release/machine-build.sh (as
// /build.sh) and stages binaries, log and status in R2 under dl-agent-builds/<version>/. The
// machine (one-shot) is destroyed on timeout, error or Ctrl-C; the warm machine dl-xbuild-warm
// (made by warm-setup) is updated, started, waited on and stopped. The release seed never leaves
// this machine: rel fetch + sign run here.
//
// Environment (values never printed): FLY_API_TOKEN, FLY_BUILD_APP (dl-xbuild), FLY_BUILD_REGION
// (sin), FLY_BUILD_SIZE (performance-8x), FLY_BUILD_MEMORY (16384), FLY_BUILD_IMAGE
// (rust:1-bookworm), FLY_BUILD_TIMEOUT (5400 s), FLY_BUILD_LOG_LINES (40), FLY_BUILD_MODE
// (warm|oneshot), REL_MIGRATION=1, DL_BUILD_REF, DL_BUILD_REPO, CLOUDFLARE_API_TOKEN,
// MMEI_BUILD_DEFAULT_SQL_PASSWORD, FLY_BUILD_DRY_RUN=1 (print the masked config and stop).

import (
	"bytes"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"os/signal"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"syscall"
	"time"
)

type flyGuest struct {
	CPUKind  string `json:"cpu_kind"`
	CPUs     int    `json:"cpus"`
	MemoryMB int    `json:"memory_mb"`
}

type flyEnv struct {
	Repo     string `json:"DL_BUILD_REPO"`
	Ref      string `json:"DL_BUILD_REF"`
	Version  string `json:"DL_BUILD_VERSION"`
	Targets  string `json:"DL_BUILD_TARGETS"`
	Keys     string `json:"DL_AGENT_RELEASE_KEYS"`
	Migrate  string `json:"DL_BUILD_MIGRATION"`
	Account  string `json:"R2_ACCOUNT_ID"`
	Bucket   string `json:"R2_BUCKET"`
	CFToken  string `json:"CLOUDFLARE_API_TOKEN"`
	Password string `json:"MMEI_BUILD_DEFAULT_SQL_PASSWORD"`
}

type flyFile struct {
	GuestPath string `json:"guest_path"`
	RawValue  string `json:"raw_value"`
}

type flyConfig struct {
	Image       string              `json:"image"`
	AutoDestroy bool                `json:"auto_destroy"`
	Restart     map[string]string   `json:"restart"`
	Guest       flyGuest            `json:"guest"`
	Init        map[string][]string `json:"init"`
	Env         flyEnv              `json:"env"`
	Files       []flyFile           `json:"files"`
	Metadata    map[string]string   `json:"metadata"`
}

type flyMachine struct {
	Name   string    `json:"name"`
	Region string    `json:"region"`
	Config flyConfig `json:"config"`
}

// flyMachineConfig is the machine create body; mask hides the two secrets (dry run).
func flyMachineConfig(env flyEnv, region, image, size string, memory int, script []byte, mask bool) (flyMachine, error) {
	kind, cpus, _ := strings.Cut(size, "-")
	n, err := strconv.Atoi(strings.TrimRight(cpus, "x"))
	if err != nil {
		return flyMachine{}, fmt.Errorf("FLY_BUILD_SIZE %q: want <kind>-<n>x", size)
	}
	if mask {
		if env.CFToken != "" {
			env.CFToken = "***"
		}
		if env.Password != "" {
			env.Password = "***"
		}
	}
	return flyMachine{
		Name:   "xbuild-" + strings.ReplaceAll(env.Version, ".", "-") + "-" + env.Ref[:8],
		Region: region,
		Config: flyConfig{
			Image: image, AutoDestroy: true,
			Restart:  map[string]string{"policy": "no"},
			Guest:    flyGuest{kind, n, memory},
			Init:     map[string][]string{"exec": {"/bin/bash", "/build.sh"}},
			Env:      env,
			Files:    []flyFile{{"/build.sh", base64.StdEncoding.EncodeToString(script)}},
			Metadata: map[string]string{"purpose": "dl-agent-xbuild", "version": env.Version},
		},
	}, nil
}

func jsonIndent(v any) ([]byte, error) {
	var b bytes.Buffer
	enc := json.NewEncoder(&b)
	enc.SetEscapeHTML(false)
	enc.SetIndent("", " ")
	if err := enc.Encode(v); err != nil {
		return nil, err
	}
	return bytes.TrimRight(b.Bytes(), "\n"), nil
}

var (
	refRe  = regexp.MustCompile(`^[0-9a-f]{40}$`)
	repoRe = regexp.MustCompile(`^(https://github.com/|git@github.com:|.*/git/)`)
)

func cmdFlyBuild(args []string) error {
	if len(args) < 1 {
		return fmt.Errorf("usage: fly-build <version> [targets...]")
	}
	v := args[0]
	if !versionRe.MatchString(v) {
		return fmt.Errorf("version must be x.y.z")
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	e := newRelEnv(root)
	if len(args) > 1 {
		e.targets = args[1:]
	}
	app := envDef("FLY_BUILD_APP", "dl-xbuild")
	api := "https://api.machines.dev/v1/apps/" + app + "/machines"
	ref := os.Getenv("DL_BUILD_REF")
	if ref == "" {
		if ref, err = gitOut(root, "rev-parse", "HEAD"); err != nil {
			return fmt.Errorf("git rev-parse HEAD: %w", err)
		}
	}
	ref = strings.TrimSpace(ref)
	if !refRe.MatchString(ref) {
		return fmt.Errorf("DL_BUILD_REF must be a full commit sha")
	}
	repo := os.Getenv("DL_BUILD_REPO")
	if repo == "" {
		u, err := gitOut(root, "remote", "get-url", "origin")
		u = strings.TrimSpace(u)
		if err != nil {
			return fmt.Errorf("git remote get-url origin: %w", err)
		}
		repo = strings.TrimSuffix(repoRe.ReplaceAllString(u, ""), ".git")
	}
	keys := os.Getenv("DL_AGENT_RELEASE_KEYS")
	if keys == "" {
		b, err := os.ReadFile(filepath.Join(e.cfg, "release.pub"))
		if err != nil {
			return err
		}
		keys = strings.TrimRight(string(b), "\n")
		os.Setenv("DL_AGENT_RELEASE_KEYS", keys)
	}
	if err := checkReleaseKeysEnv(keys); err != nil {
		return err
	}
	if err := e.needBuildPassword(); err != nil {
		return err
	}
	size := envDef("FLY_BUILD_SIZE", "performance-8x")
	memory, err := strconv.Atoi(envDef("FLY_BUILD_MEMORY", "16384"))
	if err != nil {
		return fmt.Errorf("FLY_BUILD_MEMORY: %w", err)
	}
	script, err := os.ReadFile(filepath.Join(root, "scripts/release/machine-build.sh"))
	script = withXbuildSetup(script)
	if err != nil {
		return err
	}
	env := flyEnv{repo, ref, v, strings.Join(e.targets, " "), keys, os.Getenv("REL_MIGRATION"), e.account, e.bucket,
		os.Getenv("CLOUDFLARE_API_TOKEN"), os.Getenv("MMEI_BUILD_DEFAULT_SQL_PASSWORD")}
	region, image := envDef("FLY_BUILD_REGION", "sin"), envDef("FLY_BUILD_IMAGE", "rust:1-bookworm")
	if os.Getenv("FLY_BUILD_DRY_RUN") != "" {
		m, err := flyMachineConfig(env, region, image, size, memory, script, true)
		if err != nil {
			return err
		}
		b, err := jsonIndent(m)
		if err != nil {
			return err
		}
		fmt.Printf("%s\n", b)
		return nil
	}
	tok, err := need("FLY_API_TOKEN", "deploy token of the Fly app "+app)
	if err != nil {
		return err
	}
	if _, err := need("CLOUDFLARE_API_TOKEN", "R2 edit on the hub's account"); err != nil {
		return err
	}
	if os.Getenv("DL_BUILD_REF") == "" {
		if out, _ := gitOut(root, "branch", "-r", "--contains", ref); out == "" {
			return fmt.Errorf("commit %s is not on the remote yet: push it first", ref)
		}
	}
	fb := &flyBuild{e: e, tok: tok, api: api}
	return fb.run(v, ref, size, region, env, image, memory, script)
}

type flyBuild struct {
	e        *relEnv
	tok, api string
}

func (f *flyBuild) do(method, url string, body []byte) (int, []byte, error) {
	h := map[string]string{"Authorization": "Bearer " + f.tok}
	if body != nil {
		h["content-type"] = "application/json"
	}
	return f.e.call(method, url, h, body)
}

func (f *flyBuild) run(v, ref, size, region string, env flyEnv, image string, memory int, script []byte) (err error) {
	stage := "dl-agent-builds/" + v
	f.e.r2("DELETE", stage+"/status", nil) // a stale status of an earlier run must not end the wait
	mode := os.Getenv("FLY_BUILD_MODE")
	var warm, wstate, id string
	if mode != "oneshot" {
		if st, b, e := f.do("GET", f.api, nil); e == nil && st == 200 {
			var ms []struct{ ID, Name, State string }
			if json.Unmarshal(b, &ms) == nil {
				for _, m := range ms {
					if m.Name == "dl-xbuild-warm" {
						warm, wstate = m.ID, m.State
						break
					}
				}
			}
		}
	}
	if mode == "warm" && warm == "" {
		return fmt.Errorf("FLY_BUILD_MODE=warm but dl-xbuild-warm does not exist: run warm-setup")
	}
	cleanup := func() {
		if warm != "" {
			f.do("POST", f.api+"/"+warm+"/stop", nil)
			f.do("GET", f.api+"/"+warm+"/wait?state=stopped&timeout=60", nil)
			// A stopped machine keeps its config at rest: drop the tokens it was handed.
			if st, b, e := f.do("GET", f.api+"/"+warm, nil); e == nil && st == 200 {
				var m struct{ Config map[string]any }
				if json.Unmarshal(b, &m) == nil && m.Config != nil {
					if en, ok := m.Config["env"].(map[string]any); ok {
						en["CLOUDFLARE_API_TOKEN"], en["MMEI_BUILD_DEFAULT_SQL_PASSWORD"] = "", ""
						body, _ := json.Marshal(map[string]any{"config": m.Config, "skip_launch": true})
						f.do("POST", f.api+"/"+warm, body)
					}
				}
			}
			fmt.Printf("warm machine %s stopped\n", warm)
			return
		}
		if id != "" {
			f.do("DELETE", f.api+"/"+id+"?force=true", nil)
			fmt.Printf("machine %s destroyed\n", id)
		}
	}
	sig := make(chan os.Signal, 1)
	signal.Notify(sig, os.Interrupt, syscall.SIGTERM)
	done := make(chan struct{})
	defer close(done)
	go func() {
		select {
		case <-sig:
			cleanup()
			os.Exit(130)
		case <-done:
		}
	}()
	defer func() { cleanup() }()

	targets := strings.Fields(env.Targets)
	if warm != "" {
		sum := sha256.New()
		for _, p := range []string{"scripts/xbuild/Dockerfile", "scripts/xbuild/setup.sh"} {
			b, e := os.ReadFile(filepath.Join(f.e.root, p))
			if e != nil {
				return e
			}
			sum.Write(b)
		}
		tc := hex.EncodeToString(sum.Sum(nil))[:12]
		st, cur, e := f.do("GET", f.api+"/"+warm, nil)
		if e != nil {
			return e
		}
		if st != 200 || !bytes.Contains(cur, []byte("tc-"+tc)) {
			return fmt.Errorf("warm machine toolchain image is stale or unset: run dlops warm-setup")
		}
		if wstate != "stopped" && wstate != "created" {
			return fmt.Errorf("warm machine %s is %s (another build running?)", warm, wstate)
		}
		// Keep the machine's image, size and volume mount; replace the environment and /build.sh.
		want, e := flyMachineConfig(env, region, image, size, memory, script, false)
		if e != nil {
			return e
		}
		var m struct{ Config map[string]any }
		if e := json.Unmarshal(cur, &m); e != nil || m.Config == nil {
			return fmt.Errorf("warm machine config unreadable")
		}
		wb, _ := json.Marshal(want.Config)
		var wc map[string]any
		json.Unmarshal(wb, &wc)
		for _, k := range []string{"env", "files", "init", "metadata"} {
			m.Config[k] = wc[k]
		}
		m.Config["auto_destroy"], m.Config["restart"] = false, map[string]string{"policy": "no"}
		body, _ := json.Marshal(map[string]any{"config": m.Config, "skip_launch": true})
		if code, _, e := f.do("POST", f.api+"/"+warm, body); e != nil || code != 200 {
			return fmt.Errorf("warm machine update failed: HTTP %d", code)
		}
		code := 0
		for i := 0; i < 6; i++ { // the update is still settling right after it returns: 412 until it has
			code, _, _ = f.do("POST", f.api+"/"+warm+"/start", nil)
			if code != 412 {
				break
			}
			time.Sleep(5 * time.Second)
		}
		if code != 200 {
			return fmt.Errorf("warm machine start failed: HTTP %d", code)
		}
		id = warm
		f.do("GET", f.api+"/"+warm+"/wait?state=started&timeout=60", nil) // avoid reading the pre-start "stopped"
		fmt.Printf("warm machine %s building %s at %s: %s\n", id, v, ref[:12], strings.Join(targets, " "))
	} else {
		m, e := flyMachineConfig(env, region, image, size, memory, script, false)
		if e != nil {
			return e
		}
		body, _ := json.Marshal(m)
		code, b, e := f.do("POST", f.api, body)
		if e != nil || code != 200 {
			return fmt.Errorf("machine create failed: HTTP %d %s", code, b)
		}
		var r struct {
			ID string `json:"id"`
		}
		if e := json.Unmarshal(b, &r); e != nil || r.ID == "" {
			return fmt.Errorf("machine create: no id in answer")
		}
		id = r.ID
		fmt.Printf("machine %s (%s, %s) building %s at %s: %s\n", id, size, region, v, ref[:12], strings.Join(targets, " "))
	}

	// Wait for the machine's state (stopped/destroyed/failed) or the staged status object.
	to, _ := strconv.Atoi(envDef("FLY_BUILD_TIMEOUT", "5400"))
	state := waitBuild(
		func() string { return machineState(f.e, f.tok, f.api, id) },
		func() bool { _, e := f.e.r2("GET", stage+"/status", nil); return e == nil },
		time.Duration(to)*time.Second, 10*time.Second, time.Now, time.Sleep)
	if state == "destroyed" && warm == "" {
		id = "" // Fly already removed it; nothing to clean up
	}
	rcb, e := f.e.r2("GET", stage+"/status", nil)
	rc := strings.TrimSpace(string(rcb))
	if e != nil {
		rc = "missing"
	}
	fmt.Println("--- build log (tail) ---")
	if lb, e := f.e.r2("GET", stage+"/build.log", nil); e == nil {
		n, _ := strconv.Atoi(envDef("FLY_BUILD_LOG_LINES", "40"))
		ls := strings.Split(strings.TrimRight(string(lb), "\n"), "\n")
		if len(ls) > n {
			ls = ls[len(ls)-n:]
		}
		fmt.Println(strings.Join(ls, "\n"))
	} else {
		fmt.Println("(no log staged)")
	}
	if rc != "0" {
		return fmt.Errorf("build failed (status %s)", rc)
	}
	fmt.Printf("build %s staged in R2 %s/; next: dlops rel fetch %s\n", v, stage, v)
	return nil
}
