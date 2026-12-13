#![cfg(target_os = "linux")]

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    fs::File,
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
    process::Command,
};

use color_eyre::eyre::{bail, eyre, OptionExt};
use me3_launcher_attach_protocol::AttachConfig;
use me3_steam_tools::app_info::SteamLibraryExt;
use normpath::PathExt;
use serde::Deserialize;
use steamlocate::{Library, SteamDir};
use tracing::{debug, info};

use crate::{
    commands::launch::{strategy::LaunchStrategy, GameExecutable},
    config::Config,
    Game,
};

pub fn active_mounts() -> std::io::Result<Vec<PathBuf>> {
    let file = File::open("/proc/mounts")?;
    let reader = BufReader::new(file);
    let mut mounts = Vec::new();

    for line in reader.lines() {
        let line = line?;
        let parts: Vec<&str> = line.split_whitespace().collect();

        if parts.len() >= 2 {
            mounts.push(PathBuf::from(parts[1]));
        }
    }

    mounts.sort_by_key(|a| Reverse(a.as_os_str().len()));

    Ok(mounts)
}

pub struct CompatTools {
    steam: SteamDir,
    search_paths: Vec<Box<Path>>,
}

impl CompatTools {
    pub fn new(steamdir: SteamDir) -> Self {
        let mut search_paths = vec![
            Box::from(Path::new("/usr/share/steam/compatibilitytools.d")),
            Box::from(Path::new("/usr/local/share/steam/compatibilitytools.d")),
        ];

        let extra_search_paths = std::env::var("STEAM_EXTRA_COMPAT_TOOLS_PATHS")
            .into_iter()
            .flat_map(|paths| {
                paths
                    .split(':')
                    .map(|path| Box::from(Path::new(path)))
                    .collect::<Vec<_>>()
            });

        search_paths.extend(extra_search_paths);
        search_paths.push(
            steamdir
                .path()
                .join("compatibilitytools.d")
                .into_boxed_path(),
        );

        Self {
            steam: steamdir,
            search_paths,
        }
    }

    pub fn select_tool(&self, library: &Library, app_id: u32) -> color_eyre::Result<CompatTool> {
        let compat_tool_mapping = self.steam.compat_tool_mapping()?;

        let user_compat_tool_name = compat_tool_mapping
            .get(&app_id)
            .or_else(|| compat_tool_mapping.get(&0))
            .and_then(|tool| tool.name.as_deref());

        if let Some(compat_tool_name) = user_compat_tool_name {
            return self.find(compat_tool_name).ok_or_else(|| {
                eyre!("unable to find installation of Proton runtime {compat_tool_name}")
            });
        }

        const RECOMMENDED_ON_STEAM_DECK: &[&str] = &[
            "appinfo",
            "common",
            "steam_deck_compatibility",
            "configuration",
            "recommended_runtime",
        ];

        const RECOMMENDED_ON_STEAM_FRAME: &[&str] = &[
            "appinfo",
            "common",
            "steam_frame_compatibility",
            "configuration",
            "recommended_runtime",
        ];

        let app_info = library.app_info(app_id)?;
        let app_info = app_info.access()?;

        app_info
            .get_str(RECOMMENDED_ON_STEAM_DECK)
            .and_then(|compat_tool_name| self.find(&compat_tool_name))
            .or_else(|| {
                app_info
                    .get_str(RECOMMENDED_ON_STEAM_FRAME)
                    .and_then(|compat_tool_name| self.find(&compat_tool_name))
            })
            .or_else(|| self.find("proton-stable"))
            .or_else(|| self.find("proton_experimental"))
            .ok_or_eyre("unable to determine Proton runtime to run game with")
    }

    pub fn all(&self) -> impl Iterator<Item = CompatTool> {
        let mut tool_paths = vec![];

        for root in &self.search_paths {
            let root_manifest_path = root.join("compatibilitytool.vdf");

            if root_manifest_path.exists() {
                tool_paths.push(root_manifest_path);
                continue;
            }

            let tool_candidates = std::fs::read_dir(root)
                .into_iter()
                .flatten()
                .filter_map(|entry| Some(entry.ok()?.path().join("compatibilitytool.vdf")));

            tool_paths.extend(tool_candidates);
        }

        tool_paths
            .into_iter()
            .filter_map(|path| CompatTool::load(path).ok())
    }

    pub fn find_by_id(&self, app_id: u32) -> Option<CompatTool> {
        let (tool_app, tool_library) = self.steam.find_app(app_id).ok().flatten()?;
        let tool_dir = tool_library.resolve_app_dir(&tool_app);

        let name = tool_app.name.clone()?;

        Some(CompatTool {
            name: name.clone(),
            display_name: name,
            install_path: tool_dir.into(),
        })
    }

