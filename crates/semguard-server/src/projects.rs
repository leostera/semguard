//! The projects the server keeps: each one's last report and what it was computed from,
//! and a watcher that checks it again when something under it changes (RFD0002,
//! "Lifecycle").

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use rustc_hash::FxHashMap;
use semguard_cache::{Home, Inputs, Memories};
use semguard_check::{CacheMode, OnViolations};

use crate::log::log;
use crate::protocol::{Answer, Answered, Form, ProjectStatus, Serialized};
use crate::watch::{Change, Watcher};

/// How long after the last change seen a project is checked again: an editor saving, or
/// an agent writing a few files, is one change.
const SETTLE: Duration = Duration::from_millis(50);

/// External type indexers the client environment provides.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub rust_analyzer: Option<PathBuf>,
    pub scip_typescript: Option<PathBuf>,
}

/// Every project the server has been asked to check, by root.
pub struct Projects {
    home: Home,
    by_root: Mutex<FxHashMap<PathBuf, Arc<Project>>>,
}

struct Project {
    root: PathBuf,
    state: Mutex<State>,
    /// Signalled when a check of the project ends.
    done: Condvar,
    /// `None` if the root can't be watched; it's still checked, when asked.
    watcher: OnceLock<Option<Watcher>>,
    /// The rust-analyzer the last client to ask would run: the watcher's checks run it too.
    rust_analyzer: Mutex<Option<PathBuf>>,
    /// The `scip-typescript` the last client to ask would run: the watcher's checks run it too.
    scip_typescript: Mutex<Option<PathBuf>>,
    /// What its checks read and computed, kept for the next: one after an edit reads
    /// from disk only what changed (RFD0019).
    memory: Arc<Memories>,
}

#[derive(Default)]
struct State {
    /// Whether a check of the project is in progress; requests wait for it.
    checking: bool,
    kept: Option<Arc<Kept>>,
    /// The form the last client wanted the report in, which a check the watcher starts
    /// prepares.
    wanted: Form,
    /// The project as the last check opened it, while what opening it read holds.
    opened: Option<Opened>,
    checks: u64,
    reused: u64,
}

/// Why a project has no report.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// The check failed, as it would have in a process of its own.
    #[error(transparent)]
    Check(#[from] semguard_check::Error),
    /// Its report couldn't be serialized.
    #[error("serializing the report: {0}")]
    Serialize(#[from] serde_json::Error),
}

/// A report, serialized in each form a client wanted it in, and what it was computed from.
struct Kept {
    report: semguard_check::Report,
    serialized: OnceLock<Serialized>,
    json: OnceLock<Serialized>,
    inputs: Inputs,
    at: Instant,
}

impl Kept {
    fn new(report: semguard_check::Report, inputs: Inputs) -> Self {
        Self {
            report,
            serialized: OnceLock::new(),
            json: OnceLock::new(),
            inputs,
            at: Instant::now(),
        }
    }

    /// The report in `form`, serialized once for every client that wants it so.
    fn form(&self, form: Form) -> serde_json::Result<Serialized> {
        let made = match form {
            Form::Report => &self.serialized,
            Form::Json => &self.json,
        };
        if let Some(serialized) = made.get() {
            return Ok(serialized.clone());
        }
        let serialized = Serialized::in_form(&self.report, form)?;
        Ok(made.get_or_init(|| serialized).clone())
    }

    /// The answer to a request that started at `started` and waited `waited`: `kept` in
    /// `form`.
    fn answered(
        &self,
        form: Form,
        answer: Answer,
        waited: Duration,
        started: Instant,
    ) -> Result<Answered, CheckError> {
        let report = self.form(form)?;
        Ok(Answered {
            report,
            passed: self.report.passed(),
            answer,
            waited,
            took: started.elapsed(),
        })
    }
}

/// A project opened, and what opening it read: its configuration, its rules and their
/// library, and its baseline. Parsing its rules is most of opening it, and they change
/// far less often than what they check.
struct Opened {
    project: semguard_check::Project,
    inputs: Inputs,
}

impl Opened {
    fn open(root: &Path) -> Result<Self, semguard_check::Error> {
        let inputs = Inputs::new();
        let project = semguard_check::Project::open(root, &inputs)?;
        Ok(Self { project, inputs })
    }

    /// Whether nothing opening it read changed: opening it again would open it as it is.
    fn holds(&self) -> bool {
        self.inputs.changed().is_none()
    }
}

/// Who asked for a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    Client,
    /// The watcher, after a change.
    Watcher,
}

