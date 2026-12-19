package main

// Release steps for dl-agent (RT-3608, replaces scripts/release/rel.sh and canary.sh): from any
// machine with the repo, no Docker, no machine paths.
//
//	dlops rel fetch <version>            staged build (R2 dl-agent-builds/) -> dist/dl-agent/<version>/
//	dlops rel sign <version> <channel>   dist/dl-agent/<version>/<channel>.json (signed manifest)
//	dlops rel upload <version>           dist/dl-agent/<version>/<target>/ -> R2 dl-agent/<version>/
//	dlops rel canary <version>           PUT /admin/releases/dl-agent/<version> (canary manifest)
//	dlops rel gate <version>             GET .../gate
//	dlops rel promote <version>          POST .../promote with the stable manifest
//	REL_KIND=launcher|content  the same steps for the 2.x lines (product dl-agent-<kind>, signed kind)
//	REL_REQUIRED=1             sign as required (without it launchers ignore a launcher release)
//
// Environment (values never printed): DL_AGENT_RELEASE_SEED or DL_AGENT_RELEASE_SEED_FILE (default
// $CFG/release-2027.seed), DL_AGENT_RELEASE_KEY_ID (default rel-2027), CLOUDFLARE_API_TOKEN,
// AGENT_HUB_ADMIN_TOKEN + AGENT_HUB_ACCESS_CLIENT_ID/SECRET (or $CFG/admin.env), REL_TARGETS
// (default windows-x86_64 windows7-x86_64), MMEI_BUILD_DEFAULT_SQL_PASSWORD (or $CFG/einvoice-build.env).

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

type relKind struct {
	kind, prod, sfx string
	flags           []string
	targets         []string
}

func newRelKind(e *relEnv) (*relKind, error) {
	k := &relKind{kind: envDef("REL_KIND", "payload"), prod: "dl-agent"}
	switch k.kind {
	case "payload", "launcher", "content":
	default:
		return nil, fmt.Errorf("REL_KIND must be payload, launcher or content")
	}
	if k.kind != "payload" {
		k.prod, k.sfx, k.flags = "dl-agent-"+k.kind, "-"+k.kind, []string{"--kind=" + k.kind}
	}
	// A launcher replaces itself only from a release signed as required (ADR 0016 decision 4).
	if os.Getenv("REL_REQUIRED") == "1" {
		k.flags = append(k.flags, "--required")
	}
	k.targets = e.targets
	if k.kind == "content" {
		k.targets = []string{"any"}
	}
	return k, nil
}

func (k *relKind) file(target string) string {
	switch k.kind {
	case "launcher":
		if strings.HasPrefix(target, "linux-") {
			return "dl-agent-launcher"
		}
		return "dl-agent-launcher.exe"
	case "content":
		return "content.zip"
	}
	return binName(target)
}

// signPlan is what sign hands to the release example: comma lists of targets, URLs and files.
type signPlan struct {
	targets, urls, files string
	bins                 []string
}

func (e *relEnv) planSign(k *relKind, v string) (*signPlan, error) {
	d := e.dist(v)
	var t, u, b []string
	p := &signPlan{}
	for _, x := range k.targets {
		f := k.file(x)
		path := filepath.Join(d, x, f)
		if _, err := os.Stat(path); err != nil {
			return nil, fmt.Errorf("missing %s", path)
		}
		t = append(t, x)
		u = append(u, fmt.Sprintf("%s/v1/artifacts/%s/%s/%s/%s", e.hub, k.prod, v, x, f))
		b = append(b, path)
		p.bins = append(p.bins, path)
	}
	p.targets, p.urls, p.files = strings.Join(t, ","), strings.Join(u, ","), strings.Join(b, ",")
	return p, nil
}

