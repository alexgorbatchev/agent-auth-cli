//! Long-running web dashboard that shows provider sign-in status and runs sign-ins and sign-outs
//! through the same session workers and runtime directory as the CLI, plus the hub that shows
//! every machine's dashboard on one page.

pub mod api;
pub(crate) mod config;
pub mod http;
pub mod hub;
pub mod link;
pub mod machines;
pub mod probe;
pub mod runtime;
pub mod server;
pub mod state;
pub mod sync;
pub mod wire;

pub use hub::{BoundHub, HubOptions};
pub use link::HubLink;
pub use runtime::{AuthMode, DashboardStateFile};
pub use server::{BoundDashboard, ServeOptions};
pub use state::{Dashboard, DashboardSettings};
pub(crate) mod lease;
mod tokens;
