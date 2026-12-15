package main

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"
)

const fakeAws = "#!/usr/bin/env bash\n" +
	"echo \"$*\" >>\"$FAKE_AWS_LOG\"\n" +
	"case \" $* \" in\n" +
	"  *\" run-instances \"*) echo \"$FAKE_AWS_ID\" ;;\n" +
	"  *\" get-parameter \"*) echo ami-0fake ;;\n" +
	"  *\" describe-instance-information \"*) echo Online ;;\n" +
	"  *\" get-command-invocation \"*) echo Success ;;\n" +
	"  *\" send-command \"*) [ -z \"$FAKE_AWS_FAIL\" ] || exit 1; [ -z \"$FAKE_AWS_SLEEP\" ] || sleep 5; echo cmd-1 ;;\n" +
	"esac\nexit 0\n"

func twinEnvSetup(t *testing.T, id string) (log string, errOut *bytes.Buffer) {
	t.Helper()
	dir := t.TempDir()
	bin := filepath.Join(dir, "bin")
	os.MkdirAll(bin, 0o755)
	if err := os.WriteFile(filepath.Join(bin, "aws"), []byte(fakeAws), 0o755); err != nil {
		t.Fatal(err)
	}
	guest := filepath.Join(dir, "guest.exe")
	os.WriteFile(guest, []byte("MZ"), 0o644)
	log = filepath.Join(dir, "aws.log")
	t.Setenv("PATH", bin+":"+os.Getenv("PATH"))
	t.Setenv("FAKE_AWS_LOG", log)
	t.Setenv("FAKE_AWS_ID", id)
	t.Setenv("TWIN_GUEST_EXE", guest)
	t.Setenv("AWS_ACCESS_KEY_ID", "AKIAFAKE")
	t.Setenv("AWS_SECRET_ACCESS_KEY", "fakesecret")
	t.Setenv("TWIN_SUBNET_ID", "subnet-1")
	t.Setenv("TWIN_SECURITY_GROUP_ID", "sg-1")
	t.Setenv("TWIN_INSTANCE_PROFILE", "p")
	errOut = &bytes.Buffer{}
	old := twinStderr
	twinStderr = errOut
	t.Cleanup(func() { twinStderr = old })
	return log, errOut
}

func TestTwinDryRunNeverCallsAws(t *testing.T) {
	log, errOut := twinEnvSetup(t, "i-0fake0")
	t.Setenv("TWIN_HUB", "https://hub.example.invalid")
	t.Setenv("DL_AGENT_ENROLL_CODE", "s3cr3t-code")
	out := filepath.Join(t.TempDir(), "r.json")
	if rc := runTwin([]string{"--dry-run", "--out", out}); rc != 0 {
		t.Fatalf("rc %d: %s", rc, errOut)
	}
	if _, err := os.Stat(log); err == nil {
		t.Fatal("dry-run executed aws")
	}
	s := errOut.String()
	for _, want := range []string{"+ aws ec2 run-instances", "+ aws ec2 terminate-instances"} {
		if !strings.Contains(s, want) {
			t.Errorf("missing %q in %s", want, s)
		}
	}
	if strings.Contains(s, "s3cr3t-code") {
		t.Error("enrolment code printed")
	}
	if !strings.Contains(s, "--value ***") {
		t.Error("secret value not masked")
	}
	b, _ := os.ReadFile(out)
	if !strings.Contains(string(b), "\"ok\":true") || !strings.Contains(string(b), "\"phase\":\"uninstall\"") {
		t.Errorf("results: %s", b)
	}
}

func TestTwinFailureStillTerminates(t *testing.T) {
	log, errOut := twinEnvSetup(t, "i-0fake1")
	t.Setenv("FAKE_AWS_FAIL", "1")
	rc := runTwin([]string{"--installer-url", "https://example.invalid/a.exe", "--out", filepath.Join(t.TempDir(), "f.json")})
	if rc == 0 {
		t.Fatal("failing run exited 0")
	}
	b, _ := os.ReadFile(log)
	if !strings.Contains(string(b), "terminate-instances --instance-ids i-0fake1") {
		t.Errorf("no terminate: %s", b)
	}
	if strings.Contains(string(b)+errOut.String(), "fakesecret") || strings.Contains(string(b)+errOut.String(), "AKIAFAKE") {
		t.Error("credentials printed or passed as args")
	}
}

func TestTwinTermStillTerminates(t *testing.T) {
	log, _ := twinEnvSetup(t, "i-0fake2")
	t.Setenv("FAKE_AWS_SLEEP", "1")
	go func() {
		time.Sleep(1500 * time.Millisecond)
		syscall.Kill(os.Getpid(), syscall.SIGTERM)
	}()
	rc := runTwin([]string{"--installer-url", "https://example.invalid/a.exe", "--out", filepath.Join(t.TempDir(), "t.json")})
	if rc != 143 {
		t.Errorf("rc %d, want 143", rc)
	}
	b, _ := os.ReadFile(log)
	if !strings.Contains(string(b), "terminate-instances --instance-ids i-0fake2") {
		t.Errorf("no terminate: %s", b)
	}
}

func TestTwinRejectsNonHTTPS(t *testing.T) {
	_, errOut := twinEnvSetup(t, "i-0fake3")
	if rc := runTwin([]string{"--installer-url", "http://x/a.exe"}); rc == 0 || !strings.Contains(errOut.String(), "https") {
		t.Errorf("rc %d: %s", rc, errOut)
	}
}
