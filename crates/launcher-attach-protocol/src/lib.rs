use std::{
    fmt::{self, Debug},
    path::PathBuf,
};

use indexmap::IndexMap;
use me3_mod_protocol::{
    native::Native,
    package::{Package, WithPackageSource as _},
    Game,
};
use rkyv::{
    option::ArchivedOption,
    rancor::{Fallible, Source},
    string::ArchivedString,
    with::{ArchiveWith, AsString, DeserializeWith, SerializeWith},
    Archive, SerializeUnsized,
};

#[derive(Clone, Debug, rkyv::Archive, rkyv::Deserialize, rkyv::Serialize)]
pub struct LaunchRequest {
    /// Command line arguments to launch with.
    pub argv: Vec<String>,

    /// Path to the game EXE that should be launched.
    #[rkyv(with = AsString)]
    pub exe: PathBuf,

    /// Path to the me3 that should be attached to the game.
    #[rkyv(with = AsString)]
    pub host_dll: PathBuf,

    /// Whether the launcher should check if Steam is running.
    pub skip_steam_init: bool,
}

#[derive(Clone, Debug, rkyv::Archive, rkyv::Deserialize, rkyv::Serialize)]
pub struct AttachRequest {
    /// Mod host attach configuration.
    pub config: AttachConfig,

    /// Main thread ID of the attached process.
    pub main_thread_id: u32,
}

#[derive(Clone, Debug, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct AttachConfig {
    /// The attached to game.
    pub game: Game,

    /// An ordered list of natives to be loaded on attach.
    pub natives: Vec<Native>,

    /// An ordered list of natives to be loaded early on attach.
    pub early_natives: Vec<Native>,

    /// An ordered list of packages to be loaded on attach.
    pub packages: Vec<Package>,

    /// Name of an alternative savefile to use (in the default savefile directory).
    pub savefile: Option<String>,

    /// Savefile extensions to override (in the default savefile directory).
    pub savefile_exts: Vec<String>,

    /// Path to the cache directory.
    #[rkyv(with = AsOptionString)]
    pub cache_path: Option<PathBuf>,

    /// Suspend the game until a debugger is attached?
    pub suspend: bool,

    /// Cache decrypted BHD files to improve game startup speed?
    pub boot_boost: bool,

    /// Skip the intro logos shown on every game launch?
    pub skip_logos: bool,

    /// Allow multiplayer server access?
    pub start_online: bool,

    /// Try to neutralize Arxan code protection to improve mod stability?
    pub disable_arxan: bool,

    /// Patch memory limits for supported games.
    pub mem_patch: bool,

    /// Override how many megabytes of memory the supported game should allocate
    /// (with `mem_patch = true`).
    pub mem_patch_heap_size: Option<u32>,

    /// Should we avoid checking if Steam is running as part of pre-launch checks?
    pub skip_steam_init: bool,

    /// Game properties to override.
    pub property_overrides: IndexMap<String, String>,
}

impl AttachConfig {
    pub fn base_dirs(&self) -> impl Iterator<Item = PathBuf> {
        let native_base_dirs = self
            .early_natives
            .iter()
            .chain(self.natives.iter())
            .filter_map(|native| native.path.parent().map(PathBuf::from));

        let package_base_dirs = self
            .packages
            .iter()
            .filter_map(|pkg| pkg.source().parent().map(PathBuf::from));

        native_base_dirs
            .chain(package_base_dirs)
            .chain(self.cache_path.clone())
    }
}

struct AsOptionString;

impl ArchiveWith<Option<PathBuf>> for AsOptionString {
    type Archived = ArchivedOption<ArchivedString>;
    type Resolver = <Option<String> as Archive>::Resolver;

    fn resolve_with(
        field: &Option<PathBuf>,
        resolver: Self::Resolver,
        out: rkyv::Place<Self::Archived>,
    ) {
        Option::<String>::resolve(
            &field.clone().map(|path| path.to_string_lossy().to_string()),
            resolver,
            out,
        );
    }
}

impl<S: Fallible + ?Sized> SerializeWith<Option<PathBuf>, S> for AsOptionString
where
    S::Error: Source,
    str: SerializeUnsized<S>,
{
    fn serialize_with(
        field: &Option<PathBuf>,
        serializer: &mut S,
    ) -> Result<Self::Resolver, <S as Fallible>::Error> {
        rkyv::Serialize::serialize(
            &field.clone().map(|path| path.to_string_lossy().to_string()),
            serializer,
        )
    }
}

impl<D> DeserializeWith<ArchivedOption<ArchivedString>, Option<PathBuf>, D> for AsOptionString
where
    D: Fallible + ?Sized,
{
    fn deserialize_with(
        field: &ArchivedOption<ArchivedString>,
        _: &mut D,
    ) -> Result<Option<PathBuf>, D::Error> {
        match field {
            ArchivedOption::Some(field) => Ok(Some(PathBuf::from(field.as_str()))),
            ArchivedOption::None => Ok(None),
        }
    }
}

#[derive(Clone, Debug, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Launched {
    pub process_id: u32,
    pub main_thread_id: u32,
}

#[derive(Clone, Debug, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Attached;

pub type LaunchResult = Result<Launched, RequestError>;

pub type AttachResult = Result<Attached, RequestError>;

pub type RequestResult<T> = Result<T, RequestError>;

#[derive(Clone, Debug, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct RequestError(pub String);

impl<E: Into<eyre::Report>> From<E> for RequestError {
    fn from(value: E) -> Self {
        let err = value.into();
        RequestError(format!("{err:#?}"))
    }
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
