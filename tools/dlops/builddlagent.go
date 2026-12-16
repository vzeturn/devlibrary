// dlops build-dl-agent (RT-3590 slice 5, replaces the old bash script): cross-builds the dl-agent
// release binaries for the site targets in the xbuild image (or on this host with DL_XBUILD_NATIVE=1) and
// checks every one: release keys, system-DLL imports, no implicit TLS reads on Win7 x64, bundled SQLite,
// glibc linkage, wine smokes and the DL-LAUNCHER-EXE-MARK/1 placement of a --migration build (RT-3075).
//
//	dlops build-dl-agent [--migration] [--fault probation] <version> [out-dir] [targets...]
//
// Targets (release name -> rust triple): linux-x86_64, windows-x86_64, windows-x86, windows7-x86_64
// (nightly build-std, has-thread-local=false: RT-2454), windows7-x86. DL_AGENT_RELEASE_KEYS defaults to
// ~/.config/devlibrary-agent-hub/release.pub. --fault probation builds the rollback smoke binary
// (crates/dl-agent/PROTOCOL.md 6.6); DL_AGENT_FAULT from the environment is ignored.
package main

import (
	"bytes"
	"crypto/sha256"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
)

const (
	buildImage   = "dl-agent-xbuild:local"
	launcherMark = "DL-LAUNCHER-EXE-MARK/1"
	buildUsage   = "usage: build-dl-agent [--fault probation | --migration] <version> [out-dir] [targets...]"
)

type buildOpts struct {
	fault, version, out string
	migration           bool
	targets             []string
}

var (
	allBuildTargets       = []string{"linux-x86_64", "windows-x86_64", "windows-x86", "windows7-x86_64", "windows7-x86"}
	migrationBuildTargets = []string{"windows-x86_64", "windows7-x86_64"}
	buildVersionRe        = regexp.MustCompile("^([0-9]+)\\.[0-9]+\\.[0-9]+$")
)

func usageErr(format string, a ...any) error {
	fmt.Fprintf(os.Stderr, format+"\n", a...)
	return exitCode(2)
}

// parseBuildArgs mirrors the old script: --migration first, then --fault <kind>, then the positionals.
func parseBuildArgs(args []string) (buildOpts, error) {
	var o buildOpts
	if len(args) > 0 && args[0] == "--migration" {
		o.migration = true
		args = args[1:]
	}
	if len(args) > 0 && args[0] == "--fault" {
		k := ""
		if len(args) > 1 {
			k = args[1]
		}
		if k != "probation" {
			return o, usageErr("unknown fault '%s' (only: probation)", k)
		}
		o.fault = k
		if len(args) >= 2 {
			args = args[2:]
		}
		fmt.Fprintf(os.Stderr, "warning: FAULT BUILD (%s): never publish it to stable or to a customer site\n", o.fault)
	}
	if len(args) == 0 || args[0] == "" {
		fmt.Fprintln(os.Stderr, buildUsage)
		return o, exitCode(1)
	}
	o.version = args[0]
	if o.migration {
		if o.fault != "" {
			return o, usageErr("--migration cannot be a fault build")
		}
		m := buildVersionRe.FindStringSubmatch(o.version)
		if m == nil || m[1] == "0" || m[1] == "1" {
			return o, usageErr("--migration needs a version of 2.0.0 or newer, got %s", o.version)
		}
	}
	o.out = "dist/dl-agent/" + o.version
	if o.fault != "" {
		o.out += "-fault-" + o.fault
	}
	if len(args) >= 2 {
		if args[1] != "" {
			o.out = args[1]
		}
		o.targets = args[2:]
	}
	if len(o.targets) == 0 {
		o.targets = allBuildTargets
		if o.migration {
			o.targets = migrationBuildTargets
		}
	}
	if o.migration {
		for _, t := range o.targets {
			if !strings.HasPrefix(t, "windows") {
				return o, usageErr("--migration builds Windows targets only, not %s", t)
			}
		}
	}
	return o, nil
}

