//! Based on binary layouts described in https://github.com/xPaw/SteamAppInfo

use std::{fs, io};

use steamlocate::Library;

use crate::binary_vdf::BinaryVdf;

mod v41;
mod v42;

#[derive(Debug, thiserror::Error)]
pub enum AppInfoError {
    #[error(transparent)]
    Io(#[from] io::Error),

    #[error("invalid file magic {0:08x}")]
    Magic(u32),

    #[error("size of entry is too small")]
    Size,

    #[error("app info for app id {0} was not found")]
    NotFound(u32),
}

pub trait SteamLibraryExt {
    fn app_info(&self, app_id: u32) -> Result<BinaryVdf, AppInfoError>;
}

impl SteamLibraryExt for Library {
    fn app_info(&self, app_id: u32) -> Result<BinaryVdf, AppInfoError> {
        let appcache_dir = self.path().join("appcache");

        let appinfo_path = appcache_dir.join("appinfo.vdf");
        let appinfo_timestamp = fs::metadata(&appinfo_path)
            .and_then(|stat| stat.modified())
            .ok();

        let appinfo_shard_name = format!("appinfo/appinfo_{:02x}.vdf", appinfo_shard_index(app_id));
        let appinfo_shard_path = appcache_dir.join(appinfo_shard_name);
        let appinfo_shard_timestamp = fs::metadata(&appinfo_shard_path)
            .and_then(|stat| stat.modified())
            .ok();

        if appinfo_timestamp > appinfo_shard_timestamp {
            v41::read(&appinfo_path, app_id)
        } else {
            v42::read(&appinfo_shard_path, app_id)
        }
    }
}

// https://github.com/xPaw/SteamAppInfo#shard-files-version-42
fn appinfo_shard_index(app_id: u32) -> u8 {
    let mut h = app_id;
    h ^= h >> 16;
    h = h.wrapping_mul(0x85EBCA6B);
    h ^= h >> 13;
    h = h.wrapping_mul(0xC2B2AE35);
    h ^= h >> 16;
    h as u8
}
