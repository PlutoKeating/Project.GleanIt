#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! `gleanit-fabric` — 设备间的端到端加密直连平面（WebRTC 数据通道、公共 STUN、经 `gleanit-api` 会合）、
//! 密文 Packfile 同步器、两态围栏动态 `Router` 租约协调器与跨机异构 `RemoteWorkerPool`。

pub mod account;
pub mod control_plane;
pub mod endpoint;
pub mod group_peer;
pub mod ingress_peer;
pub mod jellit;
pub mod lan;
pub mod lease_router;
pub mod metadata;
pub mod net;
pub mod notify;
pub mod peer_keys;
pub mod product_connections;
pub mod registry_witness;
pub mod sayit;
pub mod sync_actor;
pub mod transport;
pub mod worker_pool;

pub use control_plane::ControlPlaneConfig;
pub use endpoint::{
    FABRIC_ALPN, FabricNode, FabricNodeConfig, FabricRpcHandler, FabricRpcRequest,
    FabricRpcResponse, LeaseWitnessRecord, PeerPathKind, PeerStatusSnapshot, ReflexiveSnapshot,
};
pub use lease_router::{
    FencedDeliveryOutcome, FencedLeaseCoordinator, LeaseCoordinatorConfig, LeaseNetworkOutcome,
    LeaseNetworkReport, LeaseWitnessBackend, MonotonicClock, OutboxReconcileItem,
    OutboxReconcileOutcome, OutboxReconcilePlan, RouterLeaseState, SimulatedMonotonicClock,
    StdMonotonicClock,
};
pub use net::{EndpointAddr, EndpointId};
pub use sync_actor::{PeerSyncOutcome, PeerSyncPlan, SpineSyncActor, SpineSyncBackend, SyncReport};
pub use worker_pool::{
    NodeCapabilityAnnouncement, NodeCapabilitySpec, RemoteWorkerPool, RemoteWorkerTaskResult,
    RemoteWorkerTaskSpec, enforce_remote_worker_lease_fence, execute_remote_worker_task_locally,
};
