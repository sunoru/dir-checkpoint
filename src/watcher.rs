use std::{
    ops::ControlFlow,
    path::Path,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::{Change, Checkpoint, Error, backend, diff::UnknownReason, error::Result};

/// Watches a directory and reports the changes to it as they happen.
///
/// A watcher is the stream itself: it starts recording when it is opened and yields one
/// [`WatcherEvent`] per change from there on. [`Iterator::next`] blocks until there is something to
/// report, so a watcher is usually either driven on a thread of its own or handed to
/// [`Watcher::spawn`]. It is `Send`, and [`Watcher::stopper`] is what ends it from the outside.
///
/// The stream is *at least once*: a change is never missed, but a change that happens while the
/// watcher is starting up, or one that a resumed watcher replays across the seam, may be reported
/// twice.
///
/// # Taking a checkpoint while watching
///
/// [`Watcher::checkpoint`] hands out the point the caller has been told about, which
/// [`Watcher::open_since`] can pick back up later. It needs `&self`, so it cannot be called from
/// inside a `for` loop over the watcher — the loop holds the watcher mutably borrowed. Drive the
/// stream with `while let` instead:
///
/// ```no_run
/// # use dir_checkpoint::{Watcher, WatcherEvent};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut watcher = Watcher::open("some/dir")?;
/// while let Some(event) = watcher.next() {
///     match event? {
///         WatcherEvent::Change(change) => println!("{}", change.path.display()),
///         WatcherEvent::Desynced { .. } => println!("lost track, rescanned"),
///     }
///     std::fs::write("resume.ckpt", watcher.checkpoint().to_bytes())?;
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Watcher {
    pub(crate) inner: backend::WatcherInner,
}

impl Watcher {
    /// Opens a watcher on the directory at `path`, reporting the changes from this moment on.
    ///
    /// The directory is scanned once here, so that the changes that follow can be turned into
    /// paths.
    ///
    /// # Platform-specific behavior
    /// - **Linux**: unimplemented yet.
    /// - **Windows**: requires administrator privileges to open the volume handle for USN journal
    ///   access. If the USN journal does not exist, it will be automatically created. This is a
    ///   persistent operation on the volume and may affect other software that interacts with it.
    ///   See [`Watcher::open_if_journal_exists`] if you want to avoid such behavior.
    /// - **macOS**: unimplemented yet.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            inner: backend::WatcherInner::open(path)?,
        })
    }

    /// Opens a watcher that reports the changes since `since` first, and then the ones that keep
    /// happening.
    ///
    /// Nothing is missed between the moment `since` was taken and the moment the watcher is
    /// opened, which is what makes a watch resumable across restarts: persist
    /// [`Watcher::checkpoint`] and hand it back here. Nothing is scanned either, since `since`
    /// already describes the directory.
    ///
    /// If the platform can no longer reach back to `since`, the directory is rescanned and the
    /// first event is [`WatcherEvent::Desynced`] instead of an error.
    ///
    /// The platform-specific behavior of [`Watcher::open`] applies here as well.
    pub fn open_since(path: impl AsRef<Path>, since: &Checkpoint) -> Result<Self> {
        Ok(Self {
            inner: backend::WatcherInner::open_since(path, since)?,
        })
    }

    /// A checkpoint of everything the watcher has reported so far.
    ///
    /// The watcher already maintains the state a checkpoint is made of, so this does not touch the
    /// file system. Hand it to [`Watcher::open_since`] later to carry on from exactly here.
    pub fn checkpoint(&self) -> Checkpoint {
        self.inner.checkpoint()
    }

    /// A handle that ends this watcher, usable from another thread.
    pub fn stopper(&self) -> Stopper {
        Stopper(self.inner.stop())
    }

    /// How long the watcher waits before it looks for new changes again.
    ///
    /// This bounds how late a change can be reported, and how long [`Stopper::stop`] takes to be
    /// noticed. Defaults to 100ms.
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.inner.set_poll_interval(interval);
        self
    }

    /// Drives the watcher on a background thread, passing every event to `handler`.
    ///
    /// The handler runs on that thread, so it has to be `Send + 'static`; share what it needs to
    /// touch through an [`Arc`]. Returning [`ControlFlow::Break`] ends the watch.
    ///
    /// # Panics
    /// Panics if the thread cannot be created, like [`std::thread::spawn`] does.
    pub fn spawn(
        self,
        mut handler: impl FnMut(Result<WatcherEvent>) -> ControlFlow<()> + Send + 'static,
    ) -> WatchHandle {
        let stopper = self.stopper();
        let join = thread::Builder::new()
            .name("dir-checkpoint-watch".to_owned())
            .spawn(move || {
                let mut watcher = self;
                for event in watcher.by_ref() {
                    if handler(event).is_break() {
                        break;
                    }
                }
                watcher
            })
            .expect("failed to spawn the watch thread");
        WatchHandle {
            stopper,
            join: Some(join),
        }
    }
}

