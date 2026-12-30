//! Shared process-wide synchronization, shared `FontSystem`, glibc single-arena
//! initialization, and panic-safe environment restoration helpers for consolidated
//! `vcue-gui` integration test harnesses (`fast` and `e2e`).

use cosmic_text::FontSystem;
use std::ffi::{OsStr, OsString};
use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

static ENV_LOCK: RwLock<()> = RwLock::new(());
static SHARED_FONT_SYSTEM: Mutex<Option<FontSystem>> = Mutex::new(None);

/// Configure glibc allocator before `libtest` spawns worker threads:
/// - `M_ARENA_MAX = 1`: prevents 24+ parallel test threads from pinning ~250–350 MiB
///   in non-main glibc arenas.
/// - `M_MMAP_THRESHOLD = 128 KiB` and `M_TRIM_THRESHOLD = 128 KiB`: disables glibc's
///   dynamic mmap-threshold ratchet (triggered when earlier tests free 16–32 MiB test
///   blobs), ensuring large pixel/WAV buffers are `munmap()`ed immediately on drop so
///   strict `<= 100 MiB` `/proc/self/status` VmRSS assertions reflect true live memory.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[used]
#[link_section = ".init_array"]
static INIT_GLIBC_SINGLE_ARENA: extern "C" fn() = {
    extern "C" fn init_arena() {
        const M_TRIM_THRESHOLD: std::ffi::c_int = -1;
        const M_MMAP_THRESHOLD: std::ffi::c_int = -3;
        const M_ARENA_MAX: std::ffi::c_int = -8;
        const THRESHOLD_BYTES: std::ffi::c_int = 128 * 1024;
        extern "C" {
            fn mallopt(param: std::ffi::c_int, value: std::ffi::c_int) -> std::ffi::c_int;
        }
        // SAFETY: Runs in `.init_array` prior to `main` (single-threaded process
        // startup) and passes only verified glibc integer constants from `<malloc.h>`.
        unsafe {
            let _ = mallopt(M_ARENA_MAX, 1);
            let _ = mallopt(M_MMAP_THRESHOLD, THRESHOLD_BYTES);
            let _ = mallopt(M_TRIM_THRESHOLD, THRESHOLD_BYTES);
        }
    }
    init_arena
};

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim_glibc_heaps() {
    extern "C" {
        fn malloc_trim(pad: usize) -> std::ffi::c_int;
    }
    // SAFETY: `malloc_trim(0)` is a thread-safe glibc hint that returns free heap
    // pages back to the OS so `/proc/self/status` VmRSS reflects the live footprint
    // of the current test rather than dead allocations from prior tests.
    unsafe {
        let _ = malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn trim_glibc_heaps() {}

/// Exclusive process-wide guard for tests that mutate environment variables
/// (`VCUE_CONFIG_DIR`, `PATH`, `HOME`, `XDG_CONFIG_HOME`, `VCUE_AUDIO`, `VCUE_LICO_BIN`,
/// `DISPLAY`, etc.) or assert strict process-wide `/proc/self/status` VmRSS budgets.
///
/// Acquires the exclusive write lock (draining concurrent `env_read_guard()` tests),
/// releases the cached test `FontSystem`, and trims free glibc heap pages so
/// RSS-budget assertions measure true single-test memory usage.
#[allow(dead_code)]
pub(crate) fn env_guard() -> RwLockWriteGuard<'static, ()> {
    let guard = ENV_LOCK.write().unwrap_or_else(|e| e.into_inner());
    {
        let mut slot = SHARED_FONT_SYSTEM
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = None;
    }
    trim_glibc_heaps();
    guard
}

/// Shared guard for tests that indirectly read process-wide environment variables
/// or allocate buffers without mutating env vars or asserting process-wide RSS.
/// Allows full parallelism among non-mutating tests while strictly blocking during
/// any active `env_guard()` mutation or RSS budget check.
#[allow(dead_code)]
pub(crate) fn env_read_guard() -> RwLockReadGuard<'static, ()> {
    ENV_LOCK.read().unwrap_or_else(|e| e.into_inner())
}

/// Guard dereferencing directly to the process-wide cached `cosmic_text::FontSystem`.
#[allow(dead_code)]
pub(crate) struct SharedFontGuard(MutexGuard<'static, Option<FontSystem>>);

impl Deref for SharedFontGuard {
    type Target = FontSystem;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("shared FontSystem initialized")
    }
}

impl DerefMut for SharedFontGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("shared FontSystem initialized")
    }
}

/// Process-wide lazily-initialized `cosmic_text::FontSystem` for offscreen
/// `render_to_buffer` tests. Reuses one font catalog across tests (avoiding redundant
/// `/usr/share/fonts` scans) while allowing `env_guard()` to release it before
/// strict 100 MiB VmRSS checks.
#[allow(dead_code)]
pub(crate) fn font_system() -> SharedFontGuard {
    let mut slot = SHARED_FONT_SYSTEM
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        *slot = Some(FontSystem::new());
    }
    SharedFontGuard(slot)
}

/// Panic-safe RAII guard that sets an environment variable and restores its previous
/// state on drop. Callers must hold `env_guard()` for the entire lifetime of this guard.
#[allow(dead_code)]
pub(crate) struct ScopedEnv {
    key: &'static str,
    prev: Option<OsString>,
}

#[allow(dead_code)]
impl ScopedEnv {
    pub(crate) fn set<V: AsRef<OsStr>>(key: &'static str, val: V) -> Self {
        let prev = std::env::var_os(key);
        std::env::set_var(key, val);
        Self { key, prev }
    }
}

impl Drop for ScopedEnv {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}
