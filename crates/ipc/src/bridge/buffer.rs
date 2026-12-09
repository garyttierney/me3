use std::{cmp, hint, ops, ptr::NonNull, sync::atomic::Ordering};

use crate::bridge::{atomic::PaddedAtomicU64, rel::RelPtr};

/// Bipartite buffer implementation.
///
/// Strict MPSC (multiple producers, single consumer), `read` is an unsafe fn.
///
/// Writes are reserved (`w` position) and then committed (`c` position).
/// Reads use the last committed position.
///
/// All messages are aligned to 16 bytes. For messages too long to fit at the end, their size is
/// written as normal and the contents are written at position 0.
#[repr(C)]
pub struct BipBuffer {
    buf: RelPtr<u8>,
    len: u32,
    r: PaddedAtomicU64,
    w: PaddedAtomicU64,
    c: PaddedAtomicU64,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct BufferPos {
    value: u64,
    len: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("input too large (tried to write {0} bytes)")]
    TooLarge(usize),

    #[error("the buffer is full")]
    Full,
}

impl BipBuffer {
    const ALIGN: u32 = 16;
    const MIN_LEN: u32 = Self::MAX_OVERHEAD * 2;
    const MAX_OVERHEAD: u32 = size_of_leb128(u32::MAX) + Self::ALIGN - 1;

    pub const fn new() -> Self {
        let dangling = NonNull::dangling();
        Self {
            buf: unsafe { RelPtr::new(dangling, dangling.cast()) },
            len: 0,
            r: PaddedAtomicU64::new(0),
            w: PaddedAtomicU64::new(0),
            c: PaddedAtomicU64::new(0),
        }
    }

    /// # Safety
    ///
    /// `buf` must be a pointer within the same allocation as `self`.
    ///
    /// # Panics
    ///
    /// If `buf` is more than 4 gigabytes away from `self`.
    /// If `len` is not a power of two or is smaller than [`Self::MIN_LEN`].
    pub unsafe fn init(&mut self, buf: NonNull<u8>, len: u32) {
        assert!(len >= Self::MIN_LEN);
        assert!(len.is_power_of_two());

        // SAFETY: up to caller.
        self.buf = unsafe { RelPtr::new(buf, NonNull::from_ref(self).cast()) };
        self.len = len;
    }

    pub fn read(&self) -> Option<&[u8]> {
        let mut r = self.load_r_pos(Ordering::Relaxed);
        let c = self.load_c_pos(Ordering::Acquire);

        if r == c {
            // Buffer is empty.
            return None;
        }

        let buf = self.buf();
        let read_start = unsafe { buf.add(r.get()) };

        // Read the next message length.
        // Note how it's unconditionally at the read position if the buffer is non-empty.
        let (len, leb_len) = unsafe { read_leb128(read_start) };

        r = (r + leb_len).next_multiple_of(Self::ALIGN);

        if let (overflowed, true) = r.overflowing_add(len + Self::MAX_OVERHEAD) {
            // The message is at the start of the buffer.
            r = overflowed;
        }

        let bytes =
            unsafe { NonNull::slice_from_raw_parts(buf.add(r.get()), len as usize).as_ref() };

        // self.store_r_pos(r + len, Ordering::Release);

        Some(bytes)
    }

    pub unsafe fn release(&self, bytes: &[u8]) {
        let r = self.load_r_pos(Ordering::Relaxed);

        let buf = self.buf().as_ptr();
        let offset = unsafe { bytes.as_ptr_range().end.offset_from_unsigned(buf) };

        let mut new_r = r.with_value(offset);

        if offset < r.get() {
            new_r = new_r.next_cycle();
        }

        self.store_r_pos(new_r, Ordering::Release);
    }

    pub fn write(&self, bytes: &[u8]) -> Result<(), WriteError> {
        let len = bytes.len();
        let leb_len = size_of_leb128(len as u32);

        let overhead_len = leb_len + Self::ALIGN - 1;
        // Can't underflow because of Self::MIN_LEN check in Self::init.
        if len > (self.len / 2 - overhead_len) as usize {
            // Don't try to write messages over half the length of the buffer.
            return Err(WriteError::TooLarge(len));
        }

        let buf = self.buf();
        let len = len as u32;

        let mut new_pos = self.start_pos();
        let mut new_w = new_pos;

        let w = self
            .try_update_w_pos(Ordering::AcqRel, Ordering::Relaxed, |w| {
                new_pos = (w + leb_len).next_multiple_of(Self::ALIGN);

                // Using Self::MAX_OVERHEAD to make sure that `w` cannot reach `r`.
                if let (overflowed, true) = new_pos.overflowing_add(len + Self::MAX_OVERHEAD) {
                    new_pos = overflowed;
                }

                new_w = new_pos + len;

                let r = self.load_r_pos(Ordering::Acquire);

                if new_w + Self::MAX_OVERHEAD >= r.next_cycle() {
                    // Wrapped past `r`, buffer is full.
                    return None;
                }

                Some(new_w)
            })
            .map_err(|_| WriteError::Full)?;

        unsafe {
            write_leb128(buf.add(w.get()), len);
        }

        unsafe {
            buf.add(new_pos.get())
                .copy_from_nonoverlapping(NonNull::from_ref(bytes).cast(), bytes.len());
        };

        // The compare exchange loop above assigns each message a unique `w` value,
        // so another atomic rmw is not necessary.
        while self.load_c_pos(Ordering::Relaxed) != w {
            hint::spin_loop();
        }
        self.store_c_pos(new_w, Ordering::Release);

        Ok(())
    }

