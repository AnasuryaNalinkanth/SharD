//! Be a quiet background app. Windows: below-normal priority while the
//! window is closed, and efficiency mode (EcoQoS) while also idle. macOS:
//! background priority (efficiency cores, low disk priority) while closed
//! and idle. A transfer turns efficiency mode off so speed is not lost. Only
//! the desktop app calls `enable()`; elsewhere every call does nothing.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Mutex;

static ENABLED: AtomicBool = AtomicBool::new(false);
static BACKGROUND: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicI64 = AtomicI64::new(0);
static LOCK: Mutex<()> = Mutex::new(());

pub fn enable() {
    ENABLED.store(cfg!(any(windows, target_os = "macos")), Ordering::SeqCst);
}

fn apply() {
    if !ENABLED.load(Ordering::SeqCst) {
        return;
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::*;
        let proc = GetCurrentProcess();
        let bg = BACKGROUND.load(Ordering::SeqCst);
        SetPriorityClass(proc, if bg { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS });
        let eco = bg && BUSY.load(Ordering::SeqCst) == 0;
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: if eco { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
        };
        SetProcessInformation(
            proc,
            ProcessPowerThrottling,
            &state as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
    #[cfg(target_os = "macos")]
    {
        const PRIO_DARWIN_PROCESS: libc::c_int = 4;
        const PRIO_DARWIN_BG: libc::c_int = 0x1000;
        let quiet = BACKGROUND.load(Ordering::SeqCst) && BUSY.load(Ordering::SeqCst) == 0;
        unsafe {
            libc::setpriority(PRIO_DARWIN_PROCESS, 0, if quiet { PRIO_DARWIN_BG } else { 0 });
        }
    }
}

/// The window was closed (true) or opened (false).
pub fn set_background(on: bool) {
    let _g = LOCK.lock().unwrap();
    BACKGROUND.store(on, Ordering::SeqCst);
    apply();
    if on {
        trim();
    }
}

/// A transfer started (true) or the last one ended (false).
pub fn busy(on: bool) {
    let _g = LOCK.lock().unwrap();
    let n = if on { BUSY.fetch_add(1, Ordering::SeqCst) + 1 } else { (BUSY.fetch_sub(1, Ordering::SeqCst) - 1).max(0) };
    if n <= 0 {
        BUSY.store(0, Ordering::SeqCst);
    }
    apply();
    if n <= 0 && !on {
        trim();
    }
}

/// Is any transfer running? (The Android app stays awake in the background while one is.)
pub fn is_busy() -> bool {
    BUSY.load(Ordering::SeqCst) > 0
}

/// Give unused memory back to Windows (pages come back if needed). macOS
/// takes and compresses idle memory by itself.
pub fn trim() {
    if !ENABLED.load(Ordering::SeqCst) {
        return;
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0);
    }
}
