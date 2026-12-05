use std::{
    ffi::{c_int, c_void},
    ptr,
};

pub const PROT_NONE: c_int = 0;
pub const PROT_READ: c_int = 1;
pub const PROT_WRITE: c_int = 2;
pub const PROT_EXEC: c_int = 4;

pub const MAP_SHARED: c_int = 0x0001;
pub const MAP_PRIVATE: c_int = 0x0002;

pub const MAP_FAILED: *mut c_void = ptr::without_provenance_mut(usize::MAX);

pub type UnixlibClose = unsafe extern "C" fn(c_int) -> c_int;
pub type UnixlibMmap =
    unsafe extern "C" fn(*mut c_void, usize, c_int, c_int, c_int, i64) -> *mut c_void;
pub type UnixlibMunmap = unsafe extern "C" fn(*mut c_void, usize) -> c_int;

pub struct Library {
    _inner: libloading::Library,
    pub close: UnixlibClose,
    pub mmap: UnixlibMmap,
    pub munmap: UnixlibMunmap,
}

impl Library {
    pub unsafe fn new() -> Result<Self, libloading::Error> {
        unsafe {
            let library = libloading::Library::new("me3_wine_bridge.dll")?;

            let close = *library.get("unixlib_close")?;
            let mmap = *library.get("unixlib_mmap")?;
            let munmap = *library.get("unixlib_munmap")?;

            Ok(Self {
                _inner: library,
                close,
                mmap,
                munmap,
            })
        }
    }
}

unsafe impl Send for Library {}

unsafe impl Sync for Library {}