type buildTarget struct {
	name, triple, toolchain, rustflags string
	std                                []string
	exe                                string
	spec                               bool // custom target spec with has-thread-local off (RT-2454)
	feat                               []string
}

func lookupBuildTarget(t string) (buildTarget, error) {
	crt := "-C target-feature=+crt-static"
	bundled := []string{"--features", "dl-agent-bin/bundled-sqlite"}
	switch t {
	case "linux-x86_64":
		return buildTarget{name: t, triple: "x86_64-unknown-linux-gnu", toolchain: "+stable"}, nil
	case "windows-x86_64":
		return buildTarget{name: t, triple: "x86_64-pc-windows-gnu", toolchain: "+stable", exe: ".exe", rustflags: crt}, nil
	case "windows-x86":
		return buildTarget{name: t, triple: "i686-pc-windows-gnu", toolchain: "+stable", exe: ".exe", rustflags: crt}, nil
	case "windows7-x86_64":
		return buildTarget{name: t, triple: "x86_64-win7-windows-gnu", toolchain: "+nightly", exe: ".exe", rustflags: crt,
			std: []string{"-Zbuild-std=std,panic_abort", "-Zjson-target-spec"}, spec: true, feat: bundled}, nil
	case "windows7-x86":
		return buildTarget{name: t, triple: "i686-win7-windows-gnu", toolchain: "+nightly", exe: ".exe", rustflags: crt,
			std: []string{"-Zbuild-std=std,panic_abort"}, feat: bundled}, nil
	}
	return buildTarget{}, usageErr("unknown target %s", t)
}

var systemDLLs = map[string]bool{}

func init() {
	for _, d := range strings.Split("kernel32.dll advapi32.dll ws2_32.dll ntdll.dll userenv.dll secur32.dll crypt32.dll bcrypt.dll ncrypt.dll api-ms-win-core-synch-l1-2-0.dll msvcrt.dll shell32.dll ole32.dll oleaut32.dll user32.dll iphlpapi.dll netapi32.dll version.dll wtsapi32.dll winspool.drv", " ") {
		systemDLLs[d] = true
	}
}

// parseImportedDLLs reads the "DLL Name:" lines of objdump -p: lower case, sorted, unique.
func parseImportedDLLs(objdump string) []string {
	seen := map[string]bool{}
	for _, l := range strings.Split(objdump, "\n") {
		f := strings.Fields(l)
		if len(f) >= 3 && f[0] == "DLL" && f[1] == "Name:" {
			seen[strings.ToLower(f[2])] = true
		}
	}
	var out []string
	for d := range seen {
		out = append(out, d)
	}
	sort.Strings(out)
	return out
}

// checkImportedDLLs: only Windows system DLLs, and the Win7 builds must not need bcryptprimitives.dll.
func checkImportedDLLs(t string, dlls []string) error {
	for _, d := range dlls {
		switch {
		case systemDLLs[d]:
		case d == "bcryptprimitives.dll" && !strings.HasPrefix(t, "windows7-"):
		case d == "bcryptprimitives.dll":
			return fmt.Errorf("%s imports %s (Windows 8+)", t, d)
		default:
			return fmt.Errorf("%s imports non-system DLL %s", t, d)
		}
	}
	return nil
}

// checkLauncherMark (RT-3075): launcher hosts refuse any release carrying the mark as a payload, so
// the payload must not carry it and the launcher must.
func checkLauncherMark(t string, payload, launcher []byte) (int, int, error) {
	pm := bytes.Count(payload, []byte(launcherMark))
	lm := bytes.Count(launcher, []byte(launcherMark))
	if pm != 0 {
		return pm, lm, fmt.Errorf("%s payload carries the launcher mark (%d)", t, pm)
	}
	if lm < 1 {
		return pm, lm, fmt.Errorf("%s launcher lacks the launcher mark", t)
	}
	return pm, lm, nil
}

// buildBuilder holds one run's settings.
type buildBuilder struct {
	buildOpts
	root, keys string
	native     bool
	sqlPw      bool
}

type cmdSpec struct {
	name string
	args []string
	dir  string
	env  []string // appended to the process environment
}

