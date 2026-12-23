//! Ports implemented by infrastructure and injected into application services.
mod backend_capabilities;
mod i_access_key;
mod i_aws_credentials;
mod i_backend;
mod i_connection;
mod i_machine_cloud;
mod i_machines;
mod i_provider;
#[cfg(feature = "portability")]
mod i_recovery_repository;
mod i_retired_keys;
#[cfg(feature = "portability")]
mod i_workflow_lease;
#[cfg(feature = "portability")]
mod i_workflow_repository;
mod i_workspace_repository;

pub use backend_capabilities::{
    Connections, Deletion, Lifecycle, ManagedRuns, Ports, PrivateState, Terminals,
};
#[cfg(feature = "portability")]
pub use backend_capabilities::{FileBrowsing, TreeTransfers};
pub use i_access_key::{AccessKey, IAccessKey};
pub use i_aws_credentials::{AwsCredentials, IAwsCredentials};
pub(crate) use i_backend::require;
pub use i_backend::IBackend;
pub use i_connection::{
    ConnectionInput, ConnectionOutput, ConnectionStream, FileChannel, IConnection,
    IConnectionProcess, ProcessEnd, ProcessExit, RunOutput, SocketForward, MAX_RUN_OUTPUT,
    MAX_SOCKET_PATH, MAX_STDERR,
};
pub use i_machine_cloud::{IMachineCloud, Seen};
pub use i_machines::{ICreationSite, IMachines, Submitted};
pub use i_provider::IProvider;
#[cfg(feature = "portability")]
pub use i_recovery_repository::IRecoveryRepository;
pub use i_retired_keys::IRetiredKeys;
#[cfg(feature = "portability")]
pub use i_workflow_lease::IWorkflowLease;
#[cfg(feature = "portability")]
pub use i_workflow_repository::IWorkflowRepository;
pub use i_workspace_repository::IWorkspaceRepository;
