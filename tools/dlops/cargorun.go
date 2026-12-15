package main

// cargo-run: clippy + cargo test of one commit, published to the hub as test suite "cargo"
// (RT-0287). The cargo children get a scrubbed environment and, when isolated, no network.

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"
)

var cargoKeep = []string{"PATH", "HOME", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "LANG", "LC_ALL", "TERM", "TMPDIR"}

// scrubbedEnv is the only environment a cargo child sees.
func scrubbedEnv(env map[string]string, targetDir string) []string {
	var out []string
	for _, k := range cargoKeep {
		if v, ok := env[k]; ok {
			out = append(out, k+"="+v)
		}
	}
	return append(out, "CARGO_TARGET_DIR="+targetDir, "CARGO_TERM_COLOR=never")
}

const loUp = "import fcntl,socket,struct;s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM);" +
	"r=struct.pack('16sH14s',b'lo',0,bytes(14));f=struct.unpack('16sH14s',fcntl.ioctl(s,0x8913,r))[1];" +
	"fcntl.ioctl(s,0x8914,struct.pack('16sH14s',b'lo',f|1,bytes(14)))"

// offlineArgs puts --offline right after the subcommand: after -- it would reach clippy-driver or the test binary.
func offlineArgs(args []string) []string {
	return append([]string{args[0], "--offline"}, args[1:]...)
}

type counts struct {
	Passed  int `json:"passed"`
	Failed  int `json:"failed"`
	Skipped int `json:"skipped"`
}

type cargoFailure struct {
	File    string `json:"file"`
	Name    string `json:"name"`
	Message string `json:"message"`
}

var (
	reRunning = regexp.MustCompile(`^\s*(Running|Doc-tests)\s+(.*)$`)
	reParen   = regexp.MustCompile(`\s*\(.*\)$`)
	reResult  = regexp.MustCompile(`^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored`)
	reFailed  = regexp.MustCompile(`^test (\S+) \.\.\. FAILED$`)
	reBlock   = regexp.MustCompile(`^(---- .* ----|failures:|test result:)`)
)

func clip(s string, n int) string {
	r := []rune(s)
	if len(r) > n {
		return string(r[:n])
	}
	return s
}

// parseCargoTest counts cargo test output: one "file" per test binary, failures by name.
func parseCargoTest(text string) (files, tests counts, failures []cargoFailure) {
	current := ""
	lines := strings.Split(text, "\n")
	for _, line := range lines {
		if m := reRunning.FindStringSubmatch(line); m != nil {
			current = strings.TrimSpace(reParen.ReplaceAllString(m[2], ""))
		}
		if m := reResult.FindStringSubmatch(line); m != nil {
			p, _ := strconv.Atoi(m[2])
			f, _ := strconv.Atoi(m[3])
			s, _ := strconv.Atoi(m[4])
			tests.Passed += p
			tests.Failed += f
			tests.Skipped += s
			if m[1] == "ok" {
				files.Passed++
			} else {
				files.Failed++
			}
		}
		if m := reFailed.FindStringSubmatch(line); m != nil && len(failures) < 50 {
			header := -1
			for i, l := range lines {
				if l == "---- "+m[1]+" stdout ----" {
					header = i
					break
				}
			}
			var body []string
			for j := header + 1; header >= 0 && j < len(lines) && len(body) < 30; j++ {
				if reBlock.MatchString(lines[j]) {
					break
				}
				body = append(body, lines[j])
			}
			failures = append(failures, cargoFailure{clip(current, 300), clip(m[1], 500), clip(strings.TrimSpace(strings.Join(body, "\n")), 2000)})
		}
	}
	return
}

type cmdResult struct {
	status         int
	stdout, stderr string
}

func runCmd(dir string, env []string, name string, args ...string) cmdResult {
	c := exec.Command(name, args...)
	c.Dir = dir
	if env != nil {
		c.Env = env
	}
	var o, e bytes.Buffer
	c.Stdout, c.Stderr = &o, &e
	err := c.Run()
	st := 0
	if err != nil {
		st = -1
		if ee, ok := err.(*exec.ExitError); ok {
			st = ee.ExitCode()
		}
	}
	return cmdResult{st, o.String(), e.String()}
}

