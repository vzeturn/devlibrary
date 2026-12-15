package main

// sr-sql-ro (RT-2698, RT-2720): the read-only SQL login ai_ro on the AWS demo SQL host, driven
// through SSM. provision creates or re-checks it, measure times dbo.rptReservMasterList, agent-logs
// aggregates fo.reservation.list results of the demo dl-agent log. See docs of the old README.

import (
	"bytes"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha1"
	"crypto/x509"
	"encoding/base64"
	"encoding/pem"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"regexp"
	"strings"
	"time"
)

func awsRegion() string { return envOr("AWS_REGION", "ap-southeast-1") }

func aws(args ...string) (string, error) {
	c := exec.Command("aws", append(args[:1:1], append([]string{"--region", awsRegion()}, args[1:]...)...)...)
	var o, e bytes.Buffer
	c.Stdout, c.Stderr = &o, &e
	if err := c.Run(); err != nil {
		return o.String(), fmt.Errorf("aws %s: %w: %s", args[0], err, strings.TrimSpace(e.String()))
	}
	return strings.TrimSpace(o.String()), nil
}

func demoInstance() (string, error) {
	if id := os.Getenv("INSTANCE_ID"); id != "" {
		return id, nil
	}
	out, err := exec.Command("aws", "ec2", "describe-instances", "--region", awsRegion(),
		"--filters", "Name=tag:Name,Values=azolo-demo-sql", "Name=instance-state-name,Values=running",
		"--query", "Reservations[].Instances[].InstanceId", "--output", "text").Output()
	if err != nil {
		return "", err
	}
	id := strings.TrimSpace(string(out))
	if id == "" {
		return "", errors.New("no running instance tagged Name=azolo-demo-sql")
	}
	return id, nil
}

// ssmRun sends the script to the instance and returns its output; fails when the command fails.
// The script text is logged in SSM history, so it must never contain a secret.
func ssmRun(id, script string) (string, error) {
	b64 := base64.StdEncoding.EncodeToString([]byte(script))
	cmds := fmt.Sprintf(`commands=["f=$(mktemp); echo %s | base64 -d >$f; bash $f 2>&1; rc=$?; rm -f $f; exit $rc"]`, b64)
	cid, err := aws("ssm", "send-command", "--instance-ids", id, "--document-name", "AWS-RunShellScript",
		"--timeout-seconds", "600", "--parameters", cmds, "--query", "Command.CommandId", "--output", "text")
	if err != nil {
		return "", err
	}
	var status string
	for {
		time.Sleep(5 * time.Second)
		status, err = aws("ssm", "get-command-invocation", "--command-id", cid, "--instance-id", id, "--query", "Status", "--output", "text")
		if err != nil {
			return "", err
		}
		if status != "Pending" && status != "InProgress" && status != "Delayed" {
			break
		}
	}
	out, err := aws("ssm", "get-command-invocation", "--command-id", cid, "--instance-id", id, "--query", "StandardOutputContent", "--output", "text")
	if err != nil {
		return "", err
	}
	if status != "Success" {
		return out, fmt.Errorf("ssm command %s ended: %s", cid, status)
	}
	return out, nil
}

var (
	reWindow = regexp.MustCompile(`^[0-9]{2}/[0-9]{2}/[0-9]{4}:[0-9]{2}/[0-9]{2}/[0-9]{4}$`)
	reDay    = regexp.MustCompile(`^[0-9]{4}-[0-9]{2}-[0-9]{2}$`)
)

// measureScript builds the script of "measure": MODE and WINDOWS first, then the payload.
func measureScript(plan bool, windows []string) (string, error) {
	if len(windows) == 0 {
		windows = []string{"08/24/2026:11/24/2026", "11/17/2026:11/24/2026"}
	}
	for _, w := range windows {
		if !reWindow.MatchString(w) {
			return "", exitCodeMsg(2, "bad window: "+w)
		}
	}
	mode := "stats"
	if plan {
		mode = "plan"
	}
	return "MODE=" + mode + "\nWINDOWS='" + strings.Join(windows, " ") + "'\n" + remoteMeasure, nil
}

type codedErr struct {
	code int
	msg  string
}

