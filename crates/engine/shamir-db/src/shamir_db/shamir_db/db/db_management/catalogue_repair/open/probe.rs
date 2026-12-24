//! Test seam: holds back the opening of one repository and reports every one
//! that finishes.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, Semaphore};

// Test-only registry, locked once per opened repository; never across `.await`.
static PROBES: Mutex<Vec<Arc<OpenProbe>>> = Mutex::new(Vec::new());

pub(crate) struct OpenProbe {
    /// The test's own directory: repositories elsewhere are not its concern.
    root: PathBuf,
    /// Directory name of the repository held back.
    held: String,
    release: Semaphore,
    finished: mpsc::UnboundedSender<(String, bool)>,
}

impl OpenProbe {
    /// The receiver yields `(directory name, opened)` in finishing order.
    pub(crate) fn install(
        root: &Path,
        held: &str,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<(String, bool)>) {
        let (finished, receiver) = mpsc::unbounded_channel();
        let probe = Arc::new(Self {
            root: root.to_path_buf(),
            held: held.to_string(),
            release: Semaphore::new(0),
            finished,
        });
        PROBES
            .lock()
            .expect("probe registry")
            .push(Arc::clone(&probe));
        (probe, receiver)
    }

    pub(crate) fn release(&self) {
        self.release.add_permits(1);
    }
}

fn probe_of(path: Option<&str>) -> Option<(Arc<OpenProbe>, String)> {
    let path = Path::new(path?);
    let name = path.file_name()?.to_str()?.to_string();
    let probes = PROBES.lock().expect("probe registry");
    let probe = probes.iter().find(|probe| path.starts_with(&probe.root))?;
    Some((Arc::clone(probe), name))
}

pub(super) async fn before(path: Option<&str>) {
    let Some((probe, name)) = probe_of(path) else {
        return;
    };
    if name == probe.held {
        probe
            .release
            .acquire()
            .await
            .expect("never closed")
            .forget();
    }
}

pub(super) fn finished(path: Option<&str>, opened: bool) {
    if let Some((probe, name)) = probe_of(path) {
        let _ = probe.finished.send((name, opened));
    }
}