impl By {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Watcher => "watcher",
        }
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Projects {
    pub fn new(home: Home) -> Self {
        Self {
            home,
            by_root: Mutex::default(),
        }
    }

    /// The report of the project at `root`, an absolute path: the one kept if nothing it
    /// was computed from changed, else a new one.
    ///
    /// # Errors
    /// As checking the project in a process of its own.
    pub fn check(
        &self,
        root: &Path,
        tools: Tools,
        form: Form,
        emit: Option<&OnViolations<'_>>,
    ) -> Result<Answered, CheckError> {
        let project = Arc::clone(
            locked(&self.by_root)
                .entry(root.to_path_buf())
                .or_insert_with(|| Arc::new(Project::new(root))),
        );
        *locked(&project.rust_analyzer) = tools.rust_analyzer;
        *locked(&project.scip_typescript) = tools.scip_typescript;
        let checked = project.check(&self.home, By::Client, Some(form), emit);
        if checked.is_ok() && project.watchable() {
            Project::watch(&project, &self.home);
        } else if !project.watchable() && project.watcher.get().is_none() {
            let mut by_root = locked(&self.by_root);
            if by_root
                .get(root)
                .is_some_and(|existing| Arc::ptr_eq(existing, &project))
            {
                by_root.remove(root);
            }
        }
        checked
    }

    /// What the server keeps, by root.
    pub fn status(&self) -> Vec<ProjectStatus> {
        let projects: Vec<Arc<Project>> = locked(&self.by_root).values().cloned().collect();
        let mut status: Vec<ProjectStatus> = projects.iter().map(|p| p.status()).collect();
        status.sort_by(|a, b| a.root.cmp(&b.root));
        status
    }
}

/// Marks a project as being checked, until dropped: a check that panics still lets the
/// requests waiting for it go on.
struct Checking<'a>(&'a Project);

impl Drop for Checking<'_> {
    fn drop(&mut self) {
        locked(&self.0.state).checking = false;
        self.0.done.notify_all();
    }
}

impl Project {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            state: Mutex::default(),
            done: Condvar::new(),
            watcher: OnceLock::new(),
            rust_analyzer: Mutex::new(None),
            scip_typescript: Mutex::new(None),
            memory: Arc::default(),
        }
    }

    /// Answers a check of the project: for a client, with the report in the form it wants;
    /// for the watcher (no `form`), in the form the last client wanted, ready for the next.
    fn check(
        &self,
        home: &Home,
        by: By,
        form: Option<Form>,
        emit: Option<&OnViolations<'_>>,
    ) -> Result<Answered, CheckError> {
        let started = Instant::now();
        let mut state = locked(&self.state);
        let form = form.unwrap_or(state.wanted);
        state.wanted = form;
        while state.checking {
            state = self
                .done
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let waited = started.elapsed();
        // A check that reused the project opened didn't read its configuration, so the
        // report holds only if the project does too.
        if let Some(kept) = &state.kept
            && state.opened.as_ref().is_some_and(Opened::holds)
            && kept.inputs.changed().is_none()
        {
            let kept = Arc::clone(kept);
            if by == By::Client {
                state.reused += 1;
            }
            drop(state);
            let answered = kept.answered(form, Answer::Reused, waited, started);
            if by == By::Client {
                log(format_args!(
                    "check root={} answer=reused took_ms={} waited_ms={}",
                    self.root.display(),
                    started.elapsed().as_millis(),
                    waited.as_millis()
                ));
            }
            return answered;
        }
        state.checking = true;
        // What the last check listed of the project, and the next one needn't list again.
        let inputs = state
            .kept
            .as_ref()
            .map_or_else(Inputs::new, |kept| Inputs::after(&kept.inputs));
        let mut opened = state.opened.take().filter(Opened::holds);
        drop(state);
        let checking = Checking(self);

        let kept = self
            .run(&mut opened, home, &inputs, emit)
            .map(|report| Arc::new(Kept::new(report, inputs)));
        let mut state = locked(&self.state);
        state.checks += 1;
        state.opened = opened;
        state.kept = kept.as_ref().ok().map(Arc::clone);
        drop(state);
        // In the form asked for before the requests waiting for this check reuse it.
        let answered = kept
            .map_err(CheckError::from)
            .and_then(|kept| kept.answered(form, Answer::Checked, waited, started));
        drop(checking);
        log(format_args!(
            "check root={} answer=checked by={} took_ms={} waited_ms={} ok={}",
            self.root.display(),
            by.as_str(),
            started.elapsed().as_millis(),
            waited.as_millis(),
            answered.is_ok()
        ));
        answered
    }

    /// Checks the project as `opened` holds it, or as it opens now if it holds none, and
    /// leaves there the project it checked.
    fn run(
        &self,
        opened: &mut Option<Opened>,
        home: &Home,
        inputs: &Inputs,
        emit: Option<&OnViolations<'_>>,
    ) -> Result<semguard_check::Report, semguard_check::Error> {
        let project = match opened.take() {
            Some(project) => project,
            None => Opened::open(&self.root)?,
        };
        let project = &mut opened.insert(project).project;
        project
            .rust_analyzer
            .clone_from(&locked(&self.rust_analyzer));
        project
            .scip_typescript
            .clone_from(&locked(&self.scip_typescript));
        project.memory = Some(Arc::clone(&self.memory));
        project.check_with(&CacheMode::Home(home.clone()), inputs, emit)
    }

    fn watchable(&self) -> bool {
        let is_project = semguard_check::project_root(&self.root).is_some();
        locked(&self.state).kept.as_ref().is_some_and(|kept| {
            let f = &kept.report.files;
            is_project || f.by_stat + f.by_content + f.computed > 0
        })
    }

    fn status(&self) -> ProjectStatus {
        let state = locked(&self.state);
        ProjectStatus {
            root: self.root.clone(),
            inputs: state.kept.as_ref().map(|kept| kept.inputs.len()),
            checked_ago: state.kept.as_ref().map(|kept| kept.at.elapsed()),
            checks: state.checks,
            reused: state.reused,
            watching: self.watcher.get().is_some_and(Option::is_some),
        }
    }

    /// Starts watching the project, if it isn't watched yet: a change under its root (but
    /// `target/` and `.git/`) checks it again once changes settle. The watcher only starts
    /// work early; a report is reused only once its inputs are looked at again.
    fn watch(project: &Arc<Self>, home: &Home) {
        project.watcher.get_or_init(|| {
            let watcher = watch(Arc::downgrade(project), home.clone());
            if let Err(err) = &watcher {
                log(format_args!(
                    "watch root={} error={err}",
                    project.root.display()
                ));
            }
            watcher.ok()
        });
    }
}

