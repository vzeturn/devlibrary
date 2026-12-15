# Cross-build image for dl-agent release binaries (Linux host -> Windows/Linux targets).
# The RUN steps repeat xbuildSetup in tools/dlops/xbuildsetup.go (a test keeps them equal); the
# one-shot Fly build machine gets the same steps injected into machine-build.sh.
FROM rust:1-bookworm
RUN export DEBIAN_FRONTEND=noninteractive \
 && apt-get update -q \
 && apt-get install -y -q --no-install-recommends mingw-w64 wine64 \
 && rm -rf /var/lib/apt/lists/*
RUN rustup toolchain install stable --profile minimal --target x86_64-pc-windows-gnu,i686-pc-windows-gnu,wasm32-unknown-unknown --component rustfmt,clippy
RUN rustup toolchain install nightly --profile minimal --component rust-src
ENV CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    CARGO_TARGET_I686_PC_WINDOWS_GNU_LINKER=i686-w64-mingw32-gcc \
    CARGO_TARGET_X86_64_WIN7_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    CARGO_TARGET_I686_WIN7_WINDOWS_GNU_LINKER=i686-w64-mingw32-gcc
WORKDIR /src
