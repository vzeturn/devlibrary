package main

// dlops twin: launches a throwaway Windows Server instance, runs the dl-agent install/upgrade/
// selftest/uninstall phases on it through SSM and always terminates it (port of scripts/twin/twin.sh).

import (
	"bytes"
	"compress/gzip"
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"time"
)

var (
	twinStderr   io.Writer     = os.Stderr
	twinPoll     time.Duration = 10 * time.Second
	twinChunkLen               = 60000
)

type twinDie struct{ msg string }

type twinRun struct {
	dry        bool
	region     string
	instanceID string
	paramName  string
	runID      string
	work       string
	results    []string
	cancel     context.CancelFunc
	mu         sync.Mutex
	sigRC      int
}

func twinEnv(k, d string) string {
	if v := os.Getenv(k); v != "" {
		return v
	}
	return d
}

func (t *twinRun) log(f string, a ...any) { fmt.Fprintf(twinStderr, "twin: "+f+"\n", a...) }

func (t *twinRun) die(f string, a ...any) { panic(twinDie{fmt.Sprintf(f, a...)}) }

// awsCall runs one aws CLI call; in dry-run it prints the call (secret values masked) and answers a canned value.
func (t *twinRun) awsCall(ctx context.Context, args ...string) (string, error) {
	if t.dry {
		shown := make([]string, len(args))
		for i, a := range args {
			shown[i] = a
			if i > 0 && args[i-1] == "--value" {
				shown[i] = "***"
			}
		}
		fmt.Fprintf(twinStderr, "+ aws %s\n", strings.Join(shown, " "))
		if len(args) < 2 {
			return "", nil
		}
		switch args[0] + " " + args[1] {
		case "ec2 run-instances":
			return "i-0dryrun0000000000", nil
		case "ssm get-parameter":
			return "ami-0dryrun000000000", nil
		case "ssm get-command-invocation":
			return "{\"dry_run\":true}", nil
		case "ssm send-command":
			return "dryrun-command-id", nil
		}
		return "", nil
	}
	full := append([]string{"--region", t.region, "--no-cli-pager", "--output", "text"}, args...)
	cmd := exec.CommandContext(ctx, "aws", full...)
	cmd.Stderr = twinStderr
	out, err := cmd.Output()
	return strings.TrimRight(string(out), "\n"), err
}

// must is awsCall that aborts the run on failure (the old script ran under set -e).
func (t *twinRun) must(ctx context.Context, args ...string) string {
	out, err := t.awsCall(ctx, args...)
	if err != nil {
		t.die("aws %s failed: %v", strings.Join(args[:min(2, len(args))], " "), err)
	}
	return out
}

func (t *twinRun) cleanup(rc int) int {
	ctx := context.Background()
	fail := false
	ids := t.instanceID
	if ids == "" && !t.dry {
		ids, _ = t.awsCall(ctx, "ec2", "describe-instances", "--filters", "Name=tag:twin-run,Values="+t.runID,
			"Name=instance-state-name,Values=pending,running,stopping,stopped",
			"--query", "Reservations[].Instances[].InstanceId")
	}
	if ids = strings.TrimSpace(ids); ids != "" {
		t.log("terminating %s", ids)
		idArgs := strings.Fields(ids)
		_, e1 := t.awsCall(ctx, append([]string{"ec2", "terminate-instances", "--instance-ids"}, idArgs...)...)
		var e2 error
		if e1 == nil {
			_, e2 = t.awsCall(ctx, append([]string{"ec2", "wait", "instance-terminated", "--instance-ids"}, idArgs...)...)
		}
		if e1 == nil && e2 == nil {
			t.log("terminated %s", ids)
		} else {
			t.log("FAILED to terminate %s: terminate it by hand (tag twin-run=%s); the guest also shuts itself down after %s min", ids, t.runID, twinEnv("TWIN_TTL_MIN", "120"))
			fail = true
		}
	}
	if t.paramName != "" {
		if _, err := t.awsCall(ctx, "ssm", "delete-parameter", "--name", t.paramName); err != nil {
			t.log("could not delete %s", t.paramName)
		}
	}
	os.RemoveAll(t.work)
	if rc == 0 && fail {
		rc = 3
	}
	return rc
}

