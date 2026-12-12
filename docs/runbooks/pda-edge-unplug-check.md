# PDA Order on site: other-VLAN and internet-unplugged check (RT-2352, ADR 0015 slices 5 and 12)

Run on the canary site with the hotel's IT contact present. Nothing here changes data outside a test check.

## Preconditions
- `dl-agent pda-edge status` shows both services running and `artifactSha256` equal to `curl -s https://<demo>/health/version`.
- Local DNS: `nslookup <site>.lan.azolo.vn <router>` returns the LAN IP (hub shows `EDGE_LOCAL_DNS_OK`; otherwise follow pda-edge-local-dns.md).
- `parity-oracle snapshot` of SMILE taken (before).

## 1. Other VLAN, valid certificate
1. From a machine on a different VLAN: `curl -sS https://<site>.lan.azolo.vn/health/version` (no -k). Expect exit 0 and the cloud's `artifactSha256`.
2. `openssl s_client -connect <ip>:443 -servername <site>.lan.azolo.vn -verify_return_error` ends with `Verify return code: 0 (ok)`.
3. Failure: `EDGE_LOCAL_DNS_MISSING` -> pda-edge-local-dns.md; timeout -> inter-VLAN firewall must allow TCP 443 to the host.

## 2. Internet unplugged
1. Pull the WAN cable (or block all outbound on the router). Confirm `curl -m 5 https://example.com` fails.
2. On a PDA on the other VLAN open `https://<site>.lan.azolo.vn`, log in by PIN, open a check, post, send to kitchen, print the ticket, pay, close.
3. `parity-oracle snapshot` (after): SMILE shows the bill.
4. Reconnect WAN. Within 5 minutes the cloud replica catches up; `parity-oracle diff site cloud --rules oracle-ignore.toml` exits 0.

## 3. Record
Attach both snapshots, the diff exit code and the hub `EDGE_*` status to the RT request. Any non-zero step: stop and keep the kill switch (flip `edge_authority` back to cloud) ready.
