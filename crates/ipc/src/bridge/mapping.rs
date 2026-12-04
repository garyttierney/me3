#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::{
    ffi::c_void,
    io,
    path::PathBuf,
    ptr::{self, NonNull},
};

use me3_env::EnvVars;
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    },
    System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
        MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    },
};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
enum MappingHandle {
    File(PathBuf),
    Handle(usize),
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct FileMapping {
    handle: MappingHandle,
    size: usize,
}

pub struct FileView {
    ptr: NonNull<c_void>,
    size: usize,
}

impl FileMapping {
    pub fn open(size: usize) -> Result<Self, io::Error> {
        #[cfg(target_os = "linux")]
        let handle = {
            let mut file = tempfile::NamedTempFile::new()?;
            file.as_file_mut().set_len(size as u64)?;

            let path = file.into_temp_path().keep()?;

            MappingHandle::File(path)
        };

        #[cfg(windows)]
        let handle = unsafe {
            // `INHERIT_HANDLE` so the child process can use the handle directly.
            let inherit_handle = &SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: ptr::null_mut(),
                bInheritHandle: 1,
            };

            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                inherit_handle,
                PAGE_READWRITE,
                (size as u64 >> 32) as u32,
                size as u32,
                ptr::null(),
            );

            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }

            MappingHandle::Handle(handle as usize)
        };

        Ok(Self { handle, size })
    }

    pub fn to_view(&self) -> Result<FileView, io::Error> {
        let size = self.size;

        #[cfg(target_os = "linux")]
        let ptr = match &self.handle {
            MappingHandle::Handle(_) => unreachable!(),
            MappingHandle::File(path) => unsafe {
                let path = path
                    .as_os_str()
                    .as_encoded_bytes()
                    .iter()
                    .cloned()
                    .chain([0])
                    .collect::<Vec<_>>();

                let fd = libc::open(path.as_ptr() as *const std::ffi::c_char, libc::O_RDWR, 0);

                if fd == -1 {
                    return Err(io::Error::last_os_error());
                }

                let ptr = libc::mmap(
                    ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd,
                    0,
                );

                let _ = libc::close(fd);

                if ptr == libc::MAP_FAILED {
                    return Err(io::Error::last_os_error());
                }

                ptr
            },
        };

        #[cfg(windows)]
        let ptr = unsafe {
            let handle = match &self.handle {
                MappingHandle::Handle(raw) => ptr::without_provenance_mut(*raw),
                MappingHandle::File(path) => {
                    let path = path
                        .as_os_str()
                        .encode_wide()
                        .chain([0])
                        .collect::<Vec<_>>();

                    let handle = CreateFileW(
                        path.as_ptr(),
                        GENERIC_READ | GENERIC_WRITE,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        ptr::null(),
                        OPEN_EXISTING,
                        FILE_ATTRIBUTE_NORMAL,
                        ptr::null_mut(),
                    );

                    if handle == INVALID_HANDLE_VALUE {
                        return Err(io::Error::last_os_error());
                    }

                    CreateFileMappingW(
                        handle,
                        ptr::null(),
                        PAGE_READWRITE,
                        (size as u64 >> 32) as u32,
                        size as u32,
                        ptr::null(),
                    )
                }
            };

            let ptr = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size).Value;

            if matches!(&self.handle, MappingHandle::File(_)) {
                let _ = CloseHandle(handle);
            }

            if ptr.is_null() {
                return Err(io::Error::last_os_error());
            }

            ptr
        };

        let ptr = NonNull::new(ptr).expect("mapped at 0x0?");

        Ok(FileView { ptr, size })
    }
}

impl FileView {
    pub fn as_slice(&self) -> NonNull<[u8]> {
        NonNull::slice_from_raw_parts(self.ptr.cast(), self.size)
    }
}

impl EnvVars for FileMapping {
    const PREFIX: &'static str = "ME3_BRIDGE_FILE_";
}

impl Drop for FileMapping {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let MappingHandle::Handle(raw) = self.handle {
            unsafe {
                let _ = CloseHandle(ptr::without_provenance_mut(raw));
            }
        }
    }
}

impl Drop for FileView {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        unsafe {
            let _ = libc::munmap(self.ptr.as_ptr(), self.size);
        }

        #[cfg(windows)]
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.ptr.as_ptr(),
            });
        }
    }
}