func (t *twinRun) ssmRun(ctx context.Context, file string) string {
	cid := t.must(ctx, "ssm", "send-command", "--instance-ids", t.instanceID, "--document-name", "AWS-RunPowerShellScript",
		"--parameters", "file://"+file, "--timeout-seconds", "1800", "--query", "Command.CommandId")
	if !t.dry {
		t.awsCall(ctx, "ssm", "wait", "command-executed", "--command-id", cid, "--instance-id", t.instanceID)
	}
	return cid
}

func (t *twinRun) writeParams(name string, cmds ...string) string {
	b, _ := json.Marshal(map[string][]string{"commands": cmds})
	p := filepath.Join(t.work, name)
	if err := os.WriteFile(p, b, 0o600); err != nil {
		t.die("write %s: %v", p, err)
	}
	return p
}

// send runs one guest phase through SSM and records its JSON; false when the phase did not succeed.
func (t *twinRun) send(ctx context.Context, phase string, args ...string) bool {
	cmd := `C:\twin\guest.exe -phase ` + phase
	if len(args) > 0 {
		cmd += " " + strings.Join(args, " ")
	}
	cid := t.ssmRun(ctx, t.writeParams("params.json", cmd))
	status := t.must(ctx, "ssm", "get-command-invocation", "--command-id", cid, "--instance-id", t.instanceID, "--query", "Status")
	out := t.must(ctx, "ssm", "get-command-invocation", "--command-id", cid, "--instance-id", t.instanceID, "--query", "StandardOutputContent")
	if t.dry {
		status = "Success"
	}
	if out == "" {
		out = "{}"
	}
	t.results = append(t.results, fmt.Sprintf("{\"phase\":%q,\"ssm_status\":%q,\"result\":%s}", phase, status, out))
	return status == "Success"
}

// guestExe returns the Windows guest binary: TWIN_GUEST_EXE, else built from tools/dlops/guest.
func (t *twinRun) guestExe() []byte {
	if p := os.Getenv("TWIN_GUEST_EXE"); p != "" {
		b, err := os.ReadFile(p)
		if err != nil {
			t.die("TWIN_GUEST_EXE: %v", err)
		}
		return b
	}
	root, err := repoRoot()
	if err != nil {
		t.die("%v", err)
	}
	out := filepath.Join(t.work, "guest.exe")
	cmd := exec.Command("go", "build", "-trimpath", "-ldflags", "-s -w", "-o", out, ".")
	cmd.Dir = filepath.Join(root, "tools", "dlops", "guest")
	cmd.Env = append(os.Environ(), "GOOS=windows", "GOARCH=amd64", "CGO_ENABLED=0")
	if o, err := cmd.CombinedOutput(); err != nil {
		t.die("building the guest: %v\n%s", err, o)
	}
	b, _ := os.ReadFile(out)
	return b
}

// pushGuest copies the guest binary to C:\twin on the instance (gzip + base64 in SSM-sized chunks).
func (t *twinRun) pushGuest(ctx context.Context) {
	if t.dry {
		t.ssmRun(ctx, t.writeParams("push.json", "New-Item -ItemType Directory -Force C:\\twin | Out-Null"))
		return
	}
	var gz bytes.Buffer
	zw := gzip.NewWriter(&gz)
	zw.Write(t.guestExe())
	zw.Close()
	enc := base64.StdEncoding.EncodeToString(gz.Bytes())
	t.ssmRun(ctx, t.writeParams("push.json", "New-Item -ItemType Directory -Force C:\\twin | Out-Null", "Remove-Item C:\\twin\\guest.gz -ErrorAction SilentlyContinue"))
	for i := 0; i < len(enc); i += twinChunkLen {
		part := enc[i:min(i+twinChunkLen, len(enc))]
		t.ssmRun(ctx, t.writeParams("push.json", fmt.Sprintf(
			"$f=[IO.File]::Open('C:\\twin\\guest.gz','Append');$b=[Convert]::FromBase64String('%s');$f.Write($b,0,$b.Length);$f.Close()", part)))
	}
	t.ssmRun(ctx, t.writeParams("push.json",
		"$i=[IO.File]::OpenRead('C:\\twin\\guest.gz');$o=[IO.File]::Create('C:\\twin\\guest.exe');$z=New-Object IO.Compression.GzipStream($i,[IO.Compression.CompressionMode]::Decompress);$z.CopyTo($o);$z.Close();$o.Close();$i.Close()"))
}

