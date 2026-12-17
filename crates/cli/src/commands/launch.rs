pub mod steam;
pub mod strategy;

use std::{
    fmt::Debug,
    fs::{File, OpenOptions},
    io::{stderr, Write},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use clap::{
    builder::{BoolValueParser, MapValueParser, TypedValueParser},
    ArgAction, Args,
};
use color_eyre::eyre::{self, eyre, OptionExt, Report};
use me3_env::{CommandExt, TelemetryVars};
use me3_ipc::{
    bridge::{self, BridgeToChild},
    message::{ArchivedMsgToParent, MsgToChild},
    request::Response,
};
use me3_launcher_attach_protocol::{AttachConfig, AttachRequest, LaunchRequest};
use me3_mod_protocol::{native::Native, package::Package};
use normpath::PathExt;
use serde::{Deserialize, Serialize};
use steamlocate::{Library, SteamDir};
use tracing::{debug, error, info};

use crate::{
    commands::{launch::strategy::LaunchStrategy, profile::ProfileOptions},
    config::Config,
    db::{profile::Profile, DbContext},
    Game,
};

#[allow(unused)]
fn remap_slr_path(path: impl AsRef<Path>) -> PathBuf {
    // <https://gitlab.steamos.cloud/steamrt/steam-runtime-tools/-/blob/4d85075e6240c839a3464fd97f22aa2253a9cea1/docs/shared-paths.md#never-shared>
    const NON_SHARED_PATHS: [&str; 4] = ["/usr", "/etc", "/bin", "/lib"];

    let path = path.as_ref();

    if NON_SHARED_PATHS
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        Path::new("/run/host").join(path.strip_prefix("/").unwrap())
    } else {
        path.to_path_buf()
    }
}

#[derive(Debug, clap::Args)]
#[group(multiple = false)]
pub struct Selector {
    /// Detect the game to launch from mod profile.
    #[clap(long, help_heading = "Game selection", action = ArgAction::SetTrue, required = false)]
    auto_detect: bool,

    /// Short name of a game to launch.
    #[clap(
        short('g'),
        long,
        hide_possible_values = false,
        help_heading = "Game selection",
        required = false
    )]
    #[arg(value_enum)]
    game: Option<Game>,

    /// Steam APPID of the game to launch.
    #[clap(
        short('s'),
        long,
        alias("steamid"),
        help_heading = "Game selection",
        required = false
    )]
    #[arg(value_parser = clap::value_parser!(u32))]
    steam_id: Option<u32>,
}

#[derive(Args, Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct GameOptions {
    /// Don't cache decrypted BHD files?
    ///
    /// BHD archives are decrypted every time a game is started, which takes significant time and
    /// CPU. me3 caches the decrypted archives to reduce game startup time.
    #[clap(long("no-boot-boost"), default_missing_value = "true", num_args=0..=1, value_parser = invert_bool())]
    pub(crate) boot_boost: Option<bool>,

    /// Show game intro logos?
    #[clap(long("show-logos"), default_missing_value = "true", num_args=0..=1, value_parser = invert_bool())]
    pub(crate) skip_logos: Option<bool>,

    /// Skip initializing Steam within the launcher?
    #[clap(long("skip-steam-init"), default_missing_value = "true", num_args=0..=1)]
    pub(crate) skip_steam_init: Option<bool>,

    /// Custom path to the game executable.
    #[clap(short('e'), long, help_heading = "Game selection", value_hint = clap::ValueHint::FilePath)]
    pub(crate) exe: Option<PathBuf>,
}

fn invert_bool() -> MapValueParser<BoolValueParser, fn(bool) -> bool> {
    BoolValueParser::new().map(|v| !v)
}

impl GameOptions {
    pub fn merge(self, other: Self) -> Self {
        Self {
            boot_boost: other.boot_boost.or(self.boot_boost),
            skip_logos: other.skip_logos.or(self.skip_logos),
            skip_steam_init: other.skip_steam_init.or(self.skip_steam_init),
            exe: other.exe.or(self.exe),
        }
    }
}

#[derive(Args, Debug)]
pub struct LaunchArgs {
    #[clap(flatten)]
    target_selector: Option<Selector>,

    #[clap(flatten)]
    game_options: GameOptions,

    #[clap(flatten)]
    profile_options: ProfileOptions,

    /// Enable diagnostics for this launch.
    #[clap(short('d'), long("diagnostics"), action = ArgAction::SetTrue)]
    diagnostics: bool,

