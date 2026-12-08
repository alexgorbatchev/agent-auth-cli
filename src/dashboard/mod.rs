//! Long-running web dashboard that shows provider sign-in status and runs sign-ins and sign-outs
//! through the same session workers and runtime directory as the CLI.

pub mod api;
pub mod runtime;
pub mod server;
pub mod state;

pub use runtime::{AuthMode, DashboardStateFile};
pub use server::{BoundDashboard, ServeOptions};
pub use state::{Dashboard, DashboardSettings};