// cargoCmd is the release build of one target: in the image the repo is mounted at /src and the
// launcher payload path is given relative to it. payload is relative to the root ("" for none).
func (b *buildBuilder) cargoCmd(ts buildTarget, tgt, payload string, cargoArgs ...string) cmdSpec {
	build := []string{ts.toolchain, "build", "-q", "--release", "--target", tgt}
	build = append(build, ts.std...)
	build = append(build, cargoArgs...)
	if b.native {
		env := []string{"DL_AGENT_VERSION=" + b.version, "DL_AGENT_RELEASE_KEYS=" + b.keys,
			"CARGO_TARGET_DIR=" + filepath.Join(b.root, "target/xbuild"), "RUSTFLAGS=" + ts.rustflags}
		if b.fault != "" {
			env = append(env, "DL_AGENT_FAULT="+b.fault)
		}
		if payload != "" {
			env = append(env, "DL_LAUNCHER_PAYLOAD="+filepath.Join(b.root, payload), "DL_LAUNCHER_PAYLOAD_VERSION="+b.version)
		}
		return cmdSpec{name: "cargo", args: build, dir: b.root, env: env}
	}
	a := []string{"run", "--rm", "-v", b.root + ":/src", "-e", "DL_AGENT_VERSION=" + b.version, "-e", "DL_AGENT_RELEASE_KEYS=" + b.keys,
		"-e", "MMEI_BUILD_DEFAULT_SQL_PASSWORD"}
	if b.fault != "" {
		a = append(a, "-e", "DL_AGENT_FAULT="+b.fault)
	}
	if payload != "" {
		a = append(a, "-e", "DL_LAUNCHER_PAYLOAD=/src/"+payload, "-e", "DL_LAUNCHER_PAYLOAD_VERSION="+b.version)
	}
	a = append(a, "-e", "CARGO_TARGET_DIR=/src/target/xbuild", "-e", "RUSTFLAGS="+ts.rustflags, buildImage, "cargo")
	return cmdSpec{name: "docker", args: append(a, build...)}
}

// onBinCmd runs a check on a built binary folder (hostDir); in the image the folder is mounted at /b.
func (b *buildBuilder) onBinCmd(hostDir string, argv ...string) cmdSpec {
	if b.native {
		return cmdSpec{name: argv[0], args: argv[1:], env: []string{"WINEDEBUG=-all"}}
	}
	a := []string{"run", "--rm", "-v", hostDir + ":/b", "-e", "WINEDEBUG=-all", buildImage}
	return cmdSpec{name: "docker", args: append(a, argv...)}
}

// binPath is the path of file in the folder as the check command sees it.
func (b *buildBuilder) binPath(hostDir, file string) string {
	if b.native {
		return filepath.Join(hostDir, file)
	}
	return "/b/" + file
}

func (c cmdSpec) cmd() *exec.Cmd {
	e := exec.Command(c.name, c.args...)
	e.Dir = c.dir
	env := os.Environ()
	if c.name == "cargo" {
		env = stripEnv(env, "DL_AGENT_FAULT") // only --fault sets it; the inherited value is ignored
	}
	if len(c.env) > 0 {
		env = append(env, c.env...)
	}
	e.Env = env
	return e
}

func stripEnv(env []string, key string) []string {
	var out []string
	for _, e := range env {
		if !strings.HasPrefix(e, key+"=") {
			out = append(out, e)
		}
	}
	return out
}

func (c cmdSpec) runLive() error {
	e := c.cmd()
	e.Stdout, e.Stderr = os.Stdout, os.Stderr
	return e.Run()
}

// capture runs the command and returns stdout (stderr goes to ours).
func (c cmdSpec) capture() (string, error) {
	e := c.cmd()
	var out bytes.Buffer
	e.Stdout, e.Stderr = &out, os.Stderr
	err := e.Run()
	return out.String(), err
}

// combined returns stdout+stderr and ignores the exit status (the old script's "|| true").
func (c cmdSpec) combined() string {
	out, _ := c.cmd().CombinedOutput()
	return string(out)
}

