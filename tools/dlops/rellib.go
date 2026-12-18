package main

// Shared helpers of the release commands (RT-3608, replaces scripts/release/lib.sh). Secrets come
// from the environment or the operator's ~/.config files; they travel in HTTP headers, never in
// argv, a repo file or the output.

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"
)

type relEnv struct {
	root, cfg, hub, bucket, account string
	targets                         []string
	client                          *http.Client
	r2Base                          string // https://api.cloudflare.com/client/v4 unless a test overrides it
}

var accountRe = regexp.MustCompile(`"account_id": *"([0-9a-f]*)"`)

func newRelEnv(root string) *relEnv {
	home, _ := os.UserHomeDir()
	e := &relEnv{
		root:   root,
		cfg:    envDef("DL_AGENT_CONFIG_DIR", filepath.Join(home, ".config/devlibrary-agent-hub")),
		hub:    envDef("DL_AGENT_HUB", "https://agent.pms.id.vn"),
		bucket: envDef("R2_BUCKET", "agent-hub-artifacts"),
		client: &http.Client{Timeout: 30 * time.Minute},
		r2Base: "https://api.cloudflare.com/client/v4",
	}
	e.account = os.Getenv("R2_ACCOUNT_ID")
	if e.account == "" {
		if b, err := os.ReadFile(filepath.Join(root, "services/agent-hub/wrangler.jsonc")); err == nil {
			if m := accountRe.FindSubmatch(b); m != nil {
				e.account = string(m[1])
			}
		}
	}
	// owner 2026-12-08 RT-2454: add windows7 for Server 2008 R2
	e.targets = strings.Fields(envDef("REL_TARGETS", "windows-x86_64 windows7-x86_64"))
	return e
}

func need(name, why string) (string, error) {
	if v := os.Getenv(name); v != "" {
		return v, nil
	}
	if why != "" {
		return "", fmt.Errorf("%s is not set (%s)", name, why)
	}
	return "", fmt.Errorf("%s is not set", name)
}

func binName(target string) string {
	if strings.HasPrefix(target, "linux-") {
		return "dl-agent"
	}
	return "dl-agent.exe"
}

func (e *relEnv) dist(v string) string {
	return filepath.Join(envDef("DL_AGENT_DIST", filepath.Join(e.root, "dist/dl-agent")), v)
}

// call sends one request; headers carry the credentials.
func (e *relEnv) call(method, url string, hdr map[string]string, body []byte) (int, []byte, error) {
	var rd io.Reader
	if body != nil {
		rd = bytes.NewReader(body)
	}
	req, err := http.NewRequest(method, url, rd)
	if err != nil {
		return 0, nil, err
	}
	for k, v := range hdr {
		req.Header.Set(k, v)
	}
	resp, err := e.client.Do(req)
	if err != nil {
		return 0, nil, err
	}
	defer resp.Body.Close()
	b, err := io.ReadAll(resp.Body)
	return resp.StatusCode, b, err
}

// r2 is the Cloudflare R2 object API with CLOUDFLARE_API_TOKEN; a status >= 400 is an error (curl -f).
func (e *relEnv) r2(method, key string, body []byte) ([]byte, error) {
	tok, err := need("CLOUDFLARE_API_TOKEN", "an API token with R2 edit on the hub's account")
	if err != nil {
		return nil, err
	}
	url := fmt.Sprintf("%s/accounts/%s/r2/buckets/%s/objects/%s", e.r2Base, e.account, e.bucket, key)
	hdr := map[string]string{"Authorization": "Bearer " + tok}
	if body != nil {
		hdr["content-type"] = "application/octet-stream"
	}
	st, b, err := e.call(method, url, hdr, body)
	if err != nil {
		return nil, err
	}
	if st >= 400 {
		return nil, fmt.Errorf("r2 %s %s: HTTP %d", method, key, st)
	}
	return b, nil
}

// admin is the hub admin API behind Cloudflare Access; it returns the status and the body.
func (e *relEnv) admin(method, path string, body []byte) (int, []byte, error) {
	if os.Getenv("AGENT_HUB_ADMIN_TOKEN") == "" {
		loadEnvFile(filepath.Join(e.cfg, "admin.env"))
	}
	var v [3]string
	for i, k := range []string{"AGENT_HUB_ADMIN_TOKEN", "AGENT_HUB_ACCESS_CLIENT_ID", "AGENT_HUB_ACCESS_CLIENT_SECRET"} {
		s, err := need(k, "")
		if err != nil {
			return 0, nil, err
		}
		v[i] = s
	}
	hdr := map[string]string{"Authorization": "Bearer " + v[0], "CF-Access-Client-Id": v[1], "CF-Access-Client-Secret": v[2]}
	if body != nil {
		hdr["content-type"] = "application/json"
	}
	return e.call(method, e.hub+path, hdr, body)
}

