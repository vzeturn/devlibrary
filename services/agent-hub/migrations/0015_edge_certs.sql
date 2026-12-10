-- RT-2352 S5 (ADR 0015 D3): the LAN name and certificate of a site's on-site PDA Order.
-- One row per agent: what the agent reported (LAN IP, CSR) and what the hub did for it.
-- Holds public material only; the private key never leaves the agent's host.
CREATE TABLE edge_certs (
  agent_id         TEXT PRIMARY KEY,
  name             TEXT NOT NULL UNIQUE,
  lan_ip           TEXT NOT NULL,
  -- base64 DER of the accepted CSR and of its public key
  csr              TEXT NOT NULL,
  spki             TEXT NOT NULL,
  -- the address the A record was last set to
  dns_ip           TEXT,
  cert_pem         TEXT,
  cert_spki        TEXT,
  not_after        INTEGER,
  -- expiry of the certificate the agent says it serves
  agent_not_after  INTEGER,
  command_id       TEXT,
  last_error       TEXT,
  next_attempt_at  INTEGER NOT NULL DEFAULT 0,
  updated_at       INTEGER NOT NULL
);