func cmdBuildDlAgent(args []string) error {
	o, err := parseBuildArgs(args)
	if err != nil {
		return err
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	b := &buildBuilder{buildOpts: o, root: root, native: os.Getenv("DL_XBUILD_NATIVE") != ""}
	if k, ok := os.LookupEnv("DL_AGENT_RELEASE_KEYS"); ok {
		b.keys = k
	} else if h, err := os.UserHomeDir(); err == nil {
		d, _ := os.ReadFile(filepath.Join(h, ".config/devlibrary-agent-hub/release.pub"))
		b.keys = strings.TrimRight(string(d), "\n")
	}
	if err := checkReleaseKeysEnv(b.keys); err != nil {
		return err
	}
	if os.Getenv("MMEI_BUILD_DEFAULT_SQL_PASSWORD") == "" {
		fmt.Fprintln(os.Stderr, "warning: MMEI_BUILD_DEFAULT_SQL_PASSWORD is unset; einvoice-enroll then needs --sql-password (or --sql-prompt)")
	}
	if b.native {
		for k, v := range map[string]string{"X86_64_PC_WINDOWS_GNU": "x86_64-w64-mingw32-gcc", "I686_PC_WINDOWS_GNU": "i686-w64-mingw32-gcc",
			"X86_64_WIN7_WINDOWS_GNU": "x86_64-w64-mingw32-gcc", "I686_WIN7_WINDOWS_GNU": "i686-w64-mingw32-gcc"} {
			os.Setenv("CARGO_TARGET_"+k+"_LINKER", v)
		}
	} else if exec.Command("docker", "image", "inspect", buildImage).Run() != nil {
		if out, err := exec.Command("docker", "build", "-q", "-t", buildImage, filepath.Join(root, "scripts/xbuild")).CombinedOutput(); err != nil {
			return fmt.Errorf("docker build %s: %w\n%s", buildImage, err, out)
		}
	}
	if err := os.MkdirAll(filepath.Join(root, o.out), 0o755); err != nil {
		return err
	}
	for _, t := range o.targets {
		ts, err := lookupBuildTarget(t)
		if err != nil {
			return err
		}
		sum, err := b.buildOne(ts)
		if err != nil {
			return err
		}
		fmt.Printf("%s %s\n", t, sum)
	}
	return nil
}

func (b *buildBuilder) fail(format string, a ...any) error { return fmt.Errorf(format, a...) }

func (b *buildBuilder) buildOne(ts buildTarget) (string, error) {
	t := ts.name
	tgt := ts.triple
	if ts.spec {
		// RT-2454: the built-in target reads std's thread locals through the PE implicit TLS slot, which
		// 2008 R2 RTM leaves NULL; the same spec with has-thread-local off makes std use TlsAlloc keys.
		sj := filepath.Join(b.root, "target/xbuild/spec", ts.triple+".json")
		if err := os.MkdirAll(filepath.Dir(sj), 0o755); err != nil {
			return "", err
		}
		rc := []string{"rustc", ts.toolchain, "-Z", "unstable-options", "--print", "target-spec-json", "--target", ts.triple}
		c := cmdSpec{name: rc[0], args: rc[1:]}
		if !b.native {
			c = cmdSpec{name: "docker", args: append([]string{"run", "--rm", buildImage}, rc...)}
		}
		in, err := c.capture()
		if err != nil {
			return "", fmt.Errorf("%s: target-spec-json: %w", t, err)
		}
		out := strings.ReplaceAll(in, "\"has-thread-local\": true", "\"has-thread-local\": false")
		if !strings.Contains(out, "\"has-thread-local\": false") {
			return "", b.fail("%s: cannot turn off has-thread-local in %s", t, sj)
		}
		if err := os.WriteFile(sj, []byte(out), 0o644); err != nil {
			return "", err
		}
		tgt = sj
		if !b.native {
			tgt = "/src/target/xbuild/spec/" + ts.triple + ".json"
		}
	}
	bin := append([]string{"-p", "dl-agent-bin", "--bin", "dl-agent"}, ts.feat...)
	if err := b.cargoCmd(ts, tgt, "", bin...).runLive(); err != nil {
		return "", fmt.Errorf("%s: cargo build: %w", t, err)
	}
	dir := filepath.Join(b.root, b.out, t)
	exe := filepath.Join(dir, "dl-agent"+ts.exe)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return "", err
	}
	if err := copyFile(filepath.Join(b.root, "target/xbuild", ts.triple, "release", "dl-agent"+ts.exe), exe); err != nil {
		return "", err
	}
	if err := checkReleaseKeysBin([]string{exe}); err != nil {
		return "", err
	}
	if err := b.checkImage(ts, dir); err != nil {
		return "", err
	}
	if ts.exe == "" {
		out := b.onBinCmd(dir, "readelf", "-l", b.binPath(dir, "dl-agent")).combined()
		if !strings.Contains(out, "program interpreter") {
			return "", b.fail("%s is statically linked; dl-tls needs the dynamic glibc", t)
		}
		got := b.onBinCmd(dir, b.binPath(dir, "dl-agent"), "--version").combined()
		if !strings.Contains(got, b.version) {
			return "", b.fail("smoke failed for %s: %s", t, strings.TrimSpace(got))
		}
		fmt.Printf("%s smoke: %s\n", t, strings.TrimSpace(got))
	}
	if t == "windows7-x86_64" {
		if err := b.wineSmoke(dir); err != nil {
			return "", err
		}
	}
	if b.migration {
		if err := b.addLauncher(ts, dir); err != nil {
			return "", err
		}
	}
	return fileSHA256(exe)
}

