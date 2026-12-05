#![allow(nonstandard_style, clippy::upper_case_acronyms)]

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct CloseArgs {
    pub fd: i32,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct MmapArgs {
    pub addr: u64,
    pub length: u64,
    pub prot: i32,
    pub flags: i32,
    pub fd: i32,
    pub offset: i64,
    pub out_ptr: u64,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct MunmapArgs {
    pub addr: u64,
    pub length: u64,
}

#[cfg(target_os = "linux")]
mod unixlib {
    use std::{
        ffi::{c_int, c_void},
        ptr,
    };

    use libc::off_t;

    use crate::{CloseArgs, MmapArgs, MunmapArgs};

    type NTSTATUS = u32;

    type unixlib_entry_t = unsafe extern "C" fn(*mut c_void) -> NTSTATUS;

    unsafe extern "C" fn close(args: *mut c_void) -> NTSTATUS {
        unsafe {
            let args = *args.cast::<CloseArgs>();
            libc::close(args.fd as c_int) as NTSTATUS
        }
    }

    unsafe extern "C" fn mmap(args: *mut c_void) -> NTSTATUS {
        unsafe {
            let args = &mut *args.cast::<MmapArgs>();

            args.out_ptr = libc::mmap(
                ptr::without_provenance_mut(args.addr as usize),
                args.length as usize,
                args.prot as c_int,
                args.flags as c_int,
                args.fd as c_int,
                args.offset as off_t,
            ) as usize as u64;

            match args.out_ptr {
                u64::MAX => u32::MAX,
                _ => 0,
            }
        }
    }

    unsafe extern "C" fn munmap(args: *mut c_void) -> NTSTATUS {
        unsafe {
            let args = &mut *args.cast::<MunmapArgs>();
            libc::munmap(
                ptr::without_provenance_mut(args.addr as usize),
                args.length as usize,
            ) as NTSTATUS
        }
    }

    #[unsafe(no_mangle)]
    static __wine_unix_call_funcs: [unixlib_entry_t; 3] = [close, mmap, munmap];
}