func tail(s string, n int) string {
	if len(s) > n {
		return s[len(s)-n:]
	}
	return s
}

func cargoRun(dir string, env []string, args []string, isolated bool) cmdResult {
	full := offlineArgs(args)
	if !isolated {
		return runCmd(dir, env, "cargo", full...)
	}
	return runCmd(dir, env, "unshare", append([]string{"-rn", "sh", "-c", `python3 -c "` + loUp + `" && exec cargo "$@"`, "sh"}, full...)...)
}

type cargoSummary struct {
	Commit     string         `json:"commit"`
	Branch     string         `json:"branch,omitempty"`
	RanAt      int64          `json:"ran_at"`
	DurationMs int64          `json:"duration_ms"`
	Command    string         `json:"command"`
	Runner     string         `json:"runner"`
	Typecheck  string         `json:"typecheck"`
	Files      counts         `json:"files"`
	Tests      counts         `json:"tests"`
	Failures   []cargoFailure `json:"failures"`
}

// cmdCargoRun: dlops cargo-run [--ref sha|branch] [--windows] [--dry-run] [--no-isolation]
// Exit: 0 green, 1 clippy or a test failed, 2 the run or the publish could not happen.
func cmdCargoRun(args []string) error {
	dryRun, windows, noIso := hasFlag(args, "--dry-run"), hasFlag(args, "--windows"), hasFlag(args, "--no-isolation")
	ref := flagValue(args, "--ref", "")
	hub := strings.TrimRight(envOr("AGENT_HUB_URL", "https://agent.pms.id.vn"), "/")
	repo, err := repoRoot()
	if err != nil {
		return err
	}
	isolated := !noIso
	if isolated && runCmd("", nil, "unshare", "-rn", "sh", "-c", `python3 -c "`+loUp+`"`).status != 0 {
		fmt.Fprintln(os.Stderr, "cannot open a network namespace (unshare -rn): refusing to run code without isolation; pass --no-isolation to accept it")
		return exitCode(2)
	}
	started := time.Now()
	dir, worktree := repo, ""
	if ref != "" {
		tmp, err := os.MkdirTemp("", "cargo-run-")
		if err != nil {
			return err
		}
		os.RemoveAll(tmp)
		worktree = tmp
		f := runCmd("", nil, "git", "-C", repo, "fetch", "-q", "origin", ref)
		target := ref
		if f.status == 0 {
			target = "FETCH_HEAD"
		}
		if add := runCmd("", nil, "git", "-C", repo, "worktree", "add", "-q", "--detach", worktree, target); add.status != 0 {
			fmt.Fprintf(os.Stderr, "cannot check out %s: %s\n", ref, add.stderr)
			return exitCode(2)
		}
		dir = worktree
		defer func() {
			if _, err := os.Stat(worktree); err == nil {
				runCmd("", nil, "git", "-C", repo, "worktree", "remove", "--force", worktree)
			}
		}()
	}
	commit := strings.TrimSpace(runCmd("", nil, "git", "-C", dir, "rev-parse", "HEAD").stdout)
	osEnv := map[string]string{}
	for _, kv := range os.Environ() {
		if k, v, ok := strings.Cut(kv, "="); ok {
			osEnv[k] = v
		}
	}
	env := scrubbedEnv(osEnv, filepath.Join(repo, "target", "cargo-run"))
	if f := runCmd(dir, env, "cargo", "fetch", "--locked"); f.status != 0 {
		fmt.Fprintf(os.Stderr, "cargo fetch failed: %s\n", tail(f.stderr, 1500))
		return exitCode(2)
	}
	clippyRuns := [][]string{{"clippy", "--workspace", "--all-targets", "--", "-D", "warnings"}}
	if windows {
		clippyRuns = append(clippyRuns, []string{"clippy", "--workspace", "--all-targets", "--target", "x86_64-pc-windows-gnu", "--", "-D", "warnings"})
	}
	clippyFailures := []cargoFailure{}
	reErr := regexp.MustCompile(`^(error|warning)`)
	for _, a := range clippyRuns {
		c := cargoRun(dir, env, a, isolated)
		if c.status != 0 {
			var errs []string
			for _, l := range strings.Split(c.stderr, "\n") {
				if reErr.MatchString(l) {
					errs = append(errs, l)
				}
			}
			msg := strings.Join(errs, "\n")
			if msg == "" {
				msg = tail(c.stderr, 2000)
			}
			clippyFailures = append(clippyFailures, cargoFailure{"(clippy)", clip(strings.Join(a, " "), 500), clip(msg, 2000)})
		}
	}
	t := cargoRun(dir, env, []string{"test", "--workspace", "--no-fail-fast"}, isolated)
	files, tests, failures := parseCargoTest(t.stdout + "\n" + t.stderr)
	if t.status != 0 && tests.Failed == 0 && files.Failed == 0 {
		files.Failed++
		failures = append(failures, cargoFailure{"(build)", "cargo test", tail(t.stderr, 2000)})
	}
	branch := ref
	if branch == "" {
		branch = strings.TrimSpace(runCmd("", nil, "git", "-C", dir, "rev-parse", "--abbrev-ref", "HEAD").stdout)
	}
	win := ""
	if windows {
		win = " (+windows-gnu)"
	}
	iso := "no"
	if isolated {
		iso = "netns, no secrets"
	}
	sum := cargoSummary{Commit: commit, Branch: branch, RanAt: started.Unix(), DurationMs: time.Since(started).Milliseconds(),
		Command: "cargo clippy --workspace --all-targets -D warnings" + win + " && cargo test --workspace",
		Runner:  envOr("TEST_RUNNER", "local") + "; isolated: " + iso, Typecheck: "pass", Files: files, Tests: tests}
	if len(clippyFailures) > 0 {
		sum.Typecheck = "fail"
	}
	sum.Failures = append(clippyFailures, failures...)
	if len(sum.Failures) > 50 {
		sum.Failures = sum.Failures[:50]
	}
	failed := sum.Typecheck == "fail" || tests.Failed > 0 || files.Failed > 0
	fj, _ := json.Marshal(files)
	tj, _ := json.Marshal(tests)
	fmt.Printf("%s: clippy %s; binaries %s; tests %s\n", clip(commit, 12), sum.Typecheck, fj, tj)
	for _, f := range sum.Failures {
		fmt.Printf("  FAILED %s %s\n", f.File, f.Name)
	}
	bad := 0
	if failed {
		bad = 1
	}
	if dryRun {
		return exitCode(bad)
	}
	if err := publishCargo(hub, sum); err != nil {
		fmt.Fprintln(os.Stderr, err)
		return exitCode(2)
	}
	return exitCode(bad)
}