func runTwin(args []string) (rc int) {
	t := &twinRun{dry: os.Getenv("DRY_RUN") == "1", region: twinEnv("TWIN_REGION", "ap-southeast-1")}
	out := twinEnv("TWIN_OUT", "twin-results.json")
	installer := os.Getenv("TWIN_INSTALLER_URL")
	for i := 0; i < len(args); i++ {
		switch args[i] {
		case "--dry-run":
			t.dry = true
		case "--out", "--installer-url":
			if i+1 >= len(args) {
				fmt.Fprintf(twinStderr, "twin: %s needs a value\n", args[i])
				return 1
			}
			if args[i] == "--out" {
				out = args[i+1]
			} else {
				installer = args[i+1]
			}
			i++
		case "-h", "--help":
			fmt.Println("usage: dlops twin [--dry-run] [--out FILE] [--installer-url URL]")
			return 0
		default:
			fmt.Fprintf(twinStderr, "twin: unknown argument: %s\n", args[i])
			return 1
		}
	}
	t.runID = fmt.Sprintf("twin-%s-%d", time.Now().UTC().Format("20060102T150405Z"), os.Getpid())
	work, err := os.MkdirTemp("", "twin")
	if err != nil {
		fmt.Fprintf(twinStderr, "twin: %v\n", err)
		return 1
	}
	t.work = work
	ctx, cancel := context.WithCancel(context.Background())
	t.cancel = cancel
	sigs := make(chan os.Signal, 2)
	signal.Notify(sigs, os.Interrupt, syscall.SIGTERM)
	defer signal.Stop(sigs)
	go func() {
		if s, ok := <-sigs; ok {
			t.mu.Lock()
			t.sigRC = 130
			if s == syscall.SIGTERM {
				t.sigRC = 143
			}
			t.mu.Unlock()
			cancel()
		}
	}()
	defer func() {
		if r := recover(); r != nil {
			d, ok := r.(twinDie)
			if !ok {
				panic(r)
			}
			fmt.Fprintf(twinStderr, "twin: %s\n", d.msg)
			rc = 1
		}
		t.mu.Lock()
		if t.sigRC != 0 {
			rc = t.sigRC
		}
		t.mu.Unlock()
		rc = t.cleanup(rc)
	}()
	return t.main(ctx, out, installer)
}