fn watch(project: Weak<Project>, home: Home) -> std::io::Result<Watcher> {
    let root = project
        .upgrade()
        .map_or_else(PathBuf::new, |project| project.root.clone());
    // Events name paths resolved (`/private/var`, not `/var`).
    let resolved = std::fs::canonicalize(&root).unwrap_or(root);
    let ignored = [resolved.join("target"), resolved.join(".git")];
    let (sender, changes) = mpsc::channel::<()>();
    let watcher = Watcher::new(&resolved, move |change| {
        let relevant = match change {
            Change::At(path) => !ignored.iter().any(|dir| path.starts_with(dir)),
            // Changes lost may have been anywhere: check again.
            Change::Lost => true,
        };
        if relevant {
            let _ = sender.send(());
        }
    })?;
    std::thread::spawn(move || check_on_changes(&project, &home, &changes));
    Ok(watcher)
}

/// Checks the project each time changes settle, until it's gone.
fn check_on_changes(project: &Weak<Project>, home: &Home, changes: &mpsc::Receiver<()>) {
    while changes.recv().is_ok() {
        loop {
            match changes.recv_timeout(SETTLE) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let Some(project) = project.upgrade() else {
            return;
        };
        // A failed check is the client's to report, when it asks.
        let _ = project.check(home, By::Watcher, None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// The forms the report the project keeps was made in.
    fn made(project: &Project) -> Vec<Form> {
        let state = locked(&project.state);
        let kept = state.kept.as_ref().unwrap();
        let mut made = Vec::new();
        if kept.serialized.get().is_some() {
            made.push(Form::Report);
        }
        if kept.json.get().is_some() {
            made.push(Form::Json);
        }
        made
    }

    #[test]
    fn a_check_the_watcher_starts_prepares_the_form_the_last_client_wanted() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        write(&root, "Cargo.toml", "[package]\nname = \"demo\"\n");
        write(&root, "src/lib.rs", "pub fn f() {}\n");
        let home = Home::at(tmp.path().join("home"));
        let project = Project::new(&root);
        let checked =
            |by: By, form: Option<Form>| project.check(&home, by, form, None).unwrap().answer;

        assert_eq!(checked(By::Client, Some(Form::Json)), Answer::Checked);
        write(&root, "src/lib.rs", "pub fn f() {}\npub fn g() {}\n");
        assert_eq!(checked(By::Watcher, None), Answer::Checked);
        assert_eq!(made(&project), [Form::Json]);

        assert_eq!(checked(By::Client, Some(Form::Report)), Answer::Reused);
        write(&root, "src/lib.rs", "pub fn f() {}\n");
        assert_eq!(checked(By::Watcher, None), Answer::Checked);
        assert_eq!(made(&project), [Form::Report]);
        semguard_cache::flush();
    }
}
