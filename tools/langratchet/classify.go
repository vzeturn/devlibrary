package main

import (
	"path"
	"regexp"
	"strings"
)

// countedLangs are the scc language names that count as programming code
// for the Rust/Go metric (ADR 0018). Data and docs (JSON, SQL, Markdown, ...)
// are not counted.
var countedLangs = map[string]bool{
	"Rust": true, "Go": true, "TypeScript": true, "C#": true, "Python": true,
	"Shell": true, "JavaScript": true, "Powershell": true, "Batch": true,
	"Java": true, "C": true, "C++": true, "Ruby": true, "PHP": true, "Kotlin": true,
}

// foreignExt lists code extensions that are neither Rust nor Go.
var foreignExt = map[string]bool{
	".ts": true, ".tsx": true, ".mts": true, ".cts": true, ".js": true, ".jsx": true,
	".mjs": true, ".cjs": true, ".py": true, ".cs": true, ".sh": true, ".bash": true,
	".ps1": true, ".psm1": true, ".bat": true, ".cmd": true, ".java": true,
	".kt": true, ".rb": true, ".php": true, ".c": true, ".cpp": true, ".cc": true,
}

// isForeignCode reports whether p has a non-Rust/Go code extension.
func isForeignCode(p string) bool {
	return foreignExt[strings.ToLower(path.Ext(p))]
}

// globToRegexp: "**" matches across "/", "*" and "?" stay inside one segment.
func globToRegexp(g string) *regexp.Regexp {
	var b strings.Builder
	b.WriteString("^")
	for i := 0; i < len(g); i++ {
		switch c := g[i]; c {
		case '*':
			if i+1 < len(g) && g[i+1] == '*' {
				i++
				if i+1 < len(g) && g[i+1] == '/' {
					i++
					b.WriteString("(?:.*/)?")
				} else {
					b.WriteString(".*")
				}
			} else {
				b.WriteString("[^/]*")
			}
		case '?':
			b.WriteString("[^/]")
		default:
			b.WriteString(regexp.QuoteMeta(string(c)))
		}
	}
	b.WriteString("$")
	return regexp.MustCompile(b.String())
}

// parseAllow reads allowlist lines: "glob  # ADR 00NN reason". Blank lines and
// full-line comments are skipped; a glob without an ADR citation is an error.
func parseAllow(text string) ([]*regexp.Regexp, []string) {
	var res []*regexp.Regexp
	var errs []string
	for n, line := range strings.Split(text, "\n") {
		line = strings.TrimSpace(line)
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		glob, comment, _ := strings.Cut(line, "#")
		glob = strings.TrimSpace(glob)
		if !strings.Contains(comment, "ADR") {
			errs = append(errs, "allowlist line "+itoa(n+1)+" does not cite an ADR: "+glob)
			continue
		}
		res = append(res, globToRegexp(glob))
	}
	return res, errs
}

func itoa(n int) string {
	if n == 0 {
		return "0"
	}
	s := ""
	for ; n > 0; n /= 10 {
		s = string(rune('0'+n%10)) + s
	}
	return s
}

// violations returns added paths with foreign code extensions not allowlisted.
// nameStatus is the output of "git diff --cached --name-status".
func violations(nameStatus string, allow []*regexp.Regexp) []string {
	var bad []string
	for _, line := range strings.Split(nameStatus, "\n") {
		f := strings.Split(line, "\t")
		if len(f) < 2 || (f[0] != "A" && !strings.HasPrefix(f[0], "C")) {
			continue
		}
		p := f[len(f)-1]
		if !isForeignCode(p) {
			continue
		}
		ok := false
		for _, re := range allow {
			if re.MatchString(p) {
				ok = true
				break
			}
		}
		if !ok {
			bad = append(bad, p)
		}
	}
	return bad
}
