//! Which instance takes the sync traffic (RT-2352 S8, ADR 0015 D4).
//!
//! A tenant whose `edge_authority` is `site` has the store instance as its only writer:
//! capture ingest and the command channel must go there, not to the cloud. No cloud route
//! tells the agent the authority, so it is local configuration: `Agent:EdgeAuthority` and
//! `Agent:EdgeSiteUrl`.
//!
//! Tenant data goes to the sync target (`AgentServices::sync_http` / `sync_tokens`): batch and
//! blob ingest, the session socket, heartbeat, commands, the `sync.verify` manifest, staff sync
//! and the PIN key, the `legacy.export` upload, site events, the print relay (queue report and
//! hub) and the cloud-link watch.
//!
//! Deliberately left on the cloud, because they are about the agent and not the tenant's data:
//! - enrolment and code redeem (`hosting/enroll.rs`, `transport/enrollment.rs`): the cloud
//!   issues the agent's identity;
//! - bootstrap (`bootstrap/workflow.rs`): part of enrolment, run before the store may exist;
//! - setup tool-run events (`reporting/tool_run.rs`): setup telemetry, also run before the
//!   store may exist. Events it cannot flush stay in the on-disk queue, which the running
//!   service later sends to its sync target.
//!
//! A token rejection by the store never marks the cloud enrolment `reenroll_required`
//! (`TokenProvider::for_store_instance`).

use crate::config::AgentOptions;

/// The only `Agent:EdgeAuthority` value that moves the target; anything else is the cloud.
pub const SITE: &str = "site";

/// The store instance's base URL when the authority is `site`, `None` for the cloud.
///
/// # Errors
///
/// The authority is `site` and the URL is missing or unusable. The agent must not fall back
/// to the cloud then: that would be a second writer. Plain http is accepted on loopback
/// only, because the agent token travels to this address.
pub fn store_url(options: &AgentOptions) -> Result<Option<&str>, String> {
    let site = options
        .edge_authority
        .as_deref()
        .is_some_and(|a| a.trim().eq_ignore_ascii_case(SITE));
    if !site {
        return Ok(None);
    }
    let url = options
        .edge_site_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .ok_or("Agent:EdgeAuthority is site but Agent:EdgeSiteUrl is not set.")?;
    let parsed = dl_http::Url::parse(url)
        .map_err(|e| format!("Agent:EdgeSiteUrl is not a valid URL: {e}"))?;
    let loopback = matches!(parsed.host(), "127.0.0.1" | "localhost" | "::1");
    if parsed.scheme().as_str() != "https" && !loopback {
        return Err("Agent:EdgeSiteUrl must use https (http only on loopback).".to_owned());
    }
    Ok(Some(url))
}
