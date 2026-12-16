//! The server: it holds the home's lock, answers on its socket, and keeps the projects it's
//! asked to check (RFD0002).

use std::io::{self, BufReader};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use semguard_cache::Home;
use semguard_check::{OnViolations, Violation};
use serde_json::Value;

use crate::build::Build;
use crate::jsonrpc::{self, INTERNAL_ERROR, INVALID_REQUEST, Notification, Request, Response, V2};
use crate::lock::ServerLock;
use crate::log::log;
use crate::projects::{CheckError, Projects};
use crate::protocol::{
    About, CHECK_DIAGNOSTICS, CHECK_FAILED, Call, CheckFailed, Diagnostics, Status,
};

/// How long the server runs without a request.
pub const IDLE: Duration = Duration::from_mins(30);

/// Serializes diagnostic batches from parallel rules and files on one connection.
struct Progress<'a> {
    request: u64,
    socket: Mutex<Option<&'a UnixStream>>,
}

impl<'a> Progress<'a> {
    fn new(request: u64, socket: &'a UnixStream) -> Self {
        // A client that stopped reading must not stall the next check of this project.
        let _ = socket.set_write_timeout(Some(Duration::from_secs(5)));
        Self {
            request,
            socket: Mutex::new(Some(socket)),
        }
    }

    fn send(&self, violations: &[Violation]) {
        let mut writer = self.socket.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut socket) = *writer else { return };
        let message = Notification {
            jsonrpc: V2,
            method: CHECK_DIAGNOSTICS,
            params: Diagnostics {
                request: self.request,
                violations,
            },
        };
        if jsonrpc::write(&mut socket, &message).is_err() {
            // No successful completion after a partial stream. Keep the check itself.
            let _ = socket.shutdown(Shutdown::Both);
            *writer = None;
        }
    }
}

impl Drop for Progress<'_> {
    fn drop(&mut self) {
        if let Some(socket) = self
            .socket
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
        {
            let _ = socket.set_write_timeout(None);
        }
    }
}

struct Server {
    home: Home,
    about: About,
    started: Instant,
    projects: Projects,
    last_request: Mutex<Instant>,
}

/// Runs the server of `home` until it's stopped or idle for [`IDLE`], when the process
/// exits; `ready` is called once it answers. Returns at once if another server holds the
/// home's lock.
///
/// # Errors
/// If the lock can't be taken, or the socket can't be made.
pub fn serve(home: &Home, ready: impl FnOnce(&Path)) -> io::Result<()> {
    let Some(lock) = ServerLock::acquire(home)? else {
        log(format_args!("start: another server holds the lock"));
        return Ok(());
    };
    let socket = home.server_socket();
    // The lock is ours: a socket left behind is a dead server's.
    match std::fs::remove_file(&socket) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;

    let server = Arc::new(Server {
        home: home.clone(),
        about: About {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            build: Build::current()?,
            pid: std::process::id(),
            up: Duration::ZERO,
        },
        started: Instant::now(),
        projects: Projects::new(home.clone()),
        last_request: Mutex::new(Instant::now()),
    });
    log(format_args!(
        "start pid={} socket={}",
        server.about.pid,
        socket.display()
    ));
    ready(&socket);

    let idle = Arc::clone(&server);
    std::thread::spawn(move || idle.exit_when_idle());
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let server = Arc::clone(&server);
                std::thread::spawn(move || server.connection(stream));
            }
            Err(err) => log(format_args!("accept error={err}")),
        }
    }
    drop(lock);
    Ok(())
}

impl Server {
    fn about(&self) -> About {
        About {
            up: self.started.elapsed(),
            ..self.about.clone()
        }
    }

    fn connection(&self, stream: UnixStream) {
        if let Err(err) = jsonrpc::buffer(&stream) {
            log(format_args!("buffer error={err}"));
        }
        let Ok(read) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(read);
        let mut writer = stream;
        loop {
            let message: Value = match jsonrpc::read(&mut reader) {
                Ok(Some(message)) => message,
                Ok(None) => return,
                Err(err) => {
                    let response =
                        Response::failed(None, INVALID_REQUEST, err.to_string(), Value::Null);
                    let _ = jsonrpc::write(&mut writer, &response);
                    return;
                }
            };
            *self
                .last_request
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Instant::now();
            let id = message.get("id").and_then(Value::as_u64);
            let request = match serde_json::from_value::<Request<Call>>(message) {
                Ok(request) => request,
                Err(err) => {
                    let response =
                        Response::failed(id, INVALID_REQUEST, err.to_string(), Value::Null);
                    if jsonrpc::write(&mut writer, &response).is_err() {
                        return;
                    }
                    continue;
                }
            };
            let stop = matches!(request.call, Call::Stop);
            let response = self.answer(request, &writer);
            if jsonrpc::write(&mut writer, &response).is_err() {
                return;
            }
            if stop {
                self.exit("asked to stop");
            }
        }
    }

    fn answer(&self, request: Request<Call>, socket: &UnixStream) -> Response {
        let id = Some(request.id);
        match request.call {
            Call::About => Response::answering(id, &self.about()),
            Call::Status => Response::answering(
                id,
                &Status {
                    about: self.about(),
                    projects: self.projects.status(),
                },
            ),
            Call::Stop => Response::answering(id, &()),
            Call::Check(params) if params.root.is_relative() => Response::failed(
                id,
                INVALID_REQUEST,
                format!("the root {} isn't absolute", params.root.display()),
                Value::Null,
            ),
            Call::Check(params) => {
                let progress = params.stream.then(|| Progress::new(request.id, socket));
                let emit = |violations: &[Violation]| {
                    if let Some(progress) = &progress {
                        progress.send(violations);
                    }
                };
                let emit: Option<&OnViolations<'_>> = params.stream.then_some(&emit);
                match self.projects.check(
                    &params.root,
                    crate::projects::Tools {
                        rust_analyzer: params.rust_analyzer,
                        scip_typescript: params.scip_typescript,
                    },
                    params.form,
                    emit,
                ) {
                    Ok(answered) => Response::answering(id, &answered),
                    // The client checks in its own process, as if no server answered.
                    Err(CheckError::Serialize(err)) => {
                        Response::failed(id, INTERNAL_ERROR, err.to_string(), Value::Null)
                    }
                    Err(CheckError::Check(err)) => {
                        let mut causes = Vec::new();
                        let mut source = std::error::Error::source(&err);
                        while let Some(cause) = source {
                            causes.push(cause.to_string());
                            source = cause.source();
                        }
                        let data = serde_json::to_value(CheckFailed { causes }).unwrap_or_default();
                        Response::failed(id, CHECK_FAILED, err.to_string(), data)
                    }
                }
            }
        }
    }

    /// Exits once no request came for [`IDLE`].
    fn exit_when_idle(&self) {
        loop {
            let idle = self
                .last_request
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .elapsed();
            match IDLE.checked_sub(idle) {
                Some(left) if !left.is_zero() => std::thread::sleep(left),
                _ => self.exit("idle"),
            }
        }
    }

    /// Removes the socket, then exits, which releases the lock: a client that finds no
    /// socket finds the lock free, or about to be.
    fn exit(&self, why: &str) -> ! {
        let _ = std::fs::remove_file(self.home.server_socket());
        // What its checks kept, for the next process to read.
        semguard_cache::flush();
        log(format_args!("stop pid={} why={why:?}", self.about.pid));
        std::process::exit(0)
    }
}