func (t *twinRun) main(ctx context.Context, out, installer string) int {
	need := func(k string) {
		if os.Getenv(k) == "" {
			t.die("%s is not set", k)
		}
	}
	if !t.dry {
		for _, k := range []string{"AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "TWIN_SUBNET_ID", "TWIN_SECURITY_GROUP_ID", "TWIN_INSTANCE_PROFILE"} {
			need(k)
		}
		if _, err := exec.LookPath("aws"); err != nil {
			t.die("the AWS CLI is not installed")
		}
	}
	subnet := twinEnv("TWIN_SUBNET_ID", "subnet-dryrun")
	sg := twinEnv("TWIN_SECURITY_GROUP_ID", "sg-dryrun")
	profile := twinEnv("TWIN_INSTANCE_PROFILE", "twin-ssm")
	if installer == "" && t.dry {
		installer = "https://example.invalid/dl-agent.exe"
	}
	if installer == "" {
		t.die("--installer-url (or TWIN_INSTALLER_URL) is required")
	}
	if !strings.HasPrefix(installer, "https://") {
		t.die("the installer url must be https")
	}
	itype := twinEnv("TWIN_INSTANCE_TYPE", "t3.large")
	edition := twinEnv("TWIN_SQL_EDITION", "2014")
	ttl := 120
	fmt.Sscanf(twinEnv("TWIN_TTL_MIN", "120"), "%d", &ttl)
	ud := filepath.Join(t.work, "userdata.txt")
	os.WriteFile(ud, []byte(fmt.Sprintf("<powershell>shutdown /s /t %d</powershell>\n", ttl*60)), 0o600)

	ami := t.must(ctx, "ssm", "get-parameter", "--name", twinEnv("TWIN_AMI_PARAM", "/aws/service/ami-windows-latest/Windows_Server-2016-English-Full-Base"), "--query", "Parameter.Value")
	t.log("launching %s (%s)", itype, t.runID)
	t.instanceID = t.must(ctx, "ec2", "run-instances", "--image-id", ami, "--instance-type", itype,
		"--subnet-id", subnet, "--security-group-ids", sg, "--iam-instance-profile", "Name="+profile, "--count", "1",
		"--instance-initiated-shutdown-behavior", "terminate", "--metadata-options", "HttpTokens=required",
		"--block-device-mappings", "DeviceName=/dev/sda1,Ebs={VolumeSize=60,VolumeType=gp3,DeleteOnTermination=true}",
		"--user-data", "file://"+ud,
		"--tag-specifications", fmt.Sprintf("ResourceType=instance,Tags=[{Key=Name,Value=%s},{Key=twin-run,Value=%s},{Key=purpose,Value=dl-agent-twin}]", t.runID, t.runID),
		"--query", "Instances[0].InstanceId")
	if t.instanceID == "" {
		t.die("run-instances returned no instance id")
	}
	t.must(ctx, "ec2", "wait", "instance-status-ok", "--instance-ids", t.instanceID)
	filter := "Key=InstanceIds,Values=" + t.instanceID
	if t.dry {
		t.must(ctx, "ssm", "describe-instance-information", "--filters", filter)
	} else {
		online := false
		for i := 0; i < 30 && !online; i++ {
			ping := t.must(ctx, "ssm", "describe-instance-information", "--filters", filter, "--query", "InstanceInformationList[0].PingStatus")
			if ping == "Online" {
				online = true
				break
			}
			select {
			case <-ctx.Done():
			case <-time.After(twinPoll):
			}
		}
		if !online {
			t.die("the instance never registered with SSM")
		}
	}
	var hubArgs []string
	if hub, code := os.Getenv("TWIN_HUB"), os.Getenv("DL_AGENT_ENROLL_CODE"); hub != "" && code != "" {
		t.paramName = "/twin/" + t.runID + "/enroll-code"
		t.must(ctx, "ssm", "put-parameter", "--name", t.paramName, "--type", "SecureString", "--value", code)
		hubArgs = []string{"-hub", hub, "-code-param", t.paramName}
	}
	ok := true
	t.pushGuest(ctx)
	ok = t.send(ctx, "sql", "-sql-edition", edition) && ok
	if ok {
		a := []string{"-installer-url", installer}
		if b := os.Getenv("TWIN_BASE_INSTALLER_URL"); b != "" {
			a = append(a, "-base-installer-url", b)
		}
		ok = t.send(ctx, "install", append(a, hubArgs...)...)
	}
	if ok {
		ok = t.send(ctx, "upgrade", append([]string{"-installer-url", installer}, hubArgs...)...)
	}
	if ok {
		ok = t.send(ctx, "selftest")
	}
	// Uninstall runs even after a failure: it shows whether a broken install can still be removed.
	if !t.send(ctx, "uninstall") {
		ok = false
	}
	res := fmt.Sprintf("{\"run\":%q,\"instance\":%q,\"sql_edition\":%q,\"ok\":%t,\"phases\":[%s]}\n",
		t.runID, t.instanceID, edition, ok, strings.Join(t.results, ","))
	if err := os.WriteFile(out, []byte(res), 0o644); err != nil {
		t.die("write %s: %v", out, err)
	}
	t.log("results in %s", out)
	if !ok {
		return 1
	}
	return 0
}
