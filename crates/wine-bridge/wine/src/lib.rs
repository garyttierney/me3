#![allow(
    nonstandard_style,
    clippy::upper_case_acronyms,
    clippy::useless_conversion
)]

use std::ffi::{c_int, c_void};

use me3_wine_bridge_sniper::{close_args, mmap_args, munmap_args};

use crate::ffi::unixlib_call;

mod ffi;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unixlib_close(fd: c_int) -> c_int {
    unsafe { unixlib_call(close_args { fd: fd as i32 }) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn unixlib_mmap(
    addr: *mut c_void,
    length: usize,
    prot: c_int,
    flags: c_int,
    fd: c_int,
    offset: i64,
) -> *mut c_void {
    unsafe {
        unixlib_call(mmap_args {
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
pub unsafe extern "C" fn unixlib_munmap(addr: *mut c_void, length: usize) -> c_int {
    unsafe {
        unixlib_call(munmap_args {
            addr: addr as usize as u64,
            length: length as u64,
        })
    }
}