func (b *buildBuilder) wineSmoke(dir string) error {
	t := "windows7-x86_64"
	// wine 8 lacks bcryptprimitives.dll, so only the Win7 build can run under it.
	e := b.onBinCmd(dir, "/usr/lib/wine/wine64", b.binPath(dir, "dl-agent.exe"), "--version").cmd()
	var so bytes.Buffer
	e.Stdout = &so
	_ = e.Run()
	got := strings.TrimSpace(strings.ReplaceAll(so.String(), "\r", ""))
	if !strings.Contains(got, b.version) {
		return b.fail("wine smoke failed for %s: %s", t, got)
	}
	fmt.Printf("%s wine smoke: %s\n", t, got)
	// Threads + thread locals: run on an empty data dir starts the logger, then stops with 78 (not enrolled).
	script := "d=$(mktemp -d); /usr/lib/wine/wine64 \"$1\" run --data \"$d\" >/dev/null 2>&1; e=$?; [ -s \"$d/logs/agent.log\" ] && grep -q \"not enrolled\" \"$d/logs/agent.log\" && echo \"exit=$e log=ok\" || echo \"exit=$e log=missing\"; rm -rf \"$d\""
	got = strings.TrimSpace(b.onBinCmd(dir, "bash", "-c", script, "_", b.binPath(dir, "dl-agent.exe")).combined())
	if got != "exit=78 log=ok" {
		return b.fail("wine run smoke failed for %s: %s", t, got)
	}
	fmt.Printf("%s wine run smoke: %s\n", t, got)
	return nil
}

// checkImage: what every published binary (dir/dl-agent<exe>) must satisfy for the target.
func (b *buildBuilder) checkImage(ts buildTarget, dir string) error {
	t := ts.name
	exePath := filepath.Join(dir, "dl-agent"+ts.exe)
	inBin := b.binPath(dir, "dl-agent.exe")
	if ts.exe != "" {
		out, err := b.onBinCmd(dir, "x86_64-w64-mingw32-objdump", "-p", inBin).capture()
		if err != nil {
			return fmt.Errorf("%s objdump -p: %w", t, err)
		}
		dlls := parseImportedDLLs(out)
		if err := checkImportedDLLs(t, dlls); err != nil {
			return err
		}
		fmt.Printf("%s imports: %s \n", t, strings.Join(dlls, " "))
	}
	if len(ts.feat) > 0 {
		// RT-2467: SQLite is compiled in, so the exe must not carry the name of the OS library.
		d, err := os.ReadFile(exePath)
		if err != nil {
			return err
		}
		if bytes.Contains(d, []byte("winsqlite3")) {
			return b.fail("%s still refers to winsqlite3.dll", t)
		}
		fmt.Printf("%s SQLite: bundled (no winsqlite3 reference)\n", t)
	}
	if ts.spec {
		out, err := b.onBinCmd(dir, "x86_64-w64-mingw32-objdump", "-d", "--no-show-raw-insn", inBin).capture()
		if err != nil {
			return fmt.Errorf("%s objdump -d: %w", t, err)
		}
		n := 0 // grep -c: lines, not occurrences
		for _, l := range strings.Split(out, "\n") {
			if strings.Contains(l, "%gs:0x58") {
				n++
			}
		}
		if n != 0 {
			return b.fail("%s still has %d implicit TLS reads (gs:0x58)", t, n)
		}
		fmt.Printf("%s implicit TLS reads (gs:0x58): 0\n", t)
	}
	return nil
}