func cmdRel(args []string) error {
	if len(args) < 2 {
		return fmt.Errorf("usage: rel fetch|sign|upload|canary|gate|promote <version> [channel]")
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	e := newRelEnv(root)
	cmd, v := args[0], args[1]
	if !versionRe.MatchString(v) {
		return fmt.Errorf("version must be x.y.z")
	}
	k, err := newRelKind(e)
	if err != nil {
		return err
	}
	d := e.dist(v)
	switch cmd {
	case "fetch":
		for _, t := range e.targets {
			f := binName(t)
			b, err := e.r2("GET", fmt.Sprintf("dl-agent-builds/%s/%s/%s", v, t, f), nil)
			if err != nil {
				return fmt.Errorf("no staged build for %s (run fly-build %s first)", t, v)
			}
			if err := os.MkdirAll(filepath.Join(d, t), 0o755); err != nil {
				return err
			}
			if err := os.WriteFile(filepath.Join(d, t, f), b, 0o755); err != nil {
				return err
			}
			sum := sha256.Sum256(b)
			fmt.Println(t, hex.EncodeToString(sum[:]))
		}
	case "sign":
		if len(args) < 3 {
			return fmt.Errorf("channel")
		}
		return e.sign(k, v, args[2])
	case "upload":
		if k.kind != "content" {
			for _, t := range k.targets {
				if err := checkReleaseKeysBin([]string{filepath.Join(d, t, k.file(t))}); err != nil {
					return err
				}
			}
		}
		for _, t := range k.targets {
			f := k.file(t)
			b, err := os.ReadFile(filepath.Join(d, t, f))
			if err != nil {
				return err
			}
			if _, err := e.r2("PUT", fmt.Sprintf("%s/%s/%s/%s", k.prod, v, t, f), b); err != nil {
				return err
			}
			fmt.Printf("uploaded %s/%s/%s/%s\n", k.prod, v, t, f)
		}
	case "canary":
		if k.kind == "payload" {
			if err := checkCanaryFloorFile(v, filepath.Join(e.root, "tools/dlops/migration-builds.txt")); err != nil {
				return err
			}
		}
		b, err := os.ReadFile(filepath.Join(d, "canary"+k.sfx+".json"))
		if err != nil {
			return fmt.Errorf("sign %s canary first", v)
		}
		return e.adminPrint("PUT", fmt.Sprintf("/admin/releases/%s/%s", k.prod, v), b, true)
	case "gate":
		return e.adminPrint("GET", fmt.Sprintf("/admin/releases/%s/%s/gate", k.prod, v), nil, false)
	case "promote":
		if k.kind == "payload" {
			if err := checkNotMigrationBuildFile(v, filepath.Join(e.root, "tools/dlops/migration-builds.txt")); err != nil {
				return err
			}
		}
		b, err := os.ReadFile(filepath.Join(d, "stable"+k.sfx+".json"))
		if err != nil {
			return fmt.Errorf("sign %s stable first", v)
		}
		body, _ := json.Marshal(map[string]string{"manifest": string(b)})
		if err := os.WriteFile(filepath.Join(d, "promote"+k.sfx+".json"), body, 0o644); err != nil {
			return err
		}
		return e.adminPrint("POST", fmt.Sprintf("/admin/releases/%s/%s/promote", k.prod, v), body, true)
	default:
		return fmt.Errorf("unknown command %s", cmd)
	}
	return nil
}

// adminPrint prints the hub answer (and " HTTP <code>" when withCode, as curl -w did).
func (e *relEnv) adminPrint(method, path string, body []byte, withCode bool) error {
	st, b, err := e.admin(method, path, body)
	if err != nil {
		return err
	}
	if st < 200 || st > 299 {
		if isHTMLBody(b) && (st == 401 || st == 403) {
			fmt.Printf("HTTP %d\nCloudflare Access denied: check AGENT_HUB_ACCESS_* in admin.env\n", st)
		} else if isHTMLBody(b) {
			fmt.Printf("HTTP %d\n", st)
		} else if withCode {
			fmt.Printf("%s HTTP %d\n", b, st)
		} else {
			fmt.Printf("%s\n", b)
		}
		return fmt.Errorf("hub %s %s: HTTP %d", method, path, st)
	}
	if withCode {
		fmt.Printf("%s HTTP %d\n", b, st)
	} else {
		fmt.Printf("%s\n", b)
	}
	return nil
}

// isHTMLBody tells an HTML page (the Cloudflare Access login/deny page) from an API answer.
func isHTMLBody(b []byte) bool {
	s := strings.ToLower(strings.TrimSpace(string(b)))
	return strings.HasPrefix(s, "<!doctype html") || strings.HasPrefix(s, "<html")
}

// seedFile writes the release seed to a 0600 temp file (the cargo example reads a path).
func (e *relEnv) seedFile() (string, error) {
	var seed []byte
	if s := os.Getenv("DL_AGENT_RELEASE_SEED"); s != "" {
		seed = []byte(s)
	} else {
		b, err := os.ReadFile(envDef("DL_AGENT_RELEASE_SEED_FILE", filepath.Join(e.cfg, "release-2027.seed")))
		if err != nil {
			return "", err
		}
		seed = b
	}
	f, err := os.CreateTemp("", "dl-seed-*")
	if err != nil {
		return "", err
	}
	defer f.Close()
	if err := f.Chmod(0o600); err != nil {
		return "", err
	}
	_, err = f.Write(seed)
	return f.Name(), err
}

// signArgs is the argument list of the cargo release example (the seed is a file path).
func signArgs(seed, keyID, ch, v string, p *signPlan, flags []string) []string {
	a := []string{"run", "-q", "-p", "dl-agent", "--example", "release", "--", "sign", seed, keyID, "dl-agent", ch, v, p.targets, p.urls, p.files}
	return append(a, flags...)
}

func (e *relEnv) sign(k *relKind, v, ch string) error {
	if ch != "canary" && ch != "stable" {
		return fmt.Errorf("channel must be canary or stable")
	}
	p, err := e.planSign(k, v)
	if err != nil {
		return err
	}
	if k.kind == "payload" {
		if err := e.checkBuildPassword(p.bins); err != nil {
			return err
		}
	}
	if k.kind != "content" {
		if err := checkReleaseKeysBin(p.bins); err != nil {
			return err
		}
	}
	seed, err := e.seedFile()
	if err != nil {
		return err
	}
	defer os.Remove(seed)
	out := filepath.Join(e.dist(v), ch+k.sfx+".json")
	c := exec.Command("cargo", signArgs(seed, envDef("DL_AGENT_RELEASE_KEY_ID", "rel-2027"), ch, v, p, k.flags)...)
	c.Dir, c.Stderr = e.root, os.Stderr
	c.Env = append(os.Environ(), "PATH="+os.Getenv("PATH")+":"+filepath.Join(os.Getenv("HOME"), ".cargo/bin"))
	b, err := c.Output()
	if err != nil {
		return fmt.Errorf("cargo sign: %w", err)
	}
	if err := os.WriteFile(out, b, 0o644); err != nil {
		return err
	}
	var m struct {
		Kind      string            `json:"kind"`
		Channel   string            `json:"channel"`
		Version   string            `json:"version"`
		Artifacts []json.RawMessage `json:"artifacts"`
	}
	if err := json.Unmarshal(b, &m); err != nil {
		return fmt.Errorf("manifest: %w", err)
	}
	if m.Kind == "" {
		m.Kind = "payload"
	}
	fmt.Println(m.Kind, m.Channel, m.Version, len(m.Artifacts), "artifacts signed")
	return nil
}

// cmdCanary: build, fetch, sign both channels, upload and publish the canary manifest.
func cmdCanary(args []string) error {
	if len(args) < 1 {
		return fmt.Errorf("usage: canary <version> [targets...]")
	}
	v := args[0]
	if len(args) > 1 {
		os.Setenv("REL_TARGETS", strings.Join(args[1:], " "))
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	// Speed gate (RT-2078, docs/perf/dl-agent-budgets.md): PERF_GATE=1 refuses a build whose
	// loop timings are over budget, before anything is built or published.
	if os.Getenv("PERF_GATE") == "1" {
		c := exec.Command("go", "run", "-C", filepath.Join(root, "tools/dlops"), ".", "perf")
		c.Stdout, c.Stderr = os.Stdout, os.Stderr
		if err := c.Run(); err != nil {
			return fmt.Errorf("perf gate: %w", err)
		}
	}
	if err := cmdFlyBuild(append([]string{v}, strings.Fields(os.Getenv("REL_TARGETS"))...)); err != nil {
		return err
	}
	return canarySteps(v, cmdRel)
}

// canarySteps runs the release steps in order and prints the success line only when all passed.
func canarySteps(v string, run func([]string) error) error {
	for _, s := range [][]string{{"fetch", v}, {"sign", v, "canary"}, {"sign", v, "stable"}, {"upload", v}, {"canary", v}} {
		if err := run(s); err != nil {
			return err
		}
	}
	fmt.Printf("dl-agent %s is on canary. Check: dlops rel gate %s\n", v, v)
	return nil
}
