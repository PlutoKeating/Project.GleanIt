#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! `gleanit-fabric` — 设备间的端到端加密直连平面（WebRTC 数据通道、公共 STUN、经 `gleanit-api` 会合）与密文历史的合入。

pub mod account;
pub mod control_plane;
pub mod endpoint;
pub mod ingest;
pub mod jellit;
pub mod lan;
pub mod metadata;
pub mod net;
pub mod pace;
pub mod peer_keys;
pub mod product_client;
pub mod product_connections;
pub mod registry_witness;
pub mod sayit;
pub mod transport;

pub use control_plane::ControlPlaneConfig;
pub use endpoint::{
    FABRIC_ALPN, FabricNode, FabricNodeConfig, FabricRpcHandler, FabricRpcRequest,
    FabricRpcResponse, PeerPathKind, PeerStatusSnapshot, ReflexiveSnapshot,
};
pub use ingest::ingest_packfiles_and_rehydrate;
pub use net::{EndpointAddr, EndpointId};