    pub fn find(&self, name: impl AsRef<str>) -> Option<CompatTool> {
        let name = name.as_ref();
        let tool_appid = match name {
            "proton_experimental" => 1493710,
            "proton_hotfix" => 2180100,
            "proton_6" => 1580130,
            "proton_7" => 1887720,
            "proton_8" => 2348590,
            "proton_9" => 2805730,
            "proton_10" => 3658110,
            "proton_11" | "proton-stable" => 4628710,
            name => {
                let tools = CompatTools::new(self.steam.clone());
                let installations = tools.all();

                return installations
                    .filter(|tool| tool.name == name)
                    .inspect(|tool| info!(path=?tool.install_path, "found compat tool"))
                    .last();
            }
        };

        let (tool_app, tool_library) = self.steam.find_app(tool_appid).ok().flatten()?;
        let tool_dir = tool_library.resolve_app_dir(&tool_app);

        Some(CompatTool {
            name: name.to_string(),
            display_name: name.to_string(),
            install_path: tool_dir.into(),
        })
    }
}

pub struct CompatToolLaunchStrategy {
    pub app_id: u32,
    pub steam: SteamDir,
    pub library: Library,
    pub install_dir: PathBuf,
    pub all_tools: CompatTools,
    pub launch_tool: CompatTool,
    pub base_dirs: Vec<PathBuf>,
}

impl CompatToolLaunchStrategy {
    pub fn create(
        me3_config: &Config,
        game: &Game,
        exe: &GameExecutable,
        attach_config: &AttachConfig,
    ) -> color_eyre::Result<Self> {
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

        let all_tools = CompatTools::new(steam.clone());
        let launch_tool = all_tools.select_tool(&library, app_id)?;

        info!(
            tool = launch_tool.display_name,
            path = ?launch_tool.install_path,
            "selected compat tool",
        );

        let base_dirs = attach_config.base_dirs().collect();

        Ok(Self {
            library,
            app_id,
            install_dir,
            steam,
            all_tools,
            launch_tool,
            base_dirs,
        })
    }

    fn setup_steam_linux_runtime_env(
        command: &mut Command,
        steam: SteamDir,
        install_dir: PathBuf,
        library: Library,
        tool_paths: Vec<String>,
        app_id: u32,
        base_dirs: Vec<PathBuf>,
    ) -> color_eyre::Result<()> {
        // <https://gitlab.steamos.cloud/steamrt/steam-runtime-tools/-/blob/main/docs/steam-compat-tool-interface.md>
        command.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", steam.path());
        command.env("STEAM_COMPAT_INSTALL_PATH", install_dir);
        command.env("STEAM_COMPAT_TOOL_PATH", tool_paths.join(":"));
        command.env(
            "STEAM_COMPAT_LIBRARY_PATHS",
            library.path().join("steamapps"),
        );
        let prefix_path = steam
            .library_paths()?
            .into_iter()
            .map(|path| path.join(format!("steamapps/compatdata/{}", app_id)))
            .find(|path| path.exists())
            .unwrap_or_else(|| {
                library
                    .path()
                    .join(format!("steamapps/compatdata/{}", app_id))
            });

        let active_mount_points = active_mounts()?;
        let mut used_mount_points = HashSet::new();

        for base_dir in base_dirs {
            let mount_point = active_mount_points
                .iter()
                .find(|mount| base_dir.starts_with(mount))
                .cloned();

            used_mount_points.extend(mount_point);
        }

        let compat_mounts = used_mount_points
            .into_iter()
            .map(|path| path.into_os_string())
            .fold(OsString::new(), |mut lhs, rhs| {
                lhs.push(rhs);
                lhs.push(":");
                lhs
            });

        debug!("mounting additional filesystems for SLR: {compat_mounts:?}");

        command.env("STEAM_COMPAT_MOUNTS", compat_mounts);
        command.env("STEAM_COMPAT_DATA_PATH", prefix_path);
        command.env("STEAM_COMPAT_APP_ID", app_id.to_string());

        let mut ld_preload = match steam.path().join("steamrt64/gameoverlayrenderer.so") {
            ld_preload if ld_preload.exists() => ld_preload,
            _ => steam.path().join("ubuntu12_64/gameoverlayrenderer.so"),
        }
        .into_os_string();

        if let Some(existing_ld_preload) = std::env::var_os("LD_PRELOAD") {
            debug!(?existing_ld_preload, "LD_PRELOAD is already set");

            if existing_ld_preload
                .as_encoded_bytes()
                .split(|c| matches!(*c, b' ' | b':' | b';'))
                .any(|maybe_path| maybe_path.ends_with(b"gameoverlayrenderer.so"))
            {
                ld_preload = existing_ld_preload;
            } else {
                ld_preload.push(":");
                ld_preload.push(&existing_ld_preload);
            }
        }

        debug!(?ld_preload, "setting new LD_PRELOAD");

        command.env("LD_PRELOAD", ld_preload);

        Ok(())
    }
}