impl Iterator for Watcher {
    type Item = Result<WatcherEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }
}

/// Something a [`Watcher`] observed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Hash))]
pub enum WatcherEvent {
    /// A file under the watched directory changed.
    Change(Change),

    /// The watcher lost track of the directory, and the changes it reported before this are no
    /// longer a complete account of what happened.
    ///
    /// This is not an error: it is what a platform reports when its change log has been recycled
    /// or replaced while the watch was running, which a slow consumer can cause. The watcher has
    /// already rescanned the directory and carries on from here, so what is left to recover is the
    /// gap — compare the last checkpoint you kept against a fresh one if you need to know what was
    /// in it.
    Desynced { reason: UnknownReason },
}

/// A [`Watcher`] running on a background thread, see [`Watcher::spawn`].
///
/// Dropping the handle stops the watcher but does not wait for its thread, which finishes within
/// one poll interval. Use [`WatchHandle::stop`] to wait for it and get the checkpoint back.
#[derive(Debug)]
pub struct WatchHandle {
    stopper: Stopper,
    join: Option<JoinHandle<Watcher>>,
}

impl WatchHandle {
    /// Stops the watcher, waits for its thread, and returns the point it got to.
    ///
    /// # Errors
    /// Returns [`Error::WatchPanicked`] if the handler panicked, in which case the checkpoint is
    /// lost along with the thread.
    pub fn stop(mut self) -> Result<Checkpoint> {
        self.stopper.stop();
        let join = self
            .join
            .take()
            .expect("the join handle is only taken by `stop`, which consumes the handle");
        match join.join() {
            Ok(watcher) => Ok(watcher.checkpoint()),
            Err(_) => Err(Error::WatchPanicked),
        }
    }

    /// A handle that ends the watcher, usable from another thread.
    pub fn stopper(&self) -> Stopper {
        self.stopper.clone()
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        // Signal only. Joining here could block for as long as the handler takes, and a `Drop`
        // that hangs is worse than a thread that outlives its handle by one poll interval.
        self.stopper.stop();
    }
}

/// Ends a [`Watcher`].
///
/// Stopping is not immediate: the watcher notices at the end of its current poll, see
/// [`Watcher::with_poll_interval`].
#[derive(Debug, Clone)]
pub struct Stopper(Arc<Stop>);

impl Stopper {
    /// Ends the watcher. Doing this more than once is harmless.
    pub fn stop(&self) {
        self.0.stop();
    }

    pub fn is_stopped(&self) -> bool {
        self.0.is_stopped()
    }
}

/// The shared half of a [`Stopper`], which is also what a backend parks on between polls.
#[derive(Debug, Default)]
pub(crate) struct Stop {
    stopped: Mutex<bool>,
    condvar: Condvar,
}

impl Stop {
    /// Waits up to `timeout`, returning `false` if the watcher has been stopped meanwhile.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        // A poisoned lock only means some other thread panicked while holding a `bool`, which
        // tells us nothing we cannot recover from.
        let stopped = self.stopped.lock().unwrap_or_else(|err| err.into_inner());
        if *stopped {
            return false;
        }
        let (stopped, _) = self
            .condvar
            .wait_timeout(stopped, timeout)
            .unwrap_or_else(|err| err.into_inner());
        !*stopped
    }

    pub(crate) fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn stop(&self) {
        let mut stopped = self.stopped.lock().unwrap_or_else(|err| err.into_inner());
        *stopped = true;
        self.condvar.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_returns_early_when_stopped() {
        let stop = Arc::new(Stop::default());
        assert!(!stop.is_stopped());

        let stopper = Stopper(stop.clone());
        thread::spawn(move || stopper.stop());

        // Would block for an hour if the stop were not noticed.
        assert!(!stop.wait(Duration::from_secs(3600)));
        assert!(stop.is_stopped());
    }

    #[test]
    fn wait_returns_true_on_timeout() {
        let stop = Stop::default();
        assert!(stop.wait(Duration::from_millis(1)));
        assert!(!stop.is_stopped());
    }

    #[test]
    fn stopping_twice_is_harmless() {
        let stop = Arc::new(Stop::default());
        let stopper = Stopper(stop);
        stopper.stop();
        stopper.stop();
        assert!(stopper.is_stopped());
    }
}