// addLauncher replaces the built payload with the 2.x launcher that carries it (ADR 0016).
func (b *buildBuilder) addLauncher(ts buildTarget, dir string) error {
	t := ts.name
	payloadRel := filepath.ToSlash(filepath.Join(b.out, t, "dl-agent-payload"+ts.exe))
	payload := filepath.Join(b.root, payloadRel)
	exe := filepath.Join(dir, "dl-agent"+ts.exe)
	if err := os.Rename(exe, payload); err != nil {
		return err
	}
	tgt := ts.triple
	if ts.spec {
		tgt = filepath.Join(b.root, "target/xbuild/spec", ts.triple+".json")
		if !b.native {
			tgt = "/src/target/xbuild/spec/" + ts.triple + ".json"
		}
	}
	if err := b.cargoCmd(ts, tgt, payloadRel, "-p", "dl-agent-launcher-bin", "--features", "embed-payload").runLive(); err != nil {
		return fmt.Errorf("%s: cargo build launcher: %w", t, err)
	}
	if err := copyFile(filepath.Join(b.root, "target/xbuild", ts.triple, "release", "dl-agent-launcher"+ts.exe), exe); err != nil {
		return err
	}
	if err := b.checkImage(ts, dir); err != nil {
		return err
	}
	pd, err := os.ReadFile(payload)
	if err != nil {
		return err
	}
	ld, err := os.ReadFile(exe)
	if err != nil {
		return err
	}
	pm, lm, err := checkLauncherMark(t, pd, ld)
	if err != nil {
		return err
	}
	fmt.Printf("%s launcher mark: payload=%d launcher=%d\n", t, pm, lm)
	if t != "windows7-x86_64" {
		return nil
	}
	// --version through the launcher unpacks the embedded payload and asks it: the answer and the stored copy prove the migration path.
	script := "d=$(mktemp -d); /usr/lib/wine/wine64 \"$1\" --version --data \"$d\" 2>/dev/null; if [ -s \"$d/versions/$2/payload.bin\" ]; then echo \" stored=ok\"; fi; rm -rf \"$d\""
	e := b.onBinCmd(dir, "bash", "-c", script, "_", b.binPath(dir, "dl-agent.exe"), b.version).cmd()
	var so bytes.Buffer
	e.Stdout = &so
	_ = e.Run()
	got := strings.Join(strings.Fields(strings.ReplaceAll(so.String(), "\r", " ")), " ")
	if !strings.Contains(got, b.version) || !strings.Contains(got[strings.Index(got, b.version):], "stored=ok") {
		return b.fail("launcher smoke failed for %s: %s", t, got)
	}
	fmt.Printf("%s launcher smoke: %s\n", t, got)
	return nil
}

func copyFile(src, dst string) error {
	d, err := os.ReadFile(src)
	if err != nil {
		return err
	}
	return os.WriteFile(dst, d, 0o755)
}

func fileSHA256(p string) (string, error) {
	d, err := os.ReadFile(p)
	if err != nil {
		return "", errors.New("sha256: " + err.Error())
	}
	return fmt.Sprintf("%x", sha256.Sum256(d)), nil
}
