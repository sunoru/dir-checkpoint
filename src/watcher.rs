use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{SendError, Sender},
    },
    time::Duration,
};

use crate::{Change, Checkpoint, backend, diff::UnknownReason, error::Result};

/// Watches a directory for changes.
///
/// A watcher holds on to whatever the platform needs to observe a directory, so that opening it
/// once tells you up front whether watching is possible at all and the cost is not paid again by
/// every [`Watcher::checkpoint`] and [`Watcher::watch`].
#[derive(Debug)]
pub struct Watcher {
    pub(crate) path: PathBuf,
    pub(crate) inner: backend::WatcherInner,
}

impl Watcher {
    /// The directory being watched, as an absolute path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Something a [`Watch`] observed.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Event {
    /// A file under the watched directory changed.
    Change(Change),

    /// The watch lost track of the directory and the changes it reported so far are no longer a
    /// complete account of what happened.
    ///
    /// This is not an error: it is what a platform reports when its change log has been recycled
    /// or replaced while the watch was running (which a slow consumer can cause). The stream ends
    /// here; call [`Watch::resync`] to rescan the directory and pick the watch back up, knowing
    /// that whatever happened in between has to be recovered some other way.
    Desynced { reason: UnknownReason },
}

/// A stream of the changes to a directory, as they happen.
///
/// The iterator blocks until there is something to report, so it is usually driven on a thread of
/// its own; [`Watch::stopper`] is what ends it from the outside. It is `Send`, and
/// [`Watch::send_to`] is there for the common case of pumping it into a channel.
///
/// The stream is *at least once*: a change is never missed, but a change that happens while the
/// watch is starting up, or one that a resumed watch replays across the seam, may be reported
/// twice.
#[derive(Debug)]
pub struct Watch {
    pub(crate) inner: backend::WatchIter,
}

impl Iterator for Watch {
    type Item = Result<Event>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }
}

impl Watch {
    /// A checkpoint of everything the watch has reported so far.
    ///
    /// The watch already maintains the state a checkpoint is made of, so this does not touch the
    /// file system. Persist it and hand it to [`Watcher::watch_since`] later to carry on from
    /// exactly here, which is how a watch survives a restart without missing anything.
    pub fn checkpoint(&self) -> Checkpoint {
        self.inner.checkpoint()
    }

    /// Rescans the directory and restarts the stream from now.
    ///
    /// Only useful after an [`Event::Desynced`]: the changes that happened in the meantime are
    /// gone, so compare against the last checkpoint you kept if you need to know what they were.
    pub fn resync(&mut self) -> Result<()> {
        self.inner.resync()
    }

    /// A handle that ends this watch, usable from another thread.
    pub fn stopper(&self) -> Stopper {
        Stopper(self.inner.stop())
    }

    /// How long the watch waits before it looks for new changes again.
    ///
    /// This bounds how late a change can be reported, and how long [`Stopper::stop`] takes to be
    /// noticed. Defaults to 100ms.
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.inner.set_poll_interval(interval);
        self
    }

    /// Sends every event to `tx` until the watch is stopped or the receiver is dropped.
    pub fn send_to(
        self,
        tx: &Sender<Result<Event>>,
    ) -> std::result::Result<(), SendError<Result<Event>>> {
        for event in self {
            tx.send(event)?;
        }
        Ok(())
    }
}

/// Ends a [`Watch`].
///
/// Stopping is not immediate: the watch notices at the end of its current poll, see
/// [`Watch::with_poll_interval`].
#[derive(Debug, Clone)]
pub struct Stopper(Arc<Stop>);

impl Stopper {
    /// Ends the watch. Doing this more than once is harmless.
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
    /// Waits up to `timeout`, returning `false` if the watch has been stopped meanwhile.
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

    use std::thread;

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
