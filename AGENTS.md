# devlibrary: rules for sessions

- dl-agent releases target windows-x86_64 + windows7-x86_64 (owner 2026-12-08 RT-2454; `scripts/release/lib.sh` default `REL_TARGETS`).

## Gotchas

- RT-2017: a pda-sync bootstrap step's exists check must mirror its script in every database it touches, else the step never reads as done (see `bootstrap/narrow_check.rs`).
