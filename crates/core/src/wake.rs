//! A wake-up handle (an eventfd) for threads that sleep in `poll`: another thread
//! signals it to end the sleep at once (a job was queued, a rescan was asked for, a
//! device was plugged in, or the thread should stop). Lets service threads block
//! until something happens instead of waking on a short timer.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::Duration;

pub struct Wake(OwnedFd);

impl Wake {
    pub fn new() -> io::Result<Wake> {
        // SAFETY: plain eventfd creation; the fd is owned below.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is a fresh, valid descriptor nobody else owns.
        Ok(Wake(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    /// Wake the sleeping thread (stays signalled until [`Wake::clear`]).
    pub fn signal(&self) {
        let one: u64 = 1;
        // SAFETY: writes 8 bytes from a valid u64 to our eventfd.
        unsafe { libc::write(self.0.as_raw_fd(), (&one as *const u64).cast(), 8) };
    }

    /// Reset the signal (non-blocking; a no-op when not signalled).
    pub fn clear(&self) {
        let mut v: u64 = 0;
        // SAFETY: reads 8 bytes into a valid u64 from our non-blocking eventfd.
        unsafe { libc::read(self.0.as_raw_fd(), (&mut v as *mut u64).cast(), 8) };
    }

    /// The fd to add to a `poll` set (readable while signalled).
    pub fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    /// A pollfd for this handle, to put next to a thread's own fds.
    pub fn pollfd(&self) -> libc::pollfd {
        libc::pollfd { fd: self.fd(), events: libc::POLLIN, revents: 0 }
    }

    /// Sleep until signalled or `timeout` passes (None: no limit). True when
    /// signalled; the signal is cleared.
    pub fn wait(&self, timeout: Option<Duration>) -> bool {
        let mut p = self.pollfd();
        // SAFETY: one valid pollfd for the duration of the call.
        let r = unsafe { libc::poll(&mut p, 1, poll_ms(timeout)) };
        if r > 0 {
            self.clear();
            true
        } else {
            false
        }
    }
}

/// A `poll` timeout in milliseconds (-1 = no limit); rounds up so a short wait
/// never turns into a busy loop.
pub fn poll_ms(timeout: Option<Duration>) -> i32 {
    timeout.map_or(-1, |t| t.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;
    use std::time::Instant;

    fn ready(w: &Wake) -> bool {
        let mut p = w.pollfd();
        // SAFETY: one valid pollfd.
        unsafe { libc::poll(&mut p, 1, 0) > 0 }
    }

    #[test]
    fn signal_and_clear() {
        let w = Wake::new().unwrap();
        assert!(!ready(&w));
        w.signal();
        w.signal();
        assert!(ready(&w));
        w.clear(); // one clear resets any number of signals
        assert!(!ready(&w));
        w.clear(); // clearing when not signalled doesn't block
        assert!(!ready(&w));
    }

    #[test]
    fn wait_times_out_or_wakes() {
        let w = Arc::new(Wake::new().unwrap());
        assert!(!w.wait(Some(Duration::from_millis(10))));
        let w2 = w.clone();
        let t = Instant::now();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            w2.signal();
        });
        assert!(w.wait(Some(Duration::from_secs(5))));
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(!ready(&w), "wait clears the signal");
        h.join().unwrap();
    }

    #[test]
    fn poll_timeouts() {
        assert_eq!(poll_ms(None), -1);
        assert_eq!(poll_ms(Some(Duration::ZERO)), 0);
        assert_eq!(poll_ms(Some(Duration::from_micros(1))), 1);
        assert_eq!(poll_ms(Some(Duration::from_secs(2))), 2000);
    }
}
