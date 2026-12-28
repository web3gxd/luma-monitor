//! Windows frame deadlines without changing system timer resolution.
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0},
        System::Threading::*,
    },
    core::PCWSTR,
};

/// One waiter and any number of producers. Keep messages in the caller's
/// channel. Send first, then wake. Drain the channel before going to sleep.
pub struct Clock {
    signal: OwnedHandle,
    timer: OwnedHandle,
}

impl Clock {
    /// Fall back to the caller's normal timed wait on unsupported systems.
    pub fn new() -> Option<Self> {
        // SAFETY: both unnamed handles are newly owned. If the second call
        // fails, dropping the first OwnedHandle closes it.
        unsafe {
            let event = CreateEventW(None, false, false, PCWSTR::null()).ok()?;
            let signal = OwnedHandle::from_raw_handle(event.0);
            let timer = CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                SYNCHRONIZATION_SYNCHRONIZE.0 | TIMER_MODIFY_STATE.0,
            )
            .ok()?;
            Some(Self {
                signal,
                timer: OwnedHandle::from_raw_handle(timer.0),
            })
        }
    }

    /// An early signal stays pending until consumed. Repeated signals coalesce.
    pub fn wake(&self) {
        // SAFETY: self owns the auto-reset event throughout this call.
        let _ = unsafe { SetEvent(HANDLE(self.signal.as_raw_handle())) };
    }

    /// Returns true for a wakeup, false for a timeout. No spinning, periodic
    /// ticks, or wake-from-suspend requests. Use only one waiting thread.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let event = HANDLE(self.signal.as_raw_handle());
        let timer = HANDLE(self.timer.as_raw_handle());
        // SAFETY: both handles remain valid for this wait, and the negative
        // deadline is a relative count of 100 ns units. No APC is installed.
        unsafe {
            if timeout.is_zero() {
                return WaitForSingleObject(event, 0) == WAIT_OBJECT_0;
            }
            let due = -(timeout.as_nanos().div_ceil(100).min(i64::MAX as u128) as i64);
            if SetWaitableTimer(timer, &due, 0, None, None, false).is_ok() {
                // Event first so a racing message wins a tie with the timer.
                let result = WaitForMultipleObjects(&[event, timer], false, INFINITE);
                if result == WAIT_OBJECT_0 || result == WAIT_FAILED {
                    let _ = CancelWaitableTimer(timer);
                }
                if result != WAIT_FAILED {
                    return result == WAIT_OBJECT_0;
                }
            }
            // A timer error must not turn a frame loop into a busy loop.
            let ms = timeout
                .as_nanos()
                .div_ceil(1_000_000)
                .min((INFINITE - 1) as u128);
            WaitForSingleObject(event, ms as u32) == WAIT_OBJECT_0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, thread};

    #[test]
    fn early_signals_coalesce_and_can_cancel_a_long_deadline() {
        let Some(clock) = Clock::new().map(Arc::new) else {
            return;
        };
        clock.wake();
        clock.wake();
        assert!(clock.wait_timeout(Duration::from_secs(2)));
        assert!(!clock.wait_timeout(Duration::ZERO));
        let sender = clock.clone();
        let join = thread::spawn(move || {
            thread::sleep(Duration::from_millis(10));
            sender.wake();
        });
        assert!(clock.wait_timeout(Duration::from_secs(2)));
        join.join().unwrap();
        assert!(!clock.wait_timeout(Duration::from_millis(5)));
        clock.wake();
        assert!(clock.wait_timeout(Duration::ZERO));
    }
}
