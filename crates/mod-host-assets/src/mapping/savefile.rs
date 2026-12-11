use std::{
    collections::HashSet,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use xxhash_rust::xxh3::Xxh3DefaultBuilder;

use crate::mapping::{Generation, VfsKey, VfsOverride};

pub struct SavefileOverrideMapping {
    savefile_dir: VfsKey,
    savefile_exts: HashSet<Box<OsStr>, Xxh3DefaultBuilder>,
    override_path: OnceLock<(VfsOverride<'static>, VfsOverride<'static>)>,
    on_override: Box<dyn Fn(&Path) -> PathBuf + Send + Sync>,
}

impl SavefileOverrideMapping {
    #[inline]
    pub fn new<P, E, F>(savefile_dir: P, savefile_exts: &[E], f: F) -> io::Result<Self>
    where
        P: AsRef<Path>,
        E: AsRef<str>,
        F: Fn(&Path) -> PathBuf + Send + Sync + 'static,
    {
        let savefile_exts = savefile_exts
            .iter()
            .map(|ext| {
                let ext = ext.as_ref().trim_prefix(".");
                OsStr::new(ext).to_ascii_lowercase().into_boxed_os_str()
            })
            .collect();

        Ok(Self {
            savefile_dir: VfsKey::for_disk_path(savefile_dir.as_ref())?,
            savefile_exts,
            override_path: OnceLock::new(),
            on_override: Box::new(f),
        })
    }

    #[inline]
    pub fn try_override(&self, path: &Path, key: &VfsKey) -> Option<&VfsOverride<'static>> {
        if path.extension() != Some(OsStr::new("bak")) {
            self.try_override_inner(path, key).map(|(sl2, _)| sl2)
        } else {
            self.try_override_inner(&path.with_extension(""), key)
                .map(|(_, bak)| bak)
        }
    }

    #[inline]
    fn try_override_inner(
        &self,
        path: &Path,
        key: &VfsKey,
    ) -> Option<&(VfsOverride<'static>, VfsOverride<'static>)> {
        if !key.0.starts_with(&self.savefile_dir) {
            return None;
        }

        let extension = path.extension()?.to_ascii_lowercase();
        if !self.savefile_exts.contains(&*extension) {
            return None;
        }

        let savefile_override = self.override_path.get_or_init(|| {
            let override_path = (self.on_override)(path);

            let override_path_bak = {
                let mut override_path = override_path.clone();
                override_path.as_mut_os_string().push(".bak");
                override_path
            };

            let display = override_path.to_string_lossy().into_owned();
            let display_bak = override_path_bak.to_string_lossy().into_owned();

            (
                VfsOverride::new(&override_path, Generation, display.into()),
                VfsOverride::new(&override_path_bak, Generation, display_bak.into()),
            )
        });

        Some(savefile_override)
    }
}
