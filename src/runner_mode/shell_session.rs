use super::RunnerMode;
use crate::prelude::*;
use crate::shell_session;

const KIND: &str = "codspeed_use_mode";

pub(crate) fn register_shell_session_mode(mode: &[RunnerMode]) -> Result<()> {
    shell_session::register(KIND, &mode.to_vec())
}

pub(crate) fn load_shell_session_mode() -> Result<Vec<RunnerMode>> {
    Ok(shell_session::load::<Vec<RunnerMode>>(KIND)?.unwrap_or_default())
}
