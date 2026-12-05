use std::{
    ffi::{c_int, c_uint, c_void},
    ptr,
};

use me3_wine_bridge_sniper::{close_args, mmap_args, munmap_args};

type BOOL = i32;
type WORD = u16;
type DWORD = u32;
type LONG = i32;
type NTSTATUS = u32;
type MEMORY_INFORMATION_CLASS = u32;
type PVOID = *mut c_void;
type HANDLE = *mut c_void;
type HINSTANCE = *mut c_void;
type SIZE_T = usize;
type PSIZE_T = *mut SIZE_T;

type unixlib_handle_t = u64;

#[repr(C)]
struct IMAGE_DOS_HEADER {
    e_magic: WORD,
    e_cblp: WORD,
    e_cp: WORD,
    e_crlc: WORD,
    e_cparhdr: WORD,
    e_minalloc: WORD,
    e_maxalloc: WORD,
    e_ss: WORD,
    e_sp: WORD,
    e_csum: WORD,
    e_ip: WORD,
    e_cs: WORD,
    e_lfarlc: WORD,
    e_ovno: WORD,
    e_res: [WORD; 4],
    e_oemid: WORD,
    e_oeminfo: WORD,
    e_res2: [WORD; 10],
    e_lfanew: LONG,
}

const DLL_PROCESS_ATTACH: DWORD = 1;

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

unsafe impl UnixlibArgs for close_args {
    type Result = c_int;
    const CODE: c_uint = 0;

    fn into_result(self, res: NTSTATUS) -> Self::Result {
        res as c_int
    }
}

unsafe impl UnixlibArgs for mmap_args {
    type Result = *mut c_void;
    const CODE: c_uint = 1;

    fn into_result(self, _: NTSTATUS) -> Self::Result {
        ptr::with_exposed_provenance_mut(self.out_ptr as usize)
    }
}

unsafe impl UnixlibArgs for munmap_args {
    type Result = c_int;
    const CODE: c_uint = 2;

    fn into_result(self, res: NTSTATUS) -> Self::Result {
        res as c_int
    }
}

#[unsafe(no_mangle)]
#[allow(non_snake_case)]
extern "system" fn DllMain(_: HINSTANCE, fdwReason: u32, _: *mut ()) -> BOOL {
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