// loadEnvFile exports the KEY=value lines of an operator file (shell syntax: quotes and "export " are dropped).
func loadEnvFile(path string) {
	b, err := os.ReadFile(path)
	if err != nil {
		return
	}
	for _, l := range strings.Split(string(b), "\n") {
		l = strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(l), "export "))
		if l == "" || strings.HasPrefix(l, "#") {
			continue
		}
		k, v, ok := strings.Cut(l, "=")
		if !ok {
			continue
		}
		v = strings.TrimSpace(v)
		if len(v) >= 2 && (v[0] == '"' || v[0] == '\'') && v[len(v)-1] == v[0] {
			v = v[1 : len(v)-1]
		}
		os.Setenv(strings.TrimSpace(k), v)
	}
}

// machineState is destroyed, unknown or the Fly state of the machine.
func machineState(e *relEnv, token, apiURL, id string) string {
	st, b, err := e.call("GET", apiURL+"/"+id, map[string]string{"Authorization": "Bearer " + token}, nil)
	if err != nil {
		return "unknown"
	}
	switch st {
	case 404:
		return "destroyed"
	case 200:
		var m struct {
			State string `json:"state"`
		}
		if json.Unmarshal(b, &m) != nil {
			return "unknown"
		}
		return m.State
	}
	return "unknown"
}

// waitBuild polls until the machine is destroyed/stopped/failed, the staged status object exists
// ("done") or the deadline passes ("timeout"). The status object marks the build finished: the
// warm machine never reliably reaches a terminal state in the poll.
func waitBuild(state func() string, staged func() bool, timeout, poll time.Duration, now func() time.Time, sleep func(time.Duration)) string {
	deadline := now().Add(timeout)
	for {
		s := state()
		switch s {
		case "destroyed", "stopped", "failed":
			return s
		}
		if staged() {
			return "done"
		}
		if !now().Before(deadline) {
			fmt.Fprintf(os.Stderr, "timeout after %ds (state %s)\n", int(timeout.Seconds()), s)
			return "timeout"
		}
		sleep(poll)
	}
}

// needBuildPassword loads the SMILE default SQL password (compiled into every release build as
// MMEI_BUILD_DEFAULT_SQL_PASSWORD) from $CFG/einvoice-build.env when the environment has none.
// 1.3.63, 1.3.64 and 1.3.66 shipped without it; DL_BUILD_NO_DEFAULT_SQL_PASSWORD=1 releases without it on purpose.
func (e *relEnv) needBuildPassword() error {
	if os.Getenv("MMEI_BUILD_DEFAULT_SQL_PASSWORD") == "" {
		loadEnvFile(filepath.Join(e.cfg, "einvoice-build.env"))
	}
	if os.Getenv("MMEI_BUILD_DEFAULT_SQL_PASSWORD") != "" {
		return nil
	}
	if os.Getenv("DL_BUILD_NO_DEFAULT_SQL_PASSWORD") == "1" {
		fmt.Fprintln(os.Stderr, "warning: releasing without the default SQL password (DL_BUILD_NO_DEFAULT_SQL_PASSWORD=1): pda-sync cannot apply new grants as sql:smile")
		return nil
	}
	return fmt.Errorf("MMEI_BUILD_DEFAULT_SQL_PASSWORD is not set and %s/einvoice-build.env has none: a release without it cannot apply pda_sync grants as the SMILE login. Set it, or DL_BUILD_NO_DEFAULT_SQL_PASSWORD=1 to release without it on purpose.", e.cfg)
}

// checkBuildPassword: every binary has the default SQL password compiled in. The password is
// matched in memory and never printed.
func (e *relEnv) checkBuildPassword(files []string) error {
	if err := e.needBuildPassword(); err != nil {
		return err
	}
	pw := os.Getenv("MMEI_BUILD_DEFAULT_SQL_PASSWORD")
	if pw == "" {
		return nil
	}
	for _, f := range files {
		b, err := os.ReadFile(f)
		if err != nil {
			return err
		}
		if !bytes.Contains(b, []byte(pw)) {
			return fmt.Errorf("%s was built without MMEI_BUILD_DEFAULT_SQL_PASSWORD: build again with it (fly-build loads it from %s/einvoice-build.env)", f, e.cfg)
		}
	}
	return nil
}

var (
	relKeyRe    = regexp.MustCompile("rel-20[0-9]{2}:[A-Za-z0-9+/=_-]{43,}")
	relEntryRe  = regexp.MustCompile("^rel-20[0-9]{2}:[A-Za-z0-9+/=_-]{43,}$")
	versionRe   = regexp.MustCompile("^[0-9]+\\.[0-9]+\\.[0-9]+$")
	errKeyGuard = errors.New("release key guard")
)

func keyGuardErr(format string, a ...any) error {
	return fmt.Errorf("%w: %s", errKeyGuard, fmt.Sprintf(format, a...))
}

