package main

import (
	"errors"
	"reflect"
	"strings"
	"testing"
)

func TestParseBuildArgs(t *testing.T) {
	o, err := parseBuildArgs([]string{"1.4.5"})
	if err != nil || o.version != "1.4.5" || o.out != "dist/dl-agent/1.4.5" || len(o.targets) != 5 {
		t.Fatalf("default: %+v %v", o, err)
	}
	o, _ = parseBuildArgs([]string{"--migration", "2.0.5"})
	if !o.migration || !reflect.DeepEqual(o.targets, []string{"windows-x86_64", "windows7-x86_64"}) {
		t.Fatalf("migration: %+v", o)
	}
	o, _ = parseBuildArgs([]string{"--fault", "probation", "1.4.5"})
	if o.fault != "probation" || o.out != "dist/dl-agent/1.4.5-fault-probation" {
		t.Fatalf("fault: %+v", o)
	}
	o, _ = parseBuildArgs([]string{"1.4.5", "out/x", "windows-x86"})
	if o.out != "out/x" || !reflect.DeepEqual(o.targets, []string{"windows-x86"}) {
		t.Fatalf("explicit: %+v", o)
	}
	for _, bad := range [][]string{{"--fault", "x", "1.0.0"}, {"--migration", "1.9.9"}, {"--migration", "2.0.0", "o", "linux-x86_64"}, {"--migration", "--fault", "probation", "2.0.0"}} {
		_, err := parseBuildArgs(bad)
		var ec exitCode
		if !errors.As(err, &ec) || ec != 2 {
			t.Errorf("%v: want exit 2, got %v", bad, err)
		}
	}
	if _, err := parseBuildArgs(nil); err == nil {
		t.Error("missing version must fail")
	}
}

func TestBuildTargets(t *testing.T) {
	ts, _ := lookupBuildTarget("windows7-x86_64")
	if ts.triple != "x86_64-win7-windows-gnu" || !ts.spec || ts.toolchain != "+nightly" {
		t.Fatalf("%+v", ts)
	}
	if _, err := lookupBuildTarget("plan9"); err == nil {
		t.Error("unknown target must fail")
	}
}

func TestCargoCmd(t *testing.T) {
	ts, _ := lookupBuildTarget("windows7-x86_64")
	b := &buildBuilder{buildOpts: buildOpts{version: "2.0.5", fault: "probation"}, root: "/r", keys: "K"}
	c := b.cargoCmd(ts, "/src/spec.json", "out/p.exe", "-p", "dl-agent-bin")
	got := strings.Join(c.args, " ")
	for _, w := range []string{"-v /r:/src", "DL_AGENT_VERSION=2.0.5", "-e MMEI_BUILD_DEFAULT_SQL_PASSWORD", "DL_AGENT_FAULT=probation", "DL_LAUNCHER_PAYLOAD=/src/out/p.exe",
		"dl-agent-xbuild:local cargo +nightly build -q --release --target /src/spec.json -Zbuild-std=std,panic_abort -Zjson-target-spec -p dl-agent-bin"} {
		if !strings.Contains(got, w) {
			t.Errorf("missing %q in %s", w, got)
		}
	}
	b.native, b.fault = true, ""
	c = b.cargoCmd(ts, "t", "")
	if c.name != "cargo" || c.dir != "/r" || strings.Contains(strings.Join(c.env, " "), "DL_AGENT_FAULT") || !strings.Contains(strings.Join(c.env, " "), "CARGO_TARGET_DIR=/r/target/xbuild") {
		t.Errorf("native: %+v", c)
	}
}

func TestImportedDLLs(t *testing.T) {
	out := "\tDLL Name: KERNEL32.dll\n\tDLL Name: ntdll.dll\n\tDLL Name: KERNEL32.dll\n"
	d := parseImportedDLLs(out)
	if !reflect.DeepEqual(d, []string{"kernel32.dll", "ntdll.dll"}) || checkImportedDLLs("windows-x86_64", d) != nil {
		t.Fatalf("%v", d)
	}
	if checkImportedDLLs("windows-x86_64", []string{"libgcc_s_seh-1.dll"}) == nil {
		t.Error("non-system dll must fail")
	}
	if checkImportedDLLs("windows7-x86", []string{"bcryptprimitives.dll"}) == nil || checkImportedDLLs("windows-x86", []string{"bcryptprimitives.dll"}) != nil {
		t.Error("bcryptprimitives only fails on Win7")
	}
}

func TestLauncherMark(t *testing.T) {
	mk := []byte("xx" + launcherMark + "yy")
	plain := []byte("MZ payload")
	if pm, lm, err := checkLauncherMark("windows-x86_64", plain, mk); err != nil || pm != 0 || lm != 1 {
		t.Fatalf("good: %d %d %v", pm, lm, err)
	}
	if _, _, err := checkLauncherMark("windows-x86_64", mk, mk); err == nil || !strings.Contains(err.Error(), "payload carries the launcher mark") {
		t.Errorf("payload with mark must fail: %v", err)
	}
	if _, _, err := checkLauncherMark("windows-x86_64", plain, plain); err == nil || !strings.Contains(err.Error(), "launcher lacks") {
		t.Errorf("launcher without mark must fail: %v", err)
	}
}
