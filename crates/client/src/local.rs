//! What finds this machine's daemon and the user's own places, and what every Lithium program does as it starts. The
//! daemon must agree on each, which is why they come from the protocol.

pub use lithium_protocol::{
    Home, LoginService, RESTART_PENDING, edit_interface, home, local_socket_path, log_panics_by_place_only,
    private_folder, refuse_unread_settings, started_as,
};