    fn buf(&self) -> NonNull<u8> {
        unsafe { self.buf.get(NonNull::from_ref(self).cast()) }
    }

    fn start_pos(&self) -> BufferPos {
        BufferPos::new(0, self.len)
    }

    fn load_r_pos(&self, order: Ordering) -> BufferPos {
        BufferPos::new(self.r.load(order), self.len)
    }

    fn store_r_pos(&self, r: BufferPos, order: Ordering) {
        self.r.store(r.value, order);
    }

    fn try_update_w_pos(
        &self,
        set_order: Ordering,
        fetch_order: Ordering,
        mut f: impl FnMut(BufferPos) -> Option<BufferPos>,
    ) -> Result<BufferPos, WriteError> {
        match self.w.try_update(set_order, fetch_order, |w| {
            f(BufferPos::new(w, self.len)).map(|w| w.value)
        }) {
            Ok(value) => Ok(BufferPos::new(value, self.len)),
            Err(_) => Err(WriteError::Full),
        }
    }

    fn load_c_pos(&self, order: Ordering) -> BufferPos {
        BufferPos::new(self.c.load(order), self.len)
    }

    fn store_c_pos(&self, r: BufferPos, order: Ordering) {
        self.c.store(r.value, order);
    }
}

impl BufferPos {
    const fn new(value: u64, len: u32) -> Self {
        Self { value, len }
    }

    const fn with_value(mut self, value: usize) -> Self {
        let mask = (self.len as u64).wrapping_neg();
        self.value = (self.value & mask) | (value as u64 & !mask);
        self
    }

    const fn get(self) -> usize {
        (self.value as u32 & (self.len - 1)) as usize
    }

    const fn overflowing_add(self, rhs: u32) -> (Self, bool) {
        let mask = (self.len as u64).wrapping_neg();

        let mut new = self.value.wrapping_add(rhs as u64);

        let new_masked = new & mask;
        let old_masked = self.value & mask;

        let overflowed = new_masked != old_masked;
        if overflowed {
            new = new_masked;
        }

        (Self { value: new, ..self }, overflowed)
    }

    const fn checked_add(self, rhs: u32) -> Option<Self> {
        match self.overflowing_add(rhs) {
            (new, false) => Some(new),
            (_, true) => None,
        }
    }

    const fn next_multiple_of(self, rhs: u32) -> Self {
        self.checked_next_multiple_of(rhs)
            .expect("arithmetic overflow")
    }

    const fn checked_next_multiple_of(self, rhs: u32) -> Option<Self> {
        match (self.value as u32 & (self.len - 1)) % rhs {
            0 => Some(self),
            rem => self.checked_add(rhs - rem),
        }
    }

    const fn next_cycle(mut self) -> Self {
        self.value = self.value.wrapping_add(self.len as u64);
        self
    }
}

impl ops::Add<u32> for BufferPos {
    type Output = Self;

    fn add(self, rhs: u32) -> Self::Output {
        self.checked_add(rhs).expect("arithmetic overflow")
    }
}

impl PartialEq for BufferPos {
    fn eq(&self, other: &Self) -> bool {
        self.value.eq(&other.value)
    }
}

impl PartialOrd for BufferPos {
    fn partial_cmp(&self, other: &Self) -> Option<cmp::Ordering> {
        Some(self.value.cmp(&other.value))
    }
}

/// Little endian base 128 implementation. Set high bit indicates the end.
const fn size_of_leb128(value: u32) -> u32 {
    match value {
        0 => 1,
        value => value.ilog(128) + 1,
    }
}

/// Little endian base 128 implementation. Set high bit indicates the end.
///
/// # Safety
///
/// `cursor` must point to the start of a properly encoded LEB128 number (as written by
/// [`write_leb128`]).
unsafe fn read_leb128(ptr: NonNull<u8>) -> (u32, u32) {
    let mut x = 0;

    let mut bit_pos = 0;
    let mut byte_pos = 0;

    while bit_pos < u32::BITS {
        let byte = unsafe {
            let byte = ptr.add(byte_pos as usize).read();
            byte_pos += 1;
            byte
        };

        if byte & 0x80 != 0 {
            x |= ((byte & 0x7f) as u32).wrapping_shl(bit_pos);
            break;
        }

        x |= (byte as u32).wrapping_shl(bit_pos);
        bit_pos = bit_pos.wrapping_add(7);
    }

    (x, byte_pos)
}

/// Little endian base 128 implementation. Set high bit indicates the end.
///
/// # Safety
///
/// The caller must ensure there are enough writable bytes for [`size_of_leb128(x)`](size_of_leb128)
/// writes.
unsafe fn write_leb128(ptr: NonNull<u8>, mut x: u32) -> u32 {
    let mut pos = 0;

    loop {
        let byte = unsafe {
            let byte = ptr.add(pos as usize).as_mut();
            pos += 1;
            byte
        };

        if x <= 0x7f {
            *byte = x as u8 | 0x80;
            break;
        }

        *byte = (x & 0x7f) as u8;
        x >>= 7;
    }

    pos
}
