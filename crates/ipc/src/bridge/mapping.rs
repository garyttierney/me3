use std::{
    ffi::{c_int, c_void},
    io,
    ptr::{self, NonNull},
};

use me3_env::EnvVars;

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    Security::SECURITY_ATTRIBUTES,
    System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
        MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    },
};

#[cfg(windows)]
use me3_wine_bridge::{MAP_FAILED, MAP_SHARED, PROT_READ, PROT_WRITE};

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
enum MappingHandle {
    Fd(c_int),
    Handle(usize),
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct FileMapping {
    handle: MappingHandle,
    size: usize,
}

pub struct FileView {
    handle: MappingHandle,
    ptr: NonNull<c_void>,
    size: usize,
}

#[cfg(windows)]
static WINE_BRIDGE: std::sync::LazyLock<me3_wine_bridge::Library> =
    std::sync::LazyLock::new(|| unsafe {
        me3_wine_bridge::Library::new()
            .expect("me3_wine_bridge.dll and me3_wine_bridge.so must be on WINEDLLPATH")
    });

impl FileMapping {
    pub fn open(size: usize) -> Result<Self, io::Error> {
        #[cfg(target_os = "linux")]
        let handle = unsafe {
            // `fd` is inherited without MFD_CLOEXEC.
            let fd = libc::memfd_create(c"me3_ipc_bridge".as_ptr(), 0);

            if fd == -1 {
                return Err(io::Error::last_os_error());
            }

            if libc::ftruncate(fd, size as _) == -1 {
                return Err(io::Error::last_os_error());
            }

            MappingHandle::Fd(fd)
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
        let ptr = match self.handle {
            MappingHandle::Handle(_) => unreachable!(),
            MappingHandle::Fd(fd) => unsafe {
                let ptr = libc::mmap(
                    ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd,
                    0,
                );

                if ptr == libc::MAP_FAILED {
                    return Err(io::Error::last_os_error());
                }

                ptr
            },
        };

        #[cfg(windows)]
        let ptr = match self.handle {
            MappingHandle::Handle(raw) => unsafe {
                let ptr = MapViewOfFile(
                    ptr::without_provenance_mut(raw),
                    FILE_MAP_ALL_ACCESS,
                    0,
                    0,
                    size,
                )
                .Value;

                if ptr.is_null() {
                    return Err(io::Error::last_os_error());
                }

                ptr
            },
            MappingHandle::Fd(fd) => unsafe {
                let ptr = (WINE_BRIDGE.mmap)(
                    ptr::null_mut(),
                    size,
                    PROT_READ | PROT_WRITE,
                    MAP_SHARED,
                    fd,
                    0,
                );

                if ptr == MAP_FAILED {
                    return Err(io::Error::last_os_error());
                }

                ptr
            },
        };

        let ptr = NonNull::new(ptr).expect("mapped at 0x0?");

        Ok(FileView {
            handle: self.handle,
            ptr,
            size,
        })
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

impl EnvVars for &FileMapping {
    const PREFIX: &'static str = "ME3_BRIDGE_FILE_";
}

impl Drop for FileMapping {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        match self.handle {
            MappingHandle::Handle(_) => unreachable!(),
            MappingHandle::Fd(fd) => unsafe {
                let _ = libc::close(fd);
            },
        }

        #[cfg(windows)]
        match self.handle {
            MappingHandle::Handle(raw) => unsafe {
                let _ = CloseHandle(ptr::without_provenance_mut(raw));
            },
            MappingHandle::Fd(fd) => unsafe {
                let _ = (WINE_BRIDGE.close)(fd);
            },
        }
    }
}

impl Drop for FileView {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        match self.handle {
            MappingHandle::Handle(_) => unreachable!(),
            MappingHandle::Fd(_) => unsafe {
                let _ = libc::munmap(self.ptr.as_ptr(), self.size);
            },
        }

        #[cfg(windows)]
        match self.handle {
            MappingHandle::Handle(_) => unsafe {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.ptr.as_ptr(),
                });
            },
            MappingHandle::Fd(_) => unsafe {
                let _ = (WINE_BRIDGE.munmap)(self.ptr.as_ptr(), self.size);
            },
        }
    }
}