func (e codedErr) Error() string { return e.msg }
func (e codedErr) Unwrap() error { return exitCode(e.code) }

func exitCodeMsg(code int, msg string) error { return codedErr{code, msg} }

func cmdSrSqlRo(args []string) error {
	if len(args) == 0 {
		return errors.New("usage: dlops sr-sql-ro provision | measure [--plan] [FROM:TO ...] | agent-logs [YYYY-MM-DD]")
	}
	switch args[0] {
	case "measure":
		rest := args[1:]
		plan := len(rest) > 0 && rest[0] == "--plan"
		if plan {
			rest = rest[1:]
		}
		script, err := measureScript(plan, rest)
		if err != nil {
			return err
		}
		return remoteAndPrint(script)
	case "agent-logs":
		day := time.Now().UTC().Format("2006-01-02")
		if len(args) > 1 {
			day = args[1]
		}
		if !reDay.MatchString(day) {
			return exitCodeMsg(2, "bad day: "+day)
		}
		return remoteAndPrint("DAY=" + day + "\n" + remoteAgentLogs)
	case "provision":
		return srProvision()
	}
	return fmt.Errorf("unknown sr-sql-ro command %q", args[0])
}

func remoteAndPrint(script string) error {
	id, err := demoInstance()
	if err != nil {
		return err
	}
	out, err := ssmRun(id, script)
	fmt.Println(out)
	return err
}

// srProvision creates (or re-checks) ai_ro and stores SR_SQL_RO_USER / SR_SQL_RO_PASSWORD in the
// dev-library cloud kit. Safe to rerun. The password comes back RSA-OAEP encrypted for a one-time key.
func srProvision() error {
	id, err := demoInstance()
	if err != nil {
		return err
	}
	key, err := rsa.GenerateKey(rand.Reader, 3072)
	if err != nil {
		return err
	}
	der, err := x509.MarshalPKIXPublicKey(&key.PublicKey)
	if err != nil {
		return err
	}
	pub := pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: der})
	script := "PUBKEY_B64=" + base64.StdEncoding.EncodeToString(pub) + "\n" + remoteProvision
	out, err := ssmRun(id, script)
	var shown []string
	var enc string
	for _, l := range strings.Split(out, "\n") {
		if strings.HasPrefix(l, "PWENC:") {
			enc = strings.TrimPrefix(l, "PWENC:")
		} else {
			shown = append(shown, l)
		}
	}
	fmt.Fprint(os.Stderr, "")
	if err != nil {
		fmt.Fprintln(os.Stderr, strings.Join(shown, "\n"))
		return exitCode(1)
	}
	fmt.Println(strings.Join(shown, "\n"))
	ct, err := base64.StdEncoding.DecodeString(strings.TrimSpace(enc))
	if err != nil || len(ct) == 0 {
		return errors.New("no encrypted password in the remote output")
	}
	pw, err := rsa.DecryptOAEP(sha1.New(), nil, key, ct, nil)
	if err != nil {
		return err
	}
	return kitPut(strings.TrimSpace(string(pw)))
}

// kitPut stores the password through the Request Tracking watcher client (another repo, python).
const kitPutPy = `import os, sys
sys.path.insert(0, os.path.expanduser("~/Projects/request-tracking/agent"))
from rt_watcher import rt_call
N = ("SR_SQL_RO_USER", "SR_SQL_RO_PASSWORD")
pw = sys.stdin.read().strip()
if not pw:
    sys.exit("no password on stdin; kit not changed")
meta = {n: {"provider": "SQL Server (AWS demo host azolo-demo-sql)",
            "purpose": "read-only login ai_ro: EXECUTE and VIEW DEFINITION on SMILE_FO.dbo.rptReservMasterList",
            "used_where": "devlibrary dlops sr-sql-ro"} for n in N}
rt_call("set_cloud_kit", {"project_id": "dev-library", "merge": True, "secrets": {N[0]: "ai_ro", N[1]: pw}, "meta": meta})
print("kit dev-library: set " + ", ".join(N))
`

func kitPut(pw string) error {
	c := exec.Command("python3", "-c", kitPutPy)
	c.Stdin = strings.NewReader(pw)
	c.Stdout, c.Stderr = os.Stdout, os.Stderr
	return c.Run()
}