// checkReleaseKeysEnv: DL_AGENT_RELEASE_KEYS is set, every entry is rel-20xx:<key> and the current
// signing key id (default rel-2027, DL_AGENT_REQUIRE_KEY_ID) is among them (RT-3067).
func checkReleaseKeysEnv(keys string) error {
	need := envDef("DL_AGENT_REQUIRE_KEY_ID", "rel-2027")
	if keys == "" {
		return keyGuardErr("DL_AGENT_RELEASE_KEYS is empty: refusing a release build that no agent could verify updates for")
	}
	have := false
	for _, e := range strings.Split(keys, ",") {
		e = strings.Join(strings.Fields(e), "")
		if e == "" {
			continue
		}
		if !relEntryRe.MatchString(e) {
			return keyGuardErr("DL_AGENT_RELEASE_KEYS has a malformed entry (want rel-20xx:<base64>)")
		}
		if strings.SplitN(e, ":", 2)[0] == need {
			have = true
		}
	}
	if !have {
		return keyGuardErr("DL_AGENT_RELEASE_KEYS lacks the current signing key %s: agents built with it could not verify our releases", need)
	}
	return nil
}

// checkReleaseKeysBin: each binary embeds a rel-20xx key and the current one (the key is never printed).
func checkReleaseKeysBin(files []string) error {
	need := envDef("DL_AGENT_REQUIRE_KEY_ID", "rel-2027")
	if len(files) == 0 {
		return keyGuardErr("no binary given")
	}
	cur := regexp.MustCompile(regexp.QuoteMeta(need) + ":[A-Za-z0-9+/=_-]{43,}")
	for _, f := range files {
		b, err := os.ReadFile(f)
		if err != nil {
			return keyGuardErr("missing %s", f)
		}
		if !relKeyRe.Match(b) {
			return keyGuardErr("%s has no compiled-in release key (rel-20xx): built with DL_AGENT_RELEASE_KEYS empty, refusing to publish", f)
		}
		if !cur.Match(b) {
			return keyGuardErr("%s does not embed the current signing key %s: agents built from it could not verify our releases, refusing to publish", f, need)
		}
	}
	return nil
}

func cmdCheckReleaseKeys(args []string) error {
	if len(args) < 1 {
		return errors.New("usage: check-release-keys env|bin <file...>")
	}
	switch args[0] {
	case "env":
		return checkReleaseKeysEnv(os.Getenv("DL_AGENT_RELEASE_KEYS"))
	case "bin":
		return checkReleaseKeysBin(args[1:])
	}
	return keyGuardErr("unknown mode %s", args[0])
}

// envDef is the shell's ${X:-d}: an empty value also takes the default.
func envDef(k, def string) string {
	if v := os.Getenv(k); v != "" {
		return v
	}
	return def
}

// versionLess compares x.y.z numerically.
func versionLess(a, b string) bool {
	pa, pb := strings.Split(a, "."), strings.Split(b, ".")
	for i := 0; i < len(pa) && i < len(pb); i++ {
		x, _ := strconv.Atoi(pa[i])
		y, _ := strconv.Atoi(pb[i])
		if x != y {
			return x < y
		}
	}
	return len(pa) < len(pb)
}

// parseMigrationBuilds reads migration-builds.txt: one version per line, # comments.
func parseMigrationBuilds(text string) []string {
	var vs []string
	for _, l := range strings.Split(text, "\n") {
		l = strings.TrimSpace(l)
		if l != "" && !strings.HasPrefix(l, "#") && versionRe.MatchString(l) {
			vs = append(vs, l)
		}
	}
	return vs
}

// checkCanaryFloor refuses a payload canary lower than the newest migration build: hosts
// already on that build would be offered a downgrade they refuse, and a stuck canary stays
// stuck (RT-3936). A newer bare payload is the way out and is allowed.
func checkCanaryFloor(version string, migrations []string) error {
	newest := ""
	for _, m := range migrations {
		if newest == "" || versionLess(newest, m) {
			newest = m
		}
	}
	if newest != "" && versionLess(version, newest) {
		return fmt.Errorf("refusing canary %s: lower than migration build %s on the dl-agent line; publish a bare payload newer than %s", version, newest, newest)
	}
	return nil
}

// checkNotMigrationBuild refuses a stable promote of a migration build (RT-3936 S10, AGENTS.md RT-3075):
// launcher-2.0.0 hosts read stable, lack the launcher exe mark check and would install it as their payload.
func checkNotMigrationBuild(version string, migrations []string) error {
	for _, m := range migrations {
		if m == version {
			return fmt.Errorf("refusing stable %s: it is a migration build (DL-LAUNCHER-EXE-MARK/1 payload); promote a bare payload newer than it", version)
		}
	}
	return nil
}

// checkNotMigrationBuildFile reads the migration list at path (a missing file is an empty list).
func checkNotMigrationBuildFile(version, path string) error {
	txt, err := os.ReadFile(path)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return fmt.Errorf("read %s: %w", path, err)
	}
	return checkNotMigrationBuild(version, parseMigrationBuilds(string(txt)))
}

// checkCanaryFloorFile reads the migration list at path. A missing file is an empty list;
// any other read error fails the command (the guard never fails open).
func checkCanaryFloorFile(version, path string) error {
	txt, err := os.ReadFile(path)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return fmt.Errorf("read %s: %w", path, err)
	}
	return checkCanaryFloor(version, parseMigrationBuilds(string(txt)))
}
