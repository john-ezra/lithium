//! What finds this machine's daemon and the user's own places, and what every Lithium program does as it starts. The
//! daemon must agree on each, which is why they come from the crates it shares with the daemon.

pub use lithium_local::local_socket_path;
pub use lithium_protocol::{
    Home, LoginService, RESTART_PENDING, canonical, edit_interface, home, log_panics_by_place_only, private_folder,
    program_named, refuse_unread_settings, share_or_device, started_as,
};
