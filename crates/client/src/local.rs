//! What finds this machine's daemon and the user's own places, and what every Lithium program does as it starts. The
//! daemon must agree on each, which is why they come from the crates it shares with the daemon.

pub use lithium_local::local_socket_path;
pub use lithium_protocol::{
    Home, LoginService, RESTART_PENDING, edit_interface, log_panics_by_place_only, refuse_unread_settings, started_as,
};
