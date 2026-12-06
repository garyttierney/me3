#![windows_subsystem = "windows"]

use me3_env::{LauncherVars, TelemetryVars};
use me3_telemetry::TelemetryConfig;
use tracing::{error, info, instrument, warn};

use crate::{game::Game, steam::require_steam};

mod game;
mod steam;
mod wine;

pub type LauncherResult<T> = eyre::Result<T>;

#[instrument(skip_all)]
fn run() -> LauncherResult<()> {
    info!("Launcher started");

    let args: LauncherVars = me3_env::deserialize_from_env()?;

    info!(?args, "Parsed launcher args");

    info!(
        "Starting game at {:?} with DLL {:?}",
        args.exe, args.host_dll
    );

    if args.skip_steam_init {
        warn!("skipping Steam initialization, no guarantee Steam game will launch successfully");
    } else {
        require_steam(&args.exe)?;
    }

    let game_path = args.exe.parent();
    let game = Game::launch(&args.exe, args.argv, game_path)?;

    let attach_handle = game.spawn_attach_thread(args.host_dll);
    game.join();

    if attach_handle.is_finished() {
        attach_handle.join().unwrap()?;
    } else {
        // If we haven't finished attaching yet we don't care if it succeeded or not.
        error!("Game process exited before me3 could attach!")
    }

    Ok(())
}

fn main() -> LauncherResult<()> {
    me3_telemetry::install_error_handler();

    let telemetry_vars = me3_env::deserialize_from_env::<TelemetryVars>()?;

    let bridge = me3_ipc::bridge::to_parent()?;

    let console_writer = bridge.console_log_writer();
    let file_writer = bridge.file_log_writer();

    let telemetry_config = TelemetryConfig::default()
        .enabled(telemetry_vars.enabled)
        .with_console_writer(move || console_writer.clone())
        .with_file_writer(move || file_writer.clone())
        .capture_panics(true);

    let _telemetry = me3_telemetry::install(telemetry_config);

    me3_telemetry::with_root_span("launcher", "run", run)
}
