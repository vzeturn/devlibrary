-- RT-2172: agents RT adopted (installed by hand, tenant not 'rt-'). RT may drive only 'rt-' tenants and these.
CREATE TABLE rt_adopted_agents (
  agent_id   TEXT PRIMARY KEY REFERENCES agents(id),
  adopted_by TEXT NOT NULL,
  adopted_at INTEGER NOT NULL
);
