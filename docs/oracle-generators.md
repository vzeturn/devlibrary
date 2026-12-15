# Removed oracle and vector generators (RT-3588)

The generators below were deleted from crates/; their outputs are committed golden fixtures that the Rust tests read.
Recover a generator with `git show d23a8ff:<path>` (base commit d23a8ff, before RT-3588).

crates/dl-decimal/testdata/gen_vectors.py, crates/dl-qr/tests/gen_vectors.py, crates/dl-qr/tests/decode_check.py,
crates/dl-agent-rt/testdata/gen_frames.py, crates/dl-jwt/testdata/gen_vectors.py, crates/dl-uuid/testdata/gen_vectors.py,
crates/dl-tds/testdata/gen_codepages.py, crates/dl-otp/testdata/cross_check.py, crates/dl-time/testdata/gen_vectors.py,
crates/dl-json/testdata/float_vectors.js, crates/dl-tls/testdata/gen.sh, crates/dl-agent-backup/tests/fixtures/make-credentials.ts,
crates/dl-zip/testdata/gen_dotnet_zips.cs, crates/dl-signalr/testdata/hub/{Program.cs,Hub.csproj}.

Moved, not deleted: scripts/pda-sync/*.sh (was crates/dl-agent-pda-sync/scripts), tools/oracle-flexgrid,
deploy/migrate/Migrate-Iis.ps1 (embedded by dl-agent via include_bytes; porting to Rust is open).
