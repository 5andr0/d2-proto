//! Battle.net (BNCS), realm (MCP) and file transfer (BNFTP) protocols of classic
//! Diablo II, Battle.net UDP datagrams (decode only), and a blocking realm session that drives them.
//!
//! Every message has a layout spec (spec/bncs, spec/mcp, spec/bnftp), a generated reader and
//! writer (`crate::layout`) and a typed codec here; the tests check both against the same bytes.
//! Each module names its sources.
//!
//! Features (both on by default): `client` builds the client-to-server `encode` and the server-to-client
//! `decode` of the generated layouts and the client's realm session (`session`, `realm`); `server` builds
//! the other two. The typed codecs of `bncs_client`, `bncs_server`, `mcp_client`, `mcp_server` and `bnftp`
//! implement `wire::Body`, which joins both halves, so they build with either feature or none; `auth`,
//! `frame`, `hash`, `statstring` and `udp` have no direction.

pub mod auth;
pub mod bncs_client;
pub mod bncs_server;
pub mod bnftp;
pub mod frame;
pub mod hash;
pub mod layout;
pub mod mcp_client;
pub mod mcp_server;
#[cfg(feature = "client")]
pub mod realm;
#[cfg(feature = "client")]
pub mod session;
pub mod statstring;
pub mod udp;
pub mod wire;
