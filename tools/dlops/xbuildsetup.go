package main

import "strings"

// xbuildSetup installs the dl-agent cross-build toolchain on a Debian 12 host that already has
// rustup (RT-3613, replaces the removed setup script). The Dockerfile in scripts/xbuild repeats
// these steps as RUN lines (TestXbuildDockerfileMatchesSetup keeps them equal); the one-shot Fly
// build machine on plain rust:1-bookworm gets them as the xbuild_setup shell function that
// withXbuildSetup injects into machine-build.sh.
// Stable targets: x86_64/i686-pc-windows-gnu, x86_64-unknown-linux-gnu (the repo pins stable in
// rust-toolchain.toml). Win7 / Server 2008 R2 targets are tier 3: nightly + build-std.
var xbuildSetup = []string{
	"export DEBIAN_FRONTEND=noninteractive",
	"apt-get update -q",
	"apt-get install -y -q --no-install-recommends mingw-w64 wine64",
	"rm -rf /var/lib/apt/lists/*",
	"rustup toolchain install stable --profile minimal --target x86_64-pc-windows-gnu,i686-pc-windows-gnu,wasm32-unknown-unknown --component rustfmt,clippy",
	"rustup toolchain install nightly --profile minimal --component rust-src",
}

// withXbuildSetup inserts the xbuild_setup function after the script's first (shebang) line.
func withXbuildSetup(script []byte) []byte {
	s := string(script)
	head, rest, _ := strings.Cut(s, "\n")
	fn := "xbuild_setup() {\nset -e\n" + strings.Join(xbuildSetup, "\n") + "\n}\n"
	return []byte(head + "\n" + fn + rest)
}