func envOr(k, d string) string {
	if v, ok := os.LookupEnv(k); ok {
		return v
	}
	return d
}

func publishCargo(hub string, sum cargoSummary) error {
	token := os.Getenv("AGENT_HUB_ADMIN_TOKEN")
	if token == "" {
		return fmt.Errorf("AGENT_HUB_ADMIN_TOKEN is not set: nothing published")
	}
	body, _ := json.Marshal(sum)
	req, _ := http.NewRequest(http.MethodPut, hub+"/admin/test-runs/cargo", bytes.NewReader(body))
	req.Header.Set("Authorization", "Bearer "+token)
	req.Header.Set("Content-Type", "application/json")
	if v := os.Getenv("AGENT_HUB_ACCESS_CLIENT_ID"); v != "" {
		req.Header.Set("CF-Access-Client-Id", v)
	}
	if v := os.Getenv("AGENT_HUB_ACCESS_CLIENT_SECRET"); v != "" {
		req.Header.Set("CF-Access-Client-Secret", v)
	}
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		return err
	}
	defer res.Body.Close()
	b, _ := io.ReadAll(res.Body)
	if res.StatusCode >= 300 {
		return fmt.Errorf("publish failed: HTTP %d %s", res.StatusCode, clip(string(b), 300))
	}
	fmt.Printf("published to %s: %s\n", hub, b)
	return nil
}
