//! Infrastructure adapters. POSIX targets require the Rust workspace-supervisor executable; the local and SSH
//! adapters execute trusted code on their hosts and do not provide a sandbox.
#[cfg(feature = "agent37")]
pub mod agent37;
#[cfg(any(feature = "agent37", feature = "fly", feature = "ec2"))]
mod bounded_http;
mod cloud_machines;
#[cfg(feature = "container")]
mod container;
mod creation;
#[cfg(feature = "ec2")]
pub mod ec2;
#[cfg(any(feature = "boat", feature = "ec2"))]
mod exports;
#[cfg(feature = "fly")]
pub mod fly;
mod i_command_runner;
mod local;
mod managed;
#[cfg(any(feature = "boat", feature = "ec2"))]
mod named_size;
mod native_command;
#[cfg(any(feature = "boat", feature = "agent37"))]
mod openssh;
#[cfg(feature = "boat")]
mod sandbox;
#[cfg(feature = "space")]
mod space;
mod ssh;
mod supervisor_deployment;
mod system_command_runner;
#[cfg(any(feature = "boat", feature = "fly", feature = "ec2"))]
mod waking;
pub use cloud_machines::{CloudMachines, CloudMachinesBuilder};
#[cfg(feature = "container")]
pub use container::{ContainerAttachOptions, ContainerConfig, ContainerProvider};
pub use creation::{find_or_create, CreationFailure, CreationOrigin};
pub use i_command_runner::ICommandRunner;
pub use local::{LocalAttachOptions, LocalConfig, LocalProvider};
#[cfg(all(feature = "portability", unix))]
pub(crate) use managed::quote;
#[cfg(any(feature = "boat", feature = "ec2"))]
pub use named_size::NamedSize;
pub use native_command::NativeCommand;
#[cfg(feature = "boat")]
pub use sandbox::{SandboxAttachOptions, SandboxCreateOptions, SandboxProvider};
#[cfg(feature = "space")]
pub use space::{SpaceAttachOptions, SpaceConfig, SpaceProvider};
pub use ssh::{SshAttachOptions, SshConfig, SshProvider};
pub use supervisor_deployment::{SupervisorArtifact, SupervisorDeployment, TargetPlatform};
pub use system_command_runner::SystemCommandRunner;

/// Boat VMs a caller makes, admits, resumes and stops itself.
#[cfg(feature = "boat")]
pub use sandbox::machines as boat_machines;
/// Managed Boat workspaces and their creation options.
#[cfg(feature = "boat")]
pub use sandbox::{
    SandboxAttachOptions as BoatAttachOptions, SandboxCreateOptions as BoatCreateOptions,
    SandboxProvider as BoatProvider,
};