    /// Suspend the game until a debugger is attached.
    #[clap(long("suspend"), action = ArgAction::SetTrue)]
    suspend: bool,

    /// Name of a profile in the me3 profile dir, or path to a ModProfile (TOML or JSON).
    #[arg(
        short('p'),
        long("profile"),
        help_heading = "Mod configuration",
        value_hint = clap::ValueHint::FilePath,
    )]
    profile: Option<String>,

    /// Path to package directory (asset override mod) [repeatable option]
    #[arg(
        long("package"),
        action = clap::ArgAction::Append,
        help_heading = "Mod configuration",
        value_hint = clap::ValueHint::DirPath,
    )]
    packages: Vec<PathBuf>,

    /// Path to DLL file (native DLL mod) [repeatable option]
    #[arg(
        short('n'),
        long("native"),
        action = clap::ArgAction::Append,
        help_heading = "Mod configuration",
        value_hint = clap::ValueHint::FilePath,
    )]
    natives: Vec<PathBuf>,

    /// Name of an alternative savefile to use (in the default savefile directory).
    #[arg(long("savefile"), help_heading = "Mod configuration")]
    savefile: Option<String>,

    /// Savefile extensions to override (in the default savefile directory).
    #[arg(
        long("savefile-exts"), 
        action = clap::ArgAction::Append,
        help_heading = "Mod configuration"
    )]
    savefile_exts: Vec<String>,

    /// Additional arguments to pass to the game process.
    #[arg(last = true)]
    game_args: Vec<String>,
}

struct LaunchContext {
    game: Game,
    profile: Profile,
    game_options: GameOptions,
    profile_options: ProfileOptions,
    attach_config: AttachConfig,
}

impl LaunchArgs {
    fn parse_with_context(
        &self,
        db: &DbContext,
        config: &Config,
    ) -> color_eyre::Result<LaunchContext> {
        let profile = if let Some(profile_name) = &self.profile {
            db.profiles.load(profile_name)?
        } else {
            Profile::transient()
        };

        let target_selector = self.target_selector.as_ref().unwrap_or(&Selector {
            auto_detect: true,
            game: None,
            steam_id: None,
        });

        let game = if target_selector.auto_detect {
            profile
                .supported_game()
                .map(crate::Game)
                .ok_or_eyre("unable to determine which game to launch")
        } else {
            target_selector
                .game
                .or_else(|| target_selector.steam_id.and_then(Game::from_app_id))
                .ok_or_eyre("unable to determine game from name or app ID")
        }?;

        let game_options = config
            .options
            .game
            .get(&game.0)
            .cloned()
            .unwrap_or_default()
            .merge(self.game_options.clone());

        let profile_options = profile.options().merge(self.profile_options.clone());

        info!(?game, ?game_options, ?profile_options, "resolved game");

        let attach_config = self.generate_attach_config(
            game,
            &game_options,
            &profile,
            &profile_options,
            config.cache_dir(),
        )?;

        Ok(LaunchContext {
            game,
            profile,
            game_options,
            profile_options,
            attach_config,
        })
    }

