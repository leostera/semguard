//! Asking the server: a [`Client`] of the one running, and the [`Launcher`] that finds it
//! or starts it, as `xvp` finds `xvpd`.

use std::fs::OpenOptions;
use std::io::{self, BufReader};
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use semguard_cache::Home;
use semguard_check::Violation;
use serde::de::DeserializeOwned;

use crate::build::Build;
use crate::jsonrpc::{self, ErrorObject, Outcome, Request, Response, V2};
use crate::lock::{Holder, ServerLock};
use crate::protocol::{
    About, CHECK_DIAGNOSTICS, CHECK_FAILED, Call, CheckFailed, CheckParams, Checked, Diagnostics,
    Reply, Status,
};

/// How long a server may take to answer once started, or a server holding the lock to
/// start answering, before the client checks in its own process.
pub const START_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a server may take to say who it is: it answers on a thread of its own, even
/// while it checks.
const ABOUT_TIMEOUT: Duration = Duration::from_secs(2);
/// How often a client looks for a server starting.
const POLL_INTERVAL: Duration = Duration::from_millis(5);
/// The log is started again when a server starts and it's larger than this.
const LOG_LIMIT: u64 = 8 * 1024 * 1024;

/// Asking the server failed. The check didn't: the client checks in its own process.
#[derive(Debug, thiserror::Error)]
pub enum CallError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("the server answered {}: {}", .0.code, .0.message)]
    Server(ErrorObject),
    #[error("the server's answer isn't one: {0}")]
    Protocol(String),
    #[error("the server {0}")]
    Died(String),
    #[error("no server answered in {}s", START_TIMEOUT.as_secs())]
    NoAnswer,
}

/// A check that failed in the server as it would have in the client's process: a broken
/// rule, an unreadable manifest. Its causes are its sources, in order.
#[derive(Debug)]
pub struct CheckFailure {
    message: String,
    cause: Option<Box<CheckFailure>>,
}

impl CheckFailure {
    fn new(message: String, causes: Vec<String>) -> Self {
        let cause = causes.into_iter().rev().fold(None, |cause, message| {
            Some(Box::new(Self { message, cause }))
        });
        Self { message, cause }
    }
}

impl std::fmt::Display for CheckFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CheckFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause
            .as_deref()
            .map(|cause| cause as &(dyn std::error::Error + 'static))
    }
}

/// A connection to the running server.
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
}

type Receive<'a> = dyn FnMut(&[Violation]) + 'a;

impl Client {
    /// Connects to the server running for `home`, if one answers on its socket.
    ///
    /// # Errors
    /// If none does.
    pub fn connect(home: &Home) -> io::Result<Self> {
        let writer = UnixStream::connect(home.server_socket())?;
        // Smaller buffers only make a large report slower to read.
        let _ = jsonrpc::buffer(&writer);
        Ok(Self {
            reader: BufReader::with_capacity(jsonrpc::BUFFER, writer.try_clone()?),
            writer,
            next_id: 1,
        })
    }

    fn call<T: DeserializeOwned>(&mut self, call: Call) -> Result<T, CallError> {
        self.call_with(call, None)
    }

    fn call_with<T: DeserializeOwned>(
        &mut self,
        call: Call,
        mut receive: Option<&mut Receive<'_>>,
    ) -> Result<T, CallError> {
        let id = self.next_id;
        self.next_id += 1;
        jsonrpc::write(
            &mut self.writer,
            &Request {
                jsonrpc: V2,
                id,
                call,
            },
        )?;
        let response = loop {
            let frame: Response = jsonrpc::read_response(&mut self.reader)?
                .ok_or_else(|| CallError::Died("closed the connection".to_owned()))?;
            if frame.method.is_none() {
                break frame;
            }
            let Some(receive) = receive.as_deref_mut() else {
                return Err(CallError::Protocol("unexpected notification".to_owned()));
            };
            receive(&diagnostics(frame, id)?);
        };
        if response.id != Some(id) {
            return Err(CallError::Protocol(format!(
                "answered request {:?}, not {id}",
                response.id
            )));
        }
        match response.outcome() {
            Outcome::Result(result) => serde_json::from_str(result.get())
                .map_err(|err| CallError::Protocol(err.to_string())),
            Outcome::Error(error) => Err(CallError::Server(error)),
        }
    }

    /// Which server this is.
    ///
    /// # Errors
    /// If it doesn't answer.
    pub fn about(&mut self) -> Result<About, CallError> {
        self.writer.set_read_timeout(Some(ABOUT_TIMEOUT))?;
        let about = self.call(Call::About);
        self.writer.set_read_timeout(None)?;
        about
    }

    /// Checks the project at `root`: the report in the form `T` reads it, or the check's
    /// own error.
    ///
    /// # Errors
    /// If the server doesn't answer; the check didn't fail, it's to be done elsewhere.
    pub fn check<T: Reply>(&mut self, root: &Path) -> Result<Result<T, CheckFailure>, CallError> {
        self.check_with(root, None)
    }

    /// Checks as [`Self::check`], receiving newly found diagnostics while it runs.
    /// A reused report may arrive without any diagnostic notifications.
    ///
    /// # Errors
    /// As [`Self::check`]; an error may arrive after some diagnostics.
    pub fn check_streaming(
        &mut self,
        root: &Path,
        receive: &mut dyn FnMut(&[Violation]),
    ) -> Result<Result<Checked, CheckFailure>, CallError> {
        self.check_with(root, Some(receive))
    }

