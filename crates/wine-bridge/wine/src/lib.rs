#![allow(
    nonstandard_style,
    clippy::upper_case_acronyms,
    clippy::useless_conversion
)]

use std::{
    ffi::{c_int, c_uint, c_void},
    ptr,
};

use me3_wine_bridge::{UnixlibClose, UnixlibMmap, UnixlibMunmap};
use me3_wine_bridge_sniper::{CloseArgs, MmapArgs, MunmapArgs};
use windows_sys::{
    core::BOOL,
    Win32::{
        Foundation::{HANDLE, HINSTANCE},
        System::SystemServices::{DLL_PROCESS_ATTACH, IMAGE_DOS_HEADER},
    },
};

const _: () = _ = unixlib_close as UnixlibClose;
const _: () = _ = unixlib_mmap as UnixlibMmap;
const _: () = _ = unixlib_munmap as UnixlibMunmap;

type NTSTATUS = u32;
type MEMORY_INFORMATION_CLASS = u32;
type PVOID = *mut c_void;
type SIZE_T = usize;
type PSIZE_T = *mut SIZE_T;

type unixlib_handle_t = u64;

static mut UNIXLIB_HANDLE: unixlib_handle_t = 0;

unsafe extern "C" {
    safe static __ImageBase: IMAGE_DOS_HEADER;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    unsafe fn NtQueryVirtualMemory(
        ProcessHandle: HANDLE,
        BaseAddress: PVOID,
        MemoryInformationClass: MEMORY_INFORMATION_CLASS,
        MemoryInformation: PVOID,
        MemoryInformationLength: SIZE_T,
        ReturnLength: PSIZE_T,
    ) -> NTSTATUS;

    unsafe static __wine_unix_call_dispatcher: unsafe extern "system" fn(
        handle: unixlib_handle_t,
        code: c_uint,
        args: *mut c_void,
    ) -> NTSTATUS;
}

pub unsafe trait UnixlibArgs: Sized {
    type Result;
    const CODE: c_uint;

    fn into_result(self, res: NTSTATUS) -> Self::Result;
}

pub unsafe fn unixlib_call<A: UnixlibArgs>(mut args: A) -> A::Result {
    unsafe {
        let res =
            __wine_unix_call_dispatcher(UNIXLIB_HANDLE, A::CODE, &raw mut args as *mut c_void);
        args.into_result(res)
    }
}

unsafe impl UnixlibArgs for CloseArgs {
    type Result = c_int;
    const CODE: c_uint = 0;

    fn into_result(self, res: NTSTATUS) -> Self::Result {
        res as c_int
    }
}

unsafe impl UnixlibArgs for MmapArgs {
    type Result = *mut c_void;
    const CODE: c_uint = 1;

    fn into_result(self, _: NTSTATUS) -> Self::Result {
        ptr::with_exposed_provenance_mut(self.out_ptr as usize)
    }
}

unsafe impl UnixlibArgs for MunmapArgs {
    type Result = c_int;
    const CODE: c_uint = 2;

    fn into_result(self, res: NTSTATUS) -> Self::Result {
        res as c_int
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn unixlib_close(fd: c_int) -> c_int {
    unsafe { unixlib_call(CloseArgs { fd: fd as i32 }) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn unixlib_mmap(
    addr: *mut c_void,
    length: usize,
    prot: c_int,
    flags: c_int,
    fd: c_int,
    offset: i64,
) -> *mut c_void {
    unsafe {
        unixlib_call(MmapArgs {
            addr: addr as usize as u64,
            length: length as u64,
            prot: prot as i32,
            flags: flags as i32,
            fd: fd as i32,
            offset,
            out_ptr: u64::MAX,
        })
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn unixlib_munmap(addr: *mut c_void, length: usize) -> c_int {
    unsafe {
        unixlib_call(MunmapArgs {
            addr: addr as usize as u64,
            length: length as u64,
        })
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllMain(_: HINSTANCE, fdwReason: u32, _: *mut ()) -> BOOL {
    if fdwReason == DLL_PROCESS_ATTACH {
        let res = unsafe {
            NtQueryVirtualMemory(
                ptr::without_provenance_mut(usize::MAX),
                &raw const __ImageBase as PVOID,
                1000,
                &raw mut UNIXLIB_HANDLE as PVOID,
                size_of::<unixlib_handle_t>(),
                std::ptr::null_mut(),
            )
        };

        if res != 0 {
            return 0;
        }
    }

    1
}