    fn generate_attach_config(
        &self,
        game: Game,
        opts: &GameOptions,
        profile: &Profile,
        profile_options: &ProfileOptions,
        cache_path: Option<Box<Path>>,
    ) -> color_eyre::Result<AttachConfig> {
        for path in self.natives.iter().chain(&self.packages) {
            if !path.exists() {
                return Err(eyre!("{path:?} does not exist"));
            }
        }

        let mut packages = self
            .packages
            .iter()
            .filter_map(|path| path.normalize().ok())
            .map(|normalized| Package::new(normalized.into_path_buf()))
            .collect::<Vec<_>>();

        let mut natives = self
            .natives
            .iter()
            .filter_map(|path| path.normalize().ok())
            .map(|normalized| Native::new(normalized.into_path_buf()))
            .collect::<Vec<_>>();

        let (ordered_natives, early_natives, ordered_packages) = profile.compile()?;

        packages.extend(ordered_packages);
        natives.extend(ordered_natives);

        let savefile = self.savefile.clone().or_else(|| profile.savefile());

        let mut savefile_exts = profile.savefile_exts();
        savefile_exts.extend(self.savefile_exts.iter().cloned());

        if let Some(savefile) = &savefile {
            // https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file#naming-conventions
            let is_windows_path_reserved_char = |c: char| {
                matches!(
                    c,
                    '\x00'..'\x1f' | '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
            };

            if savefile.chars().any(is_windows_path_reserved_char) {
                return Err(eyre!(
                    "savefile name ({savefile:?}) contains reserved file name characters"
                ));
            }
        }

        let property_overrides = profile_options
            .debug_properties
            .clone()
            .into_iter()
            .collect();

        Ok(AttachConfig {
            game: game.into(),
            packages,
            natives,
            early_natives,
            savefile,
            savefile_exts,
            cache_path: cache_path.map(|path| path.into_path_buf()),
            suspend: self.suspend,
            boot_boost: opts.boot_boost.unwrap_or(true),
            skip_logos: opts.skip_logos.unwrap_or(true),
            start_online: profile_options.start_online.unwrap_or(false),
            disable_arxan: profile_options.disable_arxan.unwrap_or(false),
            mem_patch: !profile_options.no_mem_patch.unwrap_or(false),
            mem_patch_heap_size: profile_options.heap_size,
            skip_steam_init: opts.skip_steam_init.unwrap_or(false),
            property_overrides,
        })
    }
}

#[cfg(target_os = "linux")]
fn create_launch_strategy(
    me3_config: &Config,
    game: &Game,
    exe: &GameExecutable,
    attach_config: &AttachConfig,
) -> color_eyre::Result<impl LaunchStrategy> {
    use me3_steam_tools::{app_info::SteamLibraryExt, is_on_steam_deck};

    let (steam, library, app_id, install_dir) = match exe {
        GameExecutable::Steam {
            steam,
            library,
            app_id,
            install_dir,
            ..
        } => (steam.clone(), library.clone(), *app_id, install_dir.clone()),
        GameExecutable::Custom(_) => {
            let steam: SteamDir = me3_config.steam_dir()?;
            let (app, library) = steam.find_app(game.app_id())?.ok_or_eyre(
                "Steam was used to locate the game executable and no game installation was found",
            )?;
            let install_dir = library.resolve_app_dir(&app);

            (steam, library, game.app_id(), install_dir)
        }
    };

    let compat_tool_mapping = steam.compat_tool_mapping()?;
    let compat_tools = strategy::compat_tool::CompatTools::new(steam.clone());

    let app_compat_tool = compat_tool_mapping
        .get(&app_id)
        .or_else(|| compat_tool_mapping.get(&0));

    let compat_tool_name = match app_compat_tool {
        Some(tool) => {
            // Select Proton version directly from config.vdf.
            tool.name.clone()
        }
        None if is_on_steam_deck() => {
            // Get the recommended Steam Deck runtime name.
            let app_info = library.app_info(app_id)?;
            let app_info = app_info.access()?;

            app_info
                .get_str::<[&str]>(&[
                    "appinfo",
                    "common",
                    "steam_deck_compatibility",
                    "configuration",
                    "recommended_runtime",
                ])
                .map(|cow| cow.into_owned())
        }
        None => {
            // The global Steam default as of today (2026-12-17).
            Some("proton_experimental".to_owned())
        }
    };

    let compat_tool_name =
        compat_tool_name.ok_or_eyre("unable to determine Proton runtime to run game with")?;

    let compat_tool = compat_tools
        .find(&compat_tool_name)
        .ok_or_else(|| eyre!("unable to find installation of Proton runtime {compat_tool_name}"))?;

    info!(
        tool = compat_tool.display_name,
        path = ?compat_tool.install_path,
        "selected compat tool",
    );

    let base_dirs = attach_config.base_dirs().collect();

    Ok(strategy::compat_tool::CompatToolLaunchStrategy {
        library,
        app_id,
        install_dir,
        steam,
        all_tools: compat_tools,
        launch_tool: compat_tool,
        base_dirs,
    })
}

#[cfg(target_os = "windows")]
fn create_launch_strategy(
    _me3_config: &Config,
    _game: &Game,
    _exe: &GameExecutable,
    _config: &AttachConfig,
) -> color_eyre::Result<impl LaunchStrategy> {
    Ok(strategy::direct::DirectLaunchStrategy)
}

pub enum GameExecutable {
    Custom(PathBuf),
    #[allow(unused)]
    Steam {
        /// Steam installation this game was found in.
        steam: SteamDir,

        /// Absolute path to the game executable.
        exe: PathBuf,

        /// The root path of the Steam library this executable was found in.
        library: Library,

        app_id: u32,
        install_dir: PathBuf,
    },
}

impl AsRef<Path> for GameExecutable {
    fn as_ref(&self) -> &Path {
        match self {
            Self::Custom(path) => path,
            Self::Steam { exe, .. } => exe,
        }
    }
}

#[tracing::instrument(err, skip_all)]
pub fn launch(
    db: DbContext,
    config: Config,
    args: LaunchArgs,
    tmp_log_file_path: PathBuf,
) -> color_eyre::Result<()> {
    let LaunchContext {
        game,
        profile,
        game_options,
        profile_options: _profile_options,
        attach_config,
    } = args.parse_with_context(&db, &config)?;

    // Set terminal window title. See console_codes(4)
    print!("\x1B]0;me3 - {}\x07", profile.name());

    let bins_dir = config
        .windows_binaries_dir()
        .ok_or_eyre("Can't find location of windows-binaries-dir")?
        .normalize()?
        .into_path_buf();

    #[cfg(target_os = "linux")]
    let bins_dir = remap_slr_path(bins_dir);

    let app_id = game.app_id();

    let game_executable = game_options
        .exe
        .map(|path| eyre::Ok(GameExecutable::Custom(path)))
        .unwrap_or_else(|| {
            let steam_dir = config.steam_dir()?;
            let (app, library) = steam_dir.find_app(app_id)?.ok_or_eyre(
                "Steam was used to locate the game executable and no game installation was found",
            )?;

            let install_dir = library.resolve_app_dir(&app);
            let exe = install_dir.join(game.launcher());

            Ok(GameExecutable::Steam {
                app_id: app.app_id,
                install_dir,
                library,
                exe,
                steam: steam_dir.clone(),
            })
        })?;

    let launch_strategy = create_launch_strategy(&config, &game, &game_executable, &attach_config)?;

    let launcher_path = bins_dir.join("me3-launcher.exe");
    let mut launcher_command = launch_strategy.build_command(&launcher_path, vec![])?;

    let log_file_path = db.logs.create_log_file(profile.name())?;
    let _ = std::fs::copy(tmp_log_file_path, &log_file_path);

    info!(?log_file_path, "created log file");

    let log_file = OpenOptions::new()
        .create(false)
        .append(true)
        .open(&log_file_path)?;

    debug!("opened log file");

    let bridge = Arc::new(bridge::to_child(32, &mut launcher_command)?);
    spawn_msg_thread(bridge.clone(), log_file);

    let telemetry_vars = TelemetryVars {
        enabled: config.options.crash_reporting.unwrap_or_default(),
        log_file_path: log_file_path.normalize()?.into_path_buf(),
        trace_id: me3_telemetry::trace_id(),
    };

    launcher_command
        .with_env_vars(game.into_vars())
        .with_env_vars(telemetry_vars)
        .env("SteamAppId", app_id.to_string())
        .env("SteamGameId", app_id.to_string())
        .env("SteamOverlayGameId", app_id.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    info!(?launcher_command, "running launcher command");

    let launcher_proc = launcher_command.spawn()?;

    let launched = bridge
        .request(LaunchRequest {
            argv: args.game_args.clone(),
            exe: game_executable.as_ref().to_path_buf(),
            host_dll: bins_dir.join("me3_mod_host.dll"),
            skip_steam_init: attach_config.skip_steam_init,
        })?
        .map_err(Report::msg)?;

    let res = attach(
        launcher_proc,
        bridge,
        AttachRequest {
            config: attach_config,
            main_thread_id: launched.main_thread_id,
        },
    );

    if args.diagnostics {
        let _ = open::that_detached(&*log_file_path);
    }

    res
}

fn attach(
    mut launcher_proc: Child,
    bridge: Arc<BridgeToChild>,
    attach_request: AttachRequest,
) -> color_eyre::Result<()> {
    if attach_request.config.suspend {
        info!("Process will be suspended until a debugger is attached...");
    }

    let ctrlc_break = Arc::new(AtomicBool::new(false));
    ctrlc::set_handler({
        let ctrlc_break = ctrlc_break.clone();
        move || ctrlc_break.store(true, Ordering::Relaxed)
    })?;

    info!(?attach_request, "sending attach request to host");

    let mut attach_request = Some(thread::spawn({
        let bridge = bridge.clone();
        move || bridge.request(attach_request)
    }));

    while !ctrlc_break.load(Ordering::Relaxed) {
        if let Some(status) = launcher_proc.try_wait()? {
            debug!(code = status.code(), "launcher exited");
            break;
        }

        attach_request = match attach_request {
            Some(request) if request.is_finished() => {
                request.join().unwrap()?.map_err(Report::msg)?;
                info!("Host successfully attached");
                None
            }
            request => request,
        };

        thread::sleep(Duration::from_millis(10));
    }

    let _ = bridge.send(MsgToChild::Exit);

    Ok(())
}

fn spawn_msg_thread(bridge: Arc<BridgeToChild>, mut log_file: File) {
    thread::spawn(move || {
        let mut recv_span = bridge.enter_recv_span().unwrap();
        let mut stderr = stderr();

        loop {
            let msg = match recv_span.recv() {
                Ok(msg) => msg,
                Err(error) => {
                    error!(%error, "failed to receive message");
                    continue;
                }
            };

            match &*msg {
                ArchivedMsgToParent::Response(res) => {
                    if let Err(error) = Response::forward(res) {
                        error!(%error, "failed to deserialize response");
                    }
                }

                ArchivedMsgToParent::ConsoleLog(s) => _ = stderr.write_all(s),
                ArchivedMsgToParent::FileLog(s) => _ = log_file.write_all(s),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use crate::{
        commands::{launch::GameOptions, profile::ProfileOptions, Commands},
        Cli,
    };

    #[test]
    fn optional_flags_default_to_none() {
        let cli = Cli::parse_from(&["me3", "launch", "-g", "er"]);

        let Commands::Launch(launch_args) = cli.command else {
            panic!("me3 launch produced incorrect command");
        };

        pretty_assertions::assert_eq!(
            launch_args.game_options,
            GameOptions {
                boot_boost: None,
                skip_logos: None,
                skip_steam_init: None,
                exe: None,
            },
        );

        pretty_assertions::assert_eq!(
            launch_args.profile_options,
            ProfileOptions {
                start_online: None,
                disable_arxan: None,
                no_mem_patch: None,
                heap_size: None,
                debug_properties: Default::default()
            },
        );
    }

    #[test]
    fn optional_flags_with_missing_values() {
        let cli = Cli::parse_from(&[
            "me3",
            "launch",
            "-g",
            "er",
            "--no-boot-boost",
            "--show-logos",
            "--disable-arxan",
            "--skip-steam-init",
            "--online",
            "--no-mem-patch",
        ]);

        let Commands::Launch(launch_args) = cli.command else {
            panic!("me3 launch produced incorrect command");
        };

        pretty_assertions::assert_eq!(
            launch_args.game_options,
            GameOptions {
                boot_boost: Some(false),
                skip_logos: Some(false),
                skip_steam_init: Some(true),
                exe: None,
            },
        );

        pretty_assertions::assert_eq!(
            launch_args.profile_options,
            ProfileOptions {
                start_online: Some(true),
                disable_arxan: Some(true),
                no_mem_patch: Some(true),
                heap_size: None,
                debug_properties: Default::default()
            },
        );
    }

    #[test]
    fn optional_flags_with_false_values() {
        let cli = Cli::parse_from(&[
            "me3",
            "launch",
            "-g",
            "er",
            "--no-boot-boost=false",
            "--show-logos=false",
            "--disable-arxan=false",
            "--skip-steam-init=false",
            "--online=false",
            "--no-mem-patch=false",
        ]);

        let Commands::Launch(launch_args) = cli.command else {
            panic!("me3 launch produced incorrect command");
        };

        pretty_assertions::assert_eq!(
            launch_args.game_options,
            GameOptions {
                boot_boost: Some(true),
                skip_logos: Some(true),
                skip_steam_init: Some(false),
                exe: None,
            },
        );

        pretty_assertions::assert_eq!(
            launch_args.profile_options,
            ProfileOptions {
                start_online: Some(false),
                disable_arxan: Some(false),
                no_mem_patch: Some(false),
                heap_size: None,
                debug_properties: Default::default()
            },
        );
    }

    #[test]
    fn optional_flags_with_true_values() {
        let cli = Cli::parse_from(&[
            "me3",
            "launch",
            "-g",
            "er",
            "--no-boot-boost=true",
            "--show-logos=true",
            "--disable-arxan=true",
            "--skip-steam-init=true",
            "--online=true",
            "--no-mem-patch=true",
        ]);

        let Commands::Launch(launch_args) = cli.command else {
            panic!("me3 launch produced incorrect command");
        };

        pretty_assertions::assert_eq!(
            launch_args.game_options,
            GameOptions {
                boot_boost: Some(false),
                skip_logos: Some(false),
                skip_steam_init: Some(true),
                exe: None,
            },
        );

        pretty_assertions::assert_eq!(
            launch_args.profile_options,
            ProfileOptions {
                start_online: Some(true),
                disable_arxan: Some(true),
                no_mem_patch: Some(true),
                heap_size: None,
                debug_properties: Default::default()
            },
        );
    }
}