    fn check_with<T: Reply>(
        &mut self,
        root: &Path,
        receive: Option<&mut Receive<'_>>,
    ) -> Result<Result<T, CheckFailure>, CallError> {
        let root = std::path::absolute(root)?;
        let rust_analyzer = semguard_cache::rust_analyzer_from_env();
        let scip_typescript = semguard_cache::scip_typescript_from_env();
        let call = Call::Check(CheckParams {
            root,
            rust_analyzer,
            scip_typescript,
            form: T::FORM,
            stream: receive.is_some(),
        });
        match self.call_with(call, receive) {
            Ok(checked) => Ok(Ok(checked)),
            Err(CallError::Server(error)) if error.code == CHECK_FAILED => {
                let failed: CheckFailed = serde_json::from_value(error.data).unwrap_or_default();
                Ok(Err(CheckFailure::new(error.message, failed.causes)))
            }
            Err(err) => Err(err),
        }
    }

    /// What the server keeps.
    ///
    /// # Errors
    /// If it doesn't answer.
    pub fn status(&mut self) -> Result<Status, CallError> {
        self.call(Call::Status)
    }

    /// Stops the server, once it has answered.
    ///
    /// # Errors
    /// If it doesn't answer.
    pub fn stop(&mut self) -> Result<(), CallError> {
        self.call(Call::Stop)
    }
}

fn diagnostics(frame: Response, request: u64) -> Result<Vec<Violation>, CallError> {
    let invalid = |message: &str| CallError::Protocol(message.to_owned());
    let (None, Some(CHECK_DIAGNOSTICS), Some(params)) =
        (frame.id, frame.method.as_deref(), frame.params)
    else {
        return Err(invalid("invalid diagnostics notification"));
    };
    let diagnostics: Diagnostics<Vec<Violation>> =
        serde_json::from_str(params.get()).map_err(|err| CallError::Protocol(err.to_string()))?;
    if diagnostics.request != request {
        return Err(invalid("diagnostics for a different request"));
    }
    Ok(diagnostics.violations)
}

/// Finds the server of this build, or starts it.
pub struct Launcher<'a> {
    home: &'a Home,
}

impl<'a> Launcher<'a> {
    #[must_use]
    pub const fn new(home: &'a Home) -> Self {
        Self { home }
    }

    /// A client of the server of this process's build: the one running, or one started.
    /// A server of another build is asked to stop, and one of this build started once it
    /// has. One that holds the lock without answering for [`START_TIMEOUT`] is sent
    /// SIGTERM, if it still holds the lock then.
    ///
    /// # Errors
    /// If no server of this build answers in [`START_TIMEOUT`].
    pub fn connect(&self) -> Result<Client, CallError> {
        let ours = Build::current()?;
        let deadline = Instant::now() + START_TIMEOUT;
        let mut started: Option<Child> = None;
        let mut stopped = false;
        loop {
            match self.ask() {
                Ok((client, about)) if about.build == ours => return Ok(client),
                Ok((mut client, _)) if !stopped => {
                    stopped = true;
                    let _ = client.stop();
                }
                _ => {}
            }
            let holder = ServerLock::holder(self.home);
            match &mut started {
                Some(child) => {
                    if let Some(status) = child.try_wait()?
                        && !status.success()
                    {
                        return Err(CallError::Died(died(status)));
                    }
                }
                None if holder == Holder::Free => started = Some(self.start()?),
                None => {}
            }
            if Instant::now() >= deadline {
                if let Holder::Held(Some(pid)) = holder {
                    self.terminate(pid);
                }
                return Err(CallError::NoAnswer);
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    /// The server answering on the socket, and who it is.
    fn ask(&self) -> Result<(Client, About), CallError> {
        let mut client = Client::connect(self.home)?;
        let about = client.about()?;
        Ok((client, about))
    }

    /// Starts `semguard server` for this home, out of the caller's process group so a
    /// terminal's Ctrl-C doesn't stop it, with its stderr in the home's log.
    fn start(&self) -> io::Result<Child> {
        std::fs::create_dir_all(self.home.root())?;
        let path = self.home.server_log();
        let too_long = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > LOG_LIMIT);
        let log = OpenOptions::new()
            .create(true)
            .append(!too_long)
            .write(true)
            .truncate(too_long)
            .mode(0o600)
            .open(&path)?;
        Command::new(std::env::current_exe()?)
            .arg("server")
            .env("SEMGUARD_HOME", self.home.root())
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .process_group(0)
            .spawn()
    }

    /// SIGTERM to the server `pid`, if it still holds the lock.
    fn terminate(&self, pid: u32) {
        if ServerLock::holder(self.home) == Holder::Held(Some(pid)) {
            let _ = Command::new("/bin/kill")
                .arg(pid.to_string())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn died(status: ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt as _;
    match (status.signal(), status.code()) {
        (Some(signal), _) => format!("it started was killed by signal {signal}"),
        (None, Some(code)) => format!("it started exited with {code}"),
        (None, None) => format!("it started ended: {status}"),
    }
}
