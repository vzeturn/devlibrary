// Command guest runs ON the twin instance (pushed by dlops twin, started through SSM), one phase per
// call. The only thing written to stdout is one JSON object, so the harness stores it as it is.
// No SQL login is created or changed: the agent talks to the local instance with Windows
// authentication. Cross-compile with GOOS=windows GOARCH=amd64 (twin does it).
package main

import (
	_ "embed"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

//go:embed sample_smile.sql
var sampleSQL []byte

var sqlURLs = map[string]string{
	"2012": "https://download.microsoft.com/download/8/D/D/8DD7BDBA-CEF7-4D8E-8C16-D9F69527F909/ENU/x64/SQLEXPR_x64_ENU.exe",
	"2014": "https://download.microsoft.com/download/E/A/E/EAE6F7FC-767A-4038-A954-49B8B05D04EB/Express%2064BIT/SQLEXPR_x64_ENU.exe",
}

type guest struct {
	work, agent, hub, codeParam string
	logLines                    []string
}

func (g *guest) note(m string) { g.logLines = append(g.logLines, m) }

// run executes a native command, keeps the last lines of its output, returns the exit code.
func (g *guest) run(exe string, argv ...string) int {
	out, err := exec.Command(exe, argv...).CombinedOutput()
	rc := 0
	if err != nil {
		rc = -1
		if ee, ok := err.(*exec.ExitError); ok {
			rc = ee.ExitCode()
		}
	}
	g.note(fmt.Sprintf("%s %s -> exit %d", filepath.Base(exe), strings.Join(argv, " "), rc))
	lines := strings.Split(strings.TrimRight(string(out), "\r\n"), "\n")
	if len(lines) > 15 {
		lines = lines[len(lines)-15:]
	}
	if tail := strings.TrimSpace(strings.Join(lines, "\n")); tail != "" {
		g.note(strings.Join(lines, "\n"))
	}
	return rc
}

func fetch(url, dest string) error {
	resp, err := http.Get(url)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return fmt.Errorf("GET %s: %s", url, resp.Status)
	}
	f, err := os.Create(dest)
	if err != nil {
		return err
	}
	defer f.Close()
	_, err = io.Copy(f, resp.Body)
	return err
}

func (g *guest) installAgent(url string) (int, error) {
	if err := fetch(url, g.agent); err != nil {
		return 0, err
	}
	a := []string{"install", "--sql-auth", "windows", "--sql-server", ".\\TWIN", "--link-timeout", "60"}
	if g.hub != "" && g.codeParam != "" {
		out, err := exec.Command("powershell", "-NoProfile", "-Command",
			"(Get-SSMParameter -Name '"+g.codeParam+"' -WithDecryption $true).Value").Output()
		if err != nil {
			return 0, fmt.Errorf("reading the enrolment code: %w", err)
		}
		os.Setenv("DL_AGENT_ENROLL_CODE", strings.TrimSpace(string(out)))
		a = append(a, "--hub", g.hub)
	} else {
		a = append(a, "--skip-sql")
	}
	rc := g.run(g.agent, a...)
	os.Unsetenv("DL_AGENT_ENROLL_CODE")
	return rc, nil
}

func (g *guest) phase(phase, edition, installer, base string) error {
	switch phase {
	case "sql":
		u, ok := sqlURLs[edition]
		if !ok {
			return fmt.Errorf("unsupported SQL edition %s", edition)
		}
		setup := filepath.Join(g.work, "sqlexpr.exe")
		if err := fetch(u, setup); err != nil {
			return err
		}
		who, _ := exec.Command("whoami").Output()
		rc := g.run(setup, "/Q", "/ACTION=Install", "/FEATURES=SQLEngine", "/INSTANCENAME=TWIN",
			"/SQLSYSADMINACCOUNTS="+strings.TrimSpace(string(who)), "/IACCEPTSQLSERVERLICENSETERMS", "/SECURITYMODE=Windows")
		if rc != 0 && rc != 3010 {
			return fmt.Errorf("SQL Server setup failed (%d)", rc)
		}
		hits, _ := filepath.Glob("C:\\Program Files\\Microsoft SQL Server\\*\\Tools\\Binn\\sqlcmd.exe")
		if len(hits) == 0 {
			return fmt.Errorf("sqlcmd.exe not found after setup")
		}
		sample := filepath.Join(g.work, "sample_smile.sql")
		if err := os.WriteFile(sample, sampleSQL, 0o644); err != nil {
			return err
		}
		if rc := g.run(hits[0], "-S", ".\\TWIN", "-E", "-b", "-i", sample); rc != 0 {
			return fmt.Errorf("sample DB load failed (%d)", rc)
		}
		v, _ := exec.Command(hits[0], "-S", ".\\TWIN", "-E", "-h", "-1", "-Q",
			"SET NOCOUNT ON; SELECT CAST(SERVERPROPERTY('ProductVersion') AS varchar(32))").Output()
		g.note("sql version " + strings.TrimSpace(string(v)))
	case "install":
		first := installer
		if base != "" {
			first = base
		}
		if rc, err := g.installAgent(first); err != nil || rc != 0 {
			return orErr(err, "install failed")
		}
	case "upgrade":
		if rc, err := g.installAgent(installer); err != nil || rc != 0 {
			return orErr(err, "upgrade failed")
		}
		v, _ := exec.Command(g.agent, "status").CombinedOutput()
		g.note("version after upgrade: " + strings.TrimSpace(string(v)))
	case "selftest":
		if g.run(g.agent, "selftest", "--json", "--no-upload") != 0 {
			return fmt.Errorf("selftest reported failures")
		}
	case "uninstall":
		if _, err := os.Stat(g.agent); err != nil {
			return fmt.Errorf("no agent to uninstall")
		}
		if g.run(g.agent, "uninstall", "--purge") != 0 {
			return fmt.Errorf("uninstall failed")
		}
		if exec.Command("powershell", "-NoProfile", "-Command",
			"if (Get-Service -Name 'dl-agent*' -ErrorAction SilentlyContinue) { exit 7 }").Run() != nil {
			return fmt.Errorf("service still registered after uninstall")
		}
	default:
		return fmt.Errorf("unknown phase %q", phase)
	}
	return nil
}

func orErr(err error, msg string) error {
	if err != nil {
		return err
	}
	return fmt.Errorf("%s", msg)
}

func main() {
	phase := flag.String("phase", "", "sql|install|upgrade|selftest|uninstall")
	edition := flag.String("sql-edition", "2014", "SQL Express edition")
	installer := flag.String("installer-url", "", "dl-agent installer url")
	base := flag.String("base-installer-url", "", "first installer for the upgrade test")
	hub := flag.String("hub", "", "hub url")
	code := flag.String("code-param", "", "SSM parameter holding the enrolment code")
	flag.Parse()
	work := os.Getenv("TWIN_WORK")
	if work == "" {
		work = "C:\\twin"
	}
	g := &guest{work: work, agent: filepath.Join(work, "dl-agent.exe"), hub: *hub, codeParam: *code}
	ok := true
	if err := g.phase(*phase, *edition, *installer, *base); err != nil {
		ok = false
		g.note("error: " + err.Error())
	}
	b, _ := json.Marshal(map[string]any{"phase": *phase, "ok": ok, "log": append([]string{}, g.logLines...)})
	fmt.Println(string(b))
	if !ok {
		os.Exit(1)
	}
}
