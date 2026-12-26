use crate::{SendId, SignIn};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Only the interface which opened the login receives the provider's screen.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginScreen {
    pub session: SendId,
    pub text: String,
    pub link: Option<String>,
}

/// A live answer from the provider. Never part of the workspace or the group listing.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginStatus {
    pub sign_in: SignIn,
    /// The latest expected end of a Claude login, in Unix seconds. It can end earlier.
    pub expires_at: Option<i64>,
}

impl fmt::Debug for LoginScreen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginScreen").finish_non_exhaustive()
    }
}

impl fmt::Debug for LoginStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginStatus").finish_non_exhaustive()
    }
}
