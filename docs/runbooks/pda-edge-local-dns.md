# PDA edge: local DNS record for `<site>.lan.azolo.vn` (RT-2352)

Audience: whoever installs the store server. Design: `docs/decisions/0015-lan-first-pda-order-on-site.md`
(D3). PDAs reach the store server by name. With the internet down, a public DNS answer is not
reachable, so the site's own DNS server must answer the name.

## 1. Add the record

Give the store server a fixed LAN IP (DHCP reservation), then add one A record
`<site>.lan.azolo.vn -> <LAN IP>` on the DNS server that DHCP hands to the PDAs:

- Router with static DNS (often "Static DNS", "DNS host mapping" or "Local DNS"): add it there.
- Active Directory DNS: create a forward zone named `<site>.lan.azolo.vn` with one A record at the
  zone apex. A zone for the whole of `lan.azolo.vn` would hide the other names under it.
- dnsmasq: `address=/<site>.lan.azolo.vn/<LAN IP>`.

## 2. Router blocks answers that point at a private IP

Symptom: `nslookup <site>.lan.azolo.vn <router IP>` returns no address (or `0.0.0.0`), while
`nslookup <site>.lan.azolo.vn 1.1.1.1` returns the private IP. This is DNS rebinding protection.
In order of preference:

1. Add the static record on the router (section 1). A local record is not filtered.
2. Allow the domain in the rebinding protection (dnsmasq: `rebind-domain-ok=/lan.azolo.vn/`;
   consumer routers: "DNS rebind protection" exception list).
3. Fallback, internal DNS: run a DNS server on the LAN (AD DNS, or the DNS role of a Windows server)
   with the record from section 1 and a forwarder for everything else, and set DHCP option 6 to it.
4. Fallback, DHCP: if the router cannot hold records or exceptions but lets you set DHCP option 6,
   hand out the internal DNS server of item 3. If the router cannot even do that, turn its DHCP off
   and run DHCP on the same server as the DNS. Do not add a public DNS as secondary: devices would
   use it and fail without internet.

If none is possible the site stays "online-only LAN": do not sell it as working offline.

## 3. Turn the probe on

In the hub's remote config for the store agent:

```json
{"modules": {"pda_edge": {"enabled": true, "site": "<site>", "lan_ip": "<LAN IP>"}}}
```

Add `"resolver": "<IPv4>"` only if the PDAs use a DNS server other than the one the store server was
given (for example when the server has hand-typed DNS settings).

The agent reports within a minute of the config arriving, then every 5 minutes:

| Code | What to do |
| --- | --- |
| `EDGE_LOCAL_DNS_OK` | nothing |
| `EDGE_LOCAL_DNS_MISSING` | read the reason in the message: no record, wrong address, timeout, or the host only uses a public DNS server; apply section 1 or 2 |
| `EDGE_CONFIG_INVALID` | fix the named key (`site` is one DNS label, `lan_ip` and `resolver` are IPv4) |

## 4. Prove it works offline

1. `nslookup <site>.lan.azolo.vn <router or internal DNS IP>` returns the LAN IP.
2. Unplug the WAN cable, wait for the DNS cache to expire (or restart the router), repeat step 1 from
   a PDA's network.

Step 2 matters: a router that only forwards to the internet also passes step 1 and the probe while the
WAN is up.
