use std::{
    hint, sync::atomic::{AtomicBool, Ordering}, thread, time::Duration,
};

use crate::bridge::PaddedAtomicU32;

/// Multiple producers, single consumer signal.
///
/// Misusing it (having multiple consumers) is not unsafe but may lead to deadlocks.
#[repr(C)]
pub struct MpscSignal {
    notify_count: PaddedAtomicU32,
}

/// Single producer, multiple consumers signal.
///
/// Misusing it (having multiple producers) is not unsafe but may lead to deadlocks.
#[repr(C)]
pub struct SpmcSignal {
    asleep: PaddedAtomicU32,
    is_signaled: AtomicBool,
}

impl MpscSignal {
    pub fn new() -> Self {
        Self {
            notify_count: PaddedAtomicU32::new(1),
        }
    }

    pub fn notify(&self) {
        if self.notify_count.fetch_add(1, Ordering::AcqRel) != 0 {
            return;
        }
    }

    pub fn wait(&self) {
        if self.notify_count.fetch_sub(1, Ordering::AcqRel) == 1 {
            while self.notify_count.load(Ordering::Acquire) == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

impl SpmcSignal {
    pub fn new() -> Self {
        Self {
            asleep: PaddedAtomicU32::new(0),
            is_signaled: AtomicBool::new(false),
        }
    }

    pub fn notify(&self) {
        if self.asleep.load(Ordering::Acquire) != 0 {
            self.is_signaled.store(true, Ordering::Release);
        }
    }

    pub fn wait(&self) {
        let _ = self.asleep.fetch_add(1, Ordering::Release);

        while !self.is_signaled.load(Ordering::Acquire) {
            hint::spin_loop();
        }

        if self.asleep.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.is_signaled.store(false, Ordering::Release);
        }
    }
}
