#![allow(nonstandard_style, clippy::upper_case_acronyms)]

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct close_args {
    pub fd: i32,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct mmap_args {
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
pub struct munmap_args {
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

    use crate::{close_args, mmap_args, munmap_args};

    type NTSTATUS = u32;

    type unixlib_entry_t = unsafe extern "C" fn(*mut c_void) -> NTSTATUS;

    unsafe extern "C" fn close(args: *mut c_void) -> NTSTATUS {
        unsafe {
            let args = *args.cast::<close_args>();
            libc::close(args.fd as c_int) as NTSTATUS
        }
    }

    unsafe extern "C" fn mmap(args: *mut c_void) -> NTSTATUS {
        unsafe {
            let args = &mut *args.cast::<mmap_args>();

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
            let args = &mut *args.cast::<munmap_args>();
            libc::munmap(
                ptr::without_provenance_mut(args.addr as usize),
                args.length as usize,
            ) as NTSTATUS
        }
    }

    #[unsafe(no_mangle)]
    static __wine_unix_call_funcs: [unixlib_entry_t; 3] = [close, mmap, munmap];
}