impl LaunchStrategy for CompatToolLaunchStrategy {
    fn build_command(self, exe: &Path, exe_args: Vec<OsString>) -> color_eyre::Result<Command> {
        let mut args = VecDeque::default();
        let Self {
            launch_tool: mut tool,
            library,
            steam,
            app_id,
            install_dir,
            mut base_dirs,
            ..
        } = self;

        let launch_verb = std::env::var("ME3_PROTON_LAUNCH_VERB")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "waitforexitandrun".to_string());

        info!(%launch_verb, "using Proton launch verb");
        let mut tool_paths = vec![];

        loop {
            tool_paths.push(tool.install_path.to_string_lossy().to_string());
            let tool_manifest = tool.manifest()?;
            let tool_command = match tool_manifest.version {
                1 => tool_manifest.commandline.clone(),
                _ => tool_manifest.commandline.replace("%verb%", &launch_verb),
            };

            let Some(mut tool_args) = shlex::split(&tool_command) else {
                bail!("Couldn't parse compat tool command {tool_command}")
            };

            if tool_args[0].starts_with('/') {
                tool_args[0].insert_str(0, &tool.install_path.to_string_lossy());
            }

            for arg in tool_args.into_iter().rev() {
                args.push_front(arg);
            }

            debug!("Configuring tool {tool_manifest:#?}");

            let Some(parent_tool_id) = tool_manifest.require_tool_appid else {
                break;
            };

            let parent_tool = self.all_tools.find_by_id(parent_tool_id).ok_or_else(|| {
                eyre!(
                    "Required tool with app id {parent_tool_id} for {} couldn't be found",
                    tool.name
                )
            })?;

            tool = parent_tool;
        }

        let mut command = Command::new(
            args.pop_front()
                .ok_or_eyre("Compat Tool produced invalid command")?,
        );
        command.args(args);
        command.arg(exe);
        command.arg("--");
        command.args(exe_args);

        base_dirs.push(exe.parent().unwrap().to_path_buf());

        Self::setup_steam_linux_runtime_env(
            &mut command,
            steam,
            install_dir,
            library,
            tool_paths,
            app_id,
            base_dirs,
        )?;
        Ok(command)
    }
}

#[derive(Debug)]
pub struct CompatTool {
    pub name: String,
    pub display_name: String,
    pub install_path: Box<Path>,
}

impl CompatTool {
    pub fn manifest(&self) -> color_eyre::Result<CompatToolManifest> {
        let path = self.install_path.join("toolmanifest.vdf");
        let file = File::open(path)?;
        let manifest: CompatToolManifest = keyvalues_serde::from_reader(file)?;

        Ok(manifest)
    }
}

#[derive(thiserror::Error, Debug)]
pub enum CompatToolLoadError {
    #[error("compatibilitytool.vdf contains no compat tool entry")]
    NoEntry,

    #[error("compatibilitytool.vdf contains multiple entries")]
    TooManyEntries,

    #[error("failed to parse vdf")]
    ParseError(#[from] Box<keyvalues_serde::Error>),

    #[error("unexpected IO error: {inner}")]
    Other {
        #[from]
        inner: std::io::Error,
    },
}
impl CompatTool {
    pub fn load(path: impl AsRef<Path>) -> color_eyre::Result<Self, CompatToolLoadError> {
        let vdf_path = path.as_ref();
        let file = File::open(vdf_path)?;

        let mut vdf: CompatToolVdf = keyvalues_serde::from_reader(file).map_err(Box::from)?;
        if vdf.compat_tools.len() > 1 {
            return Err(CompatToolLoadError::TooManyEntries);
        }

        let (name, info) = vdf
            .compat_tools
            .drain()
            .next()
            .ok_or(CompatToolLoadError::NoEntry)?;

        let display_name = info.display_name;
        let install_path = if info.install_path.is_absolute() {
            info.install_path
        } else {
            vdf_path
                .parent()
                .ok_or(std::io::Error::other("parent folder disappeared"))?
                .normalize()?
                .join(info.install_path)
                .into_path_buf()
        };

        Ok(CompatTool {
            name,
            display_name,
            install_path: install_path.into_boxed_path(),
        })
    }
}

#[derive(Deserialize, Debug)]
#[cfg_attr(test, derive(serde::Serialize))]
struct CompatToolVdf {
    pub compat_tools: HashMap<String, CompatToolInfo>,
}

#[derive(Deserialize, Debug)]
#[cfg_attr(test, derive(serde::Serialize))]
#[allow(unused)]
struct CompatToolInfo {
    install_path: PathBuf,
    display_name: String,
    from_oslist: String,
    to_oslist: String,
}

#[derive(Deserialize, Debug)]
#[cfg_attr(test, derive(serde::Serialize))]
#[allow(unused)]
pub struct CompatToolManifest {
    version: u32,
    commandline: String,
    require_tool_appid: Option<u32>,
    use_sessions: Option<bool>,
    compatmanager_layer_name: String,
}
