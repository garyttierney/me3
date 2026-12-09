use std::{
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicU32, AtomicU64},
};

#[repr(C, align(128))]
pub struct CachePadded<T>(T);

pub type PaddedAtomicU32 = CachePadded<AtomicU32>;

pub type PaddedAtomicU64 = CachePadded<AtomicU64>;

impl PaddedAtomicU32 {
    pub const fn new(value: u32) -> Self {
        Self(AtomicU32::new(value))
    }
}

impl PaddedAtomicU64 {
    pub const fn new(value: u64) -> Self {
        Self(AtomicU64::new(value))
    }
}

impl<T> Deref for CachePadded<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for CachePadded<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
