// Command langratchet measures the Rust/Go share of code and guards it (ADR 0018).
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strings"
)

const (
	baselineFile = "docs/metrics/rust-go.json"
	allowFile    = "docs/metrics/rust-go-allow.txt"
	sccExclude   = "vendor,node_modules,dist,target,.git,generated"
)

type result struct {
	Rust   int            `json:"rust"`
	Go     int            `json:"go"`
	Other  int            `json:"other"`
	Total  int            `json:"total"`
	Pct    float64        `json:"pct"`
	ByLang map[string]int `json:"by_lang"`
	ByDir  map[string]int `json:"by_dir,omitempty"`
}

type sccLang struct {
	Name  string `json:"Name"`
	Code  int    `json:"Code"`
	Files []struct {
		Location string `json:"Location"`
		Code     int    `json:"Code"`
	} `json:"Files"`
}

func sccBin() string {
	if p := os.Getenv("SCC"); p != "" {
		return p
	}
	return "scc"
}

func measure(root string, byDir bool) (*result, error) {
	args := []string{"--exclude-dir", sccExclude, "-f", "json"}
	if byDir {
		args = append(args, "--by-file")
	}
	cmd := exec.Command(sccBin(), append(args, ".")...)
	cmd.Dir = root
	cmd.Stderr = os.Stderr
	out, err := cmd.Output()
	if err != nil {
		return nil, fmt.Errorf("scc: %w", err)
	}
	var langs []sccLang
	if err := json.Unmarshal(out, &langs); err != nil {
		return nil, fmt.Errorf("scc json: %w", err)
	}
	return summarize(langs, byDir), nil
}

func summarize(langs []sccLang, byDir bool) *result {
	r := &result{ByLang: map[string]int{}}
	if byDir {
		r.ByDir = map[string]int{}
	}
	for _, l := range langs {
		if !countedLangs[l.Name] {
			continue
		}
		r.ByLang[l.Name] = l.Code
		r.Total += l.Code
		switch l.Name {
		case "Rust":
			r.Rust = l.Code
		case "Go":
			r.Go = l.Code
		default:
			r.Other += l.Code
			if byDir {
				for _, f := range l.Files {
					p := strings.Split(strings.TrimPrefix(f.Location, "./"), "/")
					if len(p) > 2 {
						p = p[:2]
					} else {
						p = p[:1]
					}
					r.ByDir[strings.Join(p, "/")] += f.Code
				}
			}
		}
	}
	if r.Total > 0 {
		r.Pct = float64(int(float64(r.Rust+r.Go)/float64(r.Total)*1e6+0.5)) / 1e4
	}
	return r
}

// repoRoot prefers LANGRATCHET_ROOT (lefthook passes the repo root): inside a git hook
// GIT_DIR is set, so after "go run -C" git rev-parse --show-toplevel returns the cwd.
func repoRoot() (string, error) {
	if r := os.Getenv("LANGRATCHET_ROOT"); r != "" {
		return r, nil
	}
	out, err := exec.Command("git", "rev-parse", "--show-toplevel").Output()
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(string(out)), nil
}

func main() {
	if len(os.Args) < 2 {
		fmt.Fprintln(os.Stderr, "usage: langratchet measure [-by-dir] | check | guard")
		os.Exit(2)
	}
	root, err := repoRoot()
	if err != nil {
		fmt.Fprintln(os.Stderr, "langratchet:", err)
		os.Exit(2)
	}
	switch os.Args[1] {
	case "measure":
		byDir := len(os.Args) > 2 && os.Args[2] == "-by-dir"
		r, err := measure(root, byDir)
		fail(err)
		b, _ := json.MarshalIndent(r, "", "  ")
		fmt.Println(string(b))
	case "check":
		fail(runCheck(root))
	case "guard":
		fail(runGuard(root))
	default:
		fmt.Fprintln(os.Stderr, "unknown command", os.Args[1])
		os.Exit(2)
	}
}

func fail(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "langratchet:", err)
		os.Exit(1)
	}
}

func runCheck(root string) error {
	raw, err := os.ReadFile(filepath.Join(root, baselineFile))
	if err != nil {
		return err
	}
	var base result
	if err := json.Unmarshal(raw, &base); err != nil {
		return fmt.Errorf("%s: %w", baselineFile, err)
	}
	cur, err := measure(root, false)
	if err != nil {
		return err
	}
	fmt.Printf("rust+go %.2f%% (baseline %.2f%%)\n", cur.Pct, base.Pct)
	if cur.Pct < base.Pct {
		return fmt.Errorf("Rust/Go share fell from %.2f%% to %.2f%%: port instead of adding foreign code (ADR 0018)", base.Pct, cur.Pct)
	}
	return nil
}

func runGuard(root string) error {
	allowText, err := os.ReadFile(filepath.Join(root, allowFile))
	if err != nil {
		return err
	}
	allow, errs := parseAllow(string(allowText))
	if len(errs) > 0 {
		return fmt.Errorf("%s", strings.Join(errs, "; "))
	}
	cmd := exec.Command("git", "diff", "--cached", "--name-status")
	cmd.Dir = root
	out, err := cmd.Output()
	if err != nil {
		return err
	}
	bad := violations(string(out), allow)
	sort.Strings(bad)
	if len(bad) > 0 {
		return fmt.Errorf("new non-Rust/Go code not in %s (write it in Rust or Go, ADR 0018):\n  %s", allowFile, strings.Join(bad, "\n  "))
	}
	return nil
}
