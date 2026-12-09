use std::path::{Path, PathBuf};

use color_eyre::Result;
use directories::ProjectDirs;

#[derive(Debug)]
pub struct KnownDirs {
    /// The current working directory we launched from.
    cwd: Option<Box<Path>>,

    /// The directory containing the binary we launched.
    exe_dir: Option<Box<Path>>,

    /// Linux installation prefix (defaults to /)
    #[cfg(target_os = "linux")]
    prefix: Option<Box<Path>>,

    /// Windows installation directory
    #[cfg(target_os = "windows")]
    pub(crate) installation: Option<Box<Path>>,

    project_dirs: Option<ProjectDirs>,
}

pub trait OptionalPathExt {
    fn join<P>(&self, path: P) -> Option<Box<Path>>
    where
        P: AsRef<Path>;
}

impl<S: AsRef<Path>> OptionalPathExt for Option<S> {
    fn join<P>(&self, path: P) -> Option<Box<Path>>
    where
        P: AsRef<Path>,
    {
        self.as_ref()
            .map(|parent| parent.as_ref().join(path).into_boxed_path())
    }
}

const PROJECT_QUALIFIER: &str = "com.github";
const PROJECT_ORG: &str = "garyttierney";
const PROJECT_NAME: &str = "me3";

impl Default for KnownDirs {
    fn default() -> Self {
        #[cfg(target_os = "windows")]
        fn find_install_dir() -> Result<Box<Path>, color_eyre::Report> {
            use std::str::FromStr;

            use winreg::{enums::HKEY_CURRENT_USER, RegKey};

            let hklm = RegKey::predef(HKEY_CURRENT_USER);
            let me3_reg = hklm.open_subkey(format!(r"Software\{PROJECT_ORG}\{PROJECT_NAME}"))?;
            let install_dir_value = me3_reg.get_value::<String, _>("Install_Dir")?;
            let install_dir = PathBuf::from_str(&install_dir_value)?;

            Ok(install_dir.into_boxed_path())
        }

        Self {
            cwd: std::env::current_dir()
                .map(|cwd| cwd.into_boxed_path())
                .ok(),
            exe_dir: std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
                .map(PathBuf::into_boxed_path),

            #[cfg(target_os = "linux")]
            prefix: Some(Box::from(Path::new("/"))),
            #[cfg(target_os = "windows")]
            installation: find_install_dir().ok(),
            project_dirs: ProjectDirs::from(PROJECT_QUALIFIER, PROJECT_ORG, PROJECT_NAME),
        }
    }
}

impl KnownDirs {
    /// Discover the cache directory. This location is used to store files that are used to speed up
    /// subsequent launches of me3.
    pub fn cache_dir(&self) -> Option<Box<Path>> {
        self.project_dirs
            .as_ref()
            .map(|dirs| Box::from(dirs.cache_dir()))
    }

    /// Discover the canonical directory for me3 profile files.
    pub fn profile_dir(&self) -> Option<Box<Path>> {
        self.project_dirs
            .as_ref()
            .map(|dir| dir.config_local_dir().join("profiles").into_boxed_path())
    }

    /// Discover the data directory. This location is used to store log files.
    pub fn data_dir(&self) -> Option<Box<Path>> {
        self.project_dirs
            .as_ref()
            .map(|dirs| Box::from(dirs.data_local_dir()))
            .or(self.cwd.clone())
    }

    /// Discover candidate paths to me3 Windows binary directories, ordered from least priority to
    /// highest.
    ///
    /// Under Windows this is the directory containing the current executable.
    #[cfg(target_os = "windows")]
    pub fn windows_bin_dirs(&self) -> impl Iterator<Item = Box<Path>> {
        self.exe_dir.clone().into_iter()
    }

    /// Discover candidate paths to me3 Windows binary directories, ordered from least priority to
    /// highest.
    ///
    /// Under Linux these can be one of the following:
    /// - $PREFIX/usr/lib64/me3/x86_64-windows
    /// - {$XDG_DATA_DIR:=$HOME/.local/share}/me3/windows-bin
    /// - $EXE_DIR/win64
    /// - $EXE_DIR/../../x86_64-pc-windows-* (by newest modified me3_mod_host.dll)
    #[cfg(target_os = "linux")]
    pub fn windows_bin_dirs(&self) -> impl Iterator<Item = Box<Path>> {
        let windows_bin_dirs = [
            self.prefix.join("usr/lib64/me3/x86_64-windows"),
            self.local_windows_bin_dir(),
            self.exe_dir.join("win64"),
            self.build_windows_bin_dir(),
        ];

        windows_bin_dirs.into_iter().flatten()
    }

    /// Appends "/me3/windows-bin" to {$XDG_DATA_DIR:=$HOME/.local/share}.
    #[cfg(target_os = "linux")]
    fn local_windows_bin_dir(&self) -> Option<Box<Path>> {
        let project_dirs = self.project_dirs.as_ref()?;
        let local_dir = project_dirs.data_local_dir().join("windows-bin");
        Some(local_dir.into_boxed_path())
    }

    /// Checks if `cargo run` was executed on the me3 CLI package.
    ///
    /// These environment variables are set by Cargo for `cargo run`:
    /// https://doc.rust-lang.org/cargo/reference/environment-variables.html#environment-variables-cargo-sets-for-crates
    #[cfg(target_os = "linux")]
    fn build_windows_bin_dir(&self) -> Option<Box<Path>> {
        // Produces a list of me3_mod_host.dll paths for different Windows ABI targets.
        macro_rules! mod_host_targets {
            ($profile:literal: $($abi:literal),* $(,)?) => {
                [$(concat!("x86_64-pc-windows-", $abi, "/", $profile, "/me3_mod_host.dll")),*]
            };
            ($($abi:literal),* $(,)?) => {
                cfg_select! {
                    debug_assertions => mod_host_targets!("debug": $($abi),*),
                    _ => mod_host_targets!("release": $($abi),*),
                }
            };
        }

        if std::env::var_os("CARGO_PKG_NAME")? != env!("CARGO_PKG_NAME") {
            return None;
        }

        let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from)?;

        if !manifest_dir.ends_with("me3/crates/cli") {
            return None;
        }

        let target_dir = manifest_dir.join("../../target");

        // Select the target with the most recent modified timestamp.
        let (newest_target, _) = mod_host_targets!("msvc", "gnu", "gnullvm")
            .into_iter()
            .map(|target| {
                let path = target_dir.join(target);
                let modified = std::fs::metadata(&path).and_then(|stat| stat.modified());
                (path, modified.ok())
            })
            .max_by_key(|(_, modified)| *modified)?;

        let newest_target_dir = newest_target.parent()?;

        Some(newest_target_dir.into())
    }

    /// Discover the candidate paths to me3 configuration directories, ordered from least priority
    /// to highest.
    ///
    /// These can be one of the following:
    ///
    /// - $PREFIX/etc/me3 (Linux)
    /// - %INSTALLDIR%/config (Windows)
    /// - $XDG_CONFIG_DIR:=$HOME/.config/me3 (Linux)
    /// - %LOCALAPPDATA%/garyttierney/me3/config (Windows)
    /// - ./me3.toml
    pub fn config_dirs(&self) -> impl Iterator<Item = Box<Path>> {
        let config_dirs = [
            #[cfg(target_os = "linux")]
            self.prefix.join("etc/me3"),
            #[cfg(target_os = "windows")]
            self.installation.join("config"),
            self.project_dirs
                .as_ref()
                .map(|proj| Box::from(proj.config_local_dir())),
            self.cwd.clone(),
        ];

        config_dirs.into_iter().flatten()
    }
}
