pub mod compat_tool;
pub mod direct;

use std::{ffi::OsString, path::Path, process::Command};

use me3_launcher_attach_protocol::AttachConfig;

use crate::{commands::launch::GameExecutable, config::Config, Game};

pub fn create_launch_strategy(
    _me3_config: &Config,
    _game: &Game,
    _exe: &GameExecutable,
    _config: &AttachConfig,
) -> color_eyre::Result<impl LaunchStrategy> {
    cfg_select! {
        windows => direct::DirectLaunchStrategy::create(),
        target_os = "linux" => compat_tool::CompatToolLaunchStrategy::create(
            _me3_config,
            _game,
            _exe,
            _config
        ),
    }
}

pub trait LaunchStrategy {
    fn build_command(self, exe: &Path, args: Vec<OsString>) -> color_eyre::Result<Command>;
}
