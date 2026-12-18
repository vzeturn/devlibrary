//! Pure agent-hub decisions, byte-identical ports of `services/agent-hub/src/domain/{lanes,version}.ts`.
//!
//! JS number semantics are kept on purpose (f64 everywhere, `parseInt` quirks, UTF-16 string order),
//! because the differential test in the Worker compares against the original TS.

mod abi;
mod benchdata;
mod call;
mod demo_bench;
mod deploy_page;
mod der;
pub mod edge;
mod health;
mod host_io;
mod install_route;
pub mod js;
mod json;
pub mod lanes;
mod products_route;
mod rt_mcp;
mod rt_route;
mod rt_verbs;
pub mod scripts;
mod site;
mod strict_json;
pub mod version;
