//! One window for all: a second `texpeek` hands its request (open a file,
//! show a source line) to the one already running, and exits.
//!
//! On Windows the first instance listens on a named pipe that only the
//! current user can open, one per session; elsewhere on a Unix socket in a
//! directory that only the user can enter, one per display. A request is a
//! few fields, each preceded by its length; the running instance answers
//! with one byte once it has taken the request.

use std::io;
use std::path::{Path, PathBuf};

use crate::editor::Editor;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// What another texpeek process asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// Bring the window to the front.
    Activate,
    /// Open a PDF.
    Open { pdf: PathBuf },
    /// Open a PDF if needed and show where line `line` of `tex` is.
    Forward {
        pdf: PathBuf,
        tex: PathBuf,
        line: u32,
    },
}

/// A message, with what its sender knows about the editor to use for
/// inverse search.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub message: Message,
    pub editor: Editor,
}

impl From<Message> for Request {
    fn from(message: Message) -> Request {
        Request {
            message,
            editor: Editor::default(),
        }
    }
}

/// Version tag at the start of every message.
const MAGIC: &[u8] = b"texpeek-3";
/// Messages are short; anything longer is not from texpeek.
const MAX_MESSAGE: usize = 64 * 1024;
/// The answers of the running instance.
const TAKEN: u8 = 1;
const REFUSED: u8 = 0;
/// How long the running instance waits for a client to send its request
/// (or, on Windows, to close after the answer), so that one that is stuck
/// cannot hold up the others.
const SERVER_WAIT: Duration = Duration::from_secs(1);
/// How long a client waits for the answer: long enough for the running
/// instance to give up on one stuck client first.
const CLIENT_WAIT: Duration = Duration::from_secs(3);

/// Names of the optional fields that follow those of the message.
const INVERSE_SEARCH: &[u8] = b"inverse-search";
const LAUNCHED_BY: &[u8] = b"launched-by";
/// One of [`Editor::launch_args`]; one field for each.
const LAUNCH_ARG: &[u8] = b"launch-arg";

impl Request {
    /// The request, paths exactly as the system has them.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut fields: Vec<Vec<u8>> = match &self.message {
            Message::Activate => vec![b"activate".to_vec()],
            Message::Open { pdf } => vec![b"open".to_vec(), imp::path_bytes(pdf)],
            Message::Forward { pdf, tex, line } => vec![
                b"forward".to_vec(),
                imp::path_bytes(pdf),
                imp::path_bytes(tex),
                line.to_string().into_bytes(),
            ],
        };
        if let Some(command) = &self.editor.command {
            fields.push(INVERSE_SEARCH.to_vec());
            fields.push(imp::path_bytes(Path::new(command)));
        }
        if let Some(exe) = &self.editor.launched_by {
            fields.push(LAUNCHED_BY.to_vec());
            fields.push(imp::path_bytes(exe));
            for arg in &self.editor.launch_args {
                fields.push(LAUNCH_ARG.to_vec());
                fields.push(imp::path_bytes(Path::new(arg)));
            }
        }
        let mut out = MAGIC.to_vec();
        for f in fields {
            out.extend_from_slice(&(f.len() as u32).to_le_bytes());
            out.extend_from_slice(&f);
        }
        if out.len() > MAX_MESSAGE {
            return Err("the paths are too long".into());
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Option<Request> {
        let mut rest = bytes.strip_prefix(MAGIC)?;
        let mut fields = Vec::new();
        while !rest.is_empty() {
            let len = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
            fields.push(rest.get(4..4 + len)?);
            rest = &rest[4 + len..];
        }
        let path = |f: &[u8]| imp::path_from(f).filter(|p| !p.as_os_str().is_empty());
        let (message, optional) = match fields.as_slice() {
            [b"activate", optional @ ..] => (Message::Activate, optional),
            [b"open", pdf, optional @ ..] => (Message::Open { pdf: path(pdf)? }, optional),
            [b"forward", pdf, tex, line, optional @ ..] => (
                Message::Forward {
                    pdf: path(pdf)?,
                    tex: path(tex)?,
                    line: std::str::from_utf8(line).ok()?.parse().ok()?,
                },
                optional,
            ),
            _ => return None,
        };
        let mut editor = Editor::default();
        let (pairs, odd) = optional.as_chunks::<2>();
        if !odd.is_empty() {
            return None;
        }
        for [name, value] in pairs {
            let value = path(value)?;
            match *name {
                INVERSE_SEARCH => editor.command = Some(value.into_os_string()),
                LAUNCHED_BY => editor.launched_by = Some(value),
                LAUNCH_ARG => editor.launch_args.push(value.into_os_string()),
                _ => return None,
            }
        }
        Some(Request { message, editor })
    }
}

/// FNV-1a: a short name for any text, for endpoint names.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

/// A message with its length in front, as it is sent.
fn frame(msg: &[u8]) -> Vec<u8> {
    let mut out = (msg.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(msg);
    out
}

/// Reads one framed message.
fn read_frame(r: &mut impl io::Read) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too long",
        ));
    }
    let mut msg = vec![0; len];
    r.read_exact(&mut msg)?;
    Ok(msg)
}

/// The answer to what came of reading a client's message, or none, to have
/// it try again: it did not send its message in time.
fn answer_to(read: io::Result<Vec<u8>>, deliver: &mut dyn FnMut(&[u8]) -> bool) -> Option<u8> {
    match read {
        Ok(msg) if deliver(&msg) => Some(TAKEN),
        Ok(_) => Some(REFUSED),
        // Not from texpeek.
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Some(REFUSED),
        Err(_) => None,
    }
}

/// The outcome of [`claim`].
pub enum Claim {
    /// No other instance is running: this one is now the one that others
    /// hand their requests to.
    First(Server),
    /// The running instance took the request.
    Delivered,
    /// Neither worked; this instance runs on its own.
    Alone(String),
}

/// Hands `msg` to the running instance of `program`, or, if there is none,
/// makes this process the one that others hand their requests to. The name of
/// the program is part of a file name: letters, digits and hyphens.
pub fn claim(program: &str, request: &Request) -> Claim {
    match request.encode() {
        Ok(bytes) => claim_at(&imp::endpoint(program), &bytes, true)
            .unwrap_or_else(|| Claim::Alone("nobody listens".into())),
        Err(e) => Claim::Alone(e),
    }
}

/// Hands `msg` to the running instance, if there is one, without ever
/// listening in its place: `None` if no instance is running.
pub fn hand_over(program: &str, request: &Request) -> Option<Claim> {
    match request.encode() {
        Ok(bytes) => claim_at(&imp::endpoint(program), &bytes, false),
        Err(e) => Some(Claim::Alone(e)),
    }
}

fn claim_at(endpoint: &imp::Endpoint, msg: &[u8], listen: bool) -> Option<Claim> {
    // Two instances may start at the same time (an editor opening the PDF
    // and asking for a forward search right after): one wins, the other
    // retries until the winner listens.
    let deadline = Instant::now() + Duration::from_secs(5);
    let frame = frame(msg);
    let mut why = "the running texpeek did not answer".to_owned();
    loop {
        match imp::send(endpoint, &frame) {
            Ok(true) => return Some(Claim::Delivered),
            Ok(false) => {
                return Some(Claim::Alone(
                    "the running texpeek turned the request down".into(),
                ));
            }
            Err(SendError::NoServer) if !listen => return None,
            Err(SendError::NoServer) => match imp::Server::bind(endpoint) {
                Ok(server) => return Some(Claim::First(Server(server))),
                Err(BindError::InUse) => {}
                Err(BindError::Other(e)) => return Some(Claim::Alone(e.to_string())),
            },
            Err(SendError::Busy) => {}
            Err(SendError::Lost(e)) => why = format!("the running texpeek did not answer: {e}"),
            Err(SendError::Other(e)) => return Some(Claim::Alone(e.to_string())),
        }
        if Instant::now() >= deadline {
            return Some(Claim::Alone(why));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[derive(Debug)]
enum SendError {
    /// Nobody is listening.
    NoServer,
    /// Somebody is listening but cannot take the message yet.
    #[cfg_attr(unix, allow(dead_code))]
    Busy,
    /// The connection ended without an answer: the one that listened has
    /// just ended, or gave up on this process, which took too long to send
    /// (as while LaTeX keeps the whole machine busy).
    Lost(io::Error),
    Other(io::Error),
}

#[derive(Debug)]
enum BindError {
    /// Another instance is listening.
    InUse,
    Other(io::Error),
}

/// The listening end of the first instance.
pub struct Server(imp::Server);

type Waker = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

impl Server {
    /// Starts taking requests at once, before the window is up, so that
    /// nobody waits for it: they queue up in the returned inbox.
    pub fn serve(self) -> Inbox {
        let server = self.0;
        let (tx, rx) = mpsc::channel();
        let waker: Waker = Arc::default();
        let wake = waker.clone();
        thread::Builder::new()
            .name("texpeek-instance".into())
            .spawn(move || {
                server.run(&mut |bytes: &[u8]| {
                    let Some(msg) = Request::decode(bytes) else {
                        return false;
                    };
                    if tx.send((Instant::now(), msg)).is_err() {
                        return false;
                    }
                    if let Some(wake) = &*wake.lock().unwrap_or_else(|e| e.into_inner()) {
                        wake();
                    }
                    true
                })
            })
            .expect("failed to start the instance thread");
        Inbox { rx, waker }
    }
}

/// The requests that later texpeek processes handed over.
pub struct Inbox {
    rx: Receiver<(Instant, Request)>,
    waker: Waker,
}

impl Inbox {
    /// Has `wake` called for every request from now on.
    pub fn on_arrival(&self, wake: impl Fn() + Send + 'static) {
        *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(wake));
    }

    /// The next request, and when it came.
    pub fn try_recv(&self) -> Option<(Instant, Request)> {
        self.rx.try_recv().ok()
    }

    #[cfg(test)]
    fn recv_timeout(&self, timeout: Duration) -> Option<Request> {
        self.rx.recv_timeout(timeout).ok().map(|(_, req)| req)
    }
}

#[cfg(unix)]
mod imp {
    use super::{BindError, CLIENT_WAIT, SERVER_WAIT, SendError, TAKEN, answer_to, read_frame};
    use std::ffi::OsString;
    use std::io::{self, Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};

    pub type Endpoint = PathBuf;

    pub fn path_bytes(path: &Path) -> Vec<u8> {
        path.as_os_str().as_bytes().to_vec()
    }

    pub fn path_from(bytes: &[u8]) -> Option<PathBuf> {
        Some(OsString::from_vec(bytes.to_vec()).into())
    }

    /// A socket in `$XDG_RUNTIME_DIR` or in a private directory in the
    /// temporary directory, one for each display: a window on another
    /// display (another seat, `ssh -X`) is no use to the user here.
    pub fn endpoint(program: &str) -> Endpoint {
        // texpeek does not use X11 on macOS, where XQuartz sets DISPLAY.
        let display = if cfg!(target_os = "macos") {
            String::new()
        } else {
            std::env::var("WAYLAND_DISPLAY")
                .or_else(|_| std::env::var("DISPLAY"))
                .unwrap_or_default()
        };
        // A display name can be a long path: a hash keeps the socket's
        // path short enough.
        let name = if display.is_empty() {
            format!("{program}.sock")
        } else {
            format!("{program}-{:016x}.sock", super::hash(display.as_bytes()))
        };
        let uid = unsafe { libc::getuid() };
        // Only use a directory that is ours and private, so that nobody
        // else can listen in our place.
        let private = |dir: &Path| {
            std::fs::symlink_metadata(dir)
                .is_ok_and(|m| m.is_dir() && m.uid() == uid && m.permissions().mode() & 0o077 == 0)
        };
        let mut dirs = Vec::new();
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
            && dir.is_absolute()
        {
            dirs.push((dir, false));
        }
        dirs.push((std::env::temp_dir().join(format!("{program}-{uid}")), true));
        dirs.push((PathBuf::from(format!("/tmp/{program}-{uid}")), true));
        for (dir, create) in dirs {
            let path = dir.join(&name);
            // A socket's path must fit in 104 bytes (macOS, BSD) or 108
            // (Linux).
            if path.as_os_str().len() >= 100 {
                continue;
            }
            if create {
                let _ = std::fs::DirBuilder::new().mode(0o700).create(&dir);
            }
            if private(&dir) {
                return path;
            }
        }
        // Nowhere safe: an endpoint nobody listens on, so each instance
        // runs on its own.
        PathBuf::new()
    }

    /// Sends a framed message; true if the server took it.
    pub fn send(endpoint: &Endpoint, frame: &[u8]) -> Result<bool, SendError> {
        if endpoint.as_os_str().is_empty() {
            return Err(SendError::NoServer);
        }
        let mut stream = match UnixStream::connect(endpoint) {
            Ok(s) => s,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Err(SendError::NoServer);
            }
            Err(e) => return Err(SendError::Other(e)),
        };
        let io = |e: io::Error| match e.kind() {
            io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::NotConnected
            | io::ErrorKind::UnexpectedEof => SendError::Lost(e),
            _ => SendError::Other(e),
        };
        stream.set_write_timeout(Some(CLIENT_WAIT)).map_err(io)?;
        stream.set_read_timeout(Some(CLIENT_WAIT)).map_err(io)?;
        stream.write_all(frame).map_err(io)?;
        let mut answer = [0];
        stream.read_exact(&mut answer).map_err(io)?;
        Ok(answer[0] == TAKEN)
    }

    pub struct Server {
        listener: UnixListener,
    }

    impl Server {
        pub fn bind(endpoint: &Endpoint) -> Result<Server, BindError> {
            if endpoint.as_os_str().is_empty() {
                return Err(BindError::Other(io::Error::other("no private directory")));
            }
            // Two instances that find the same stale socket must not both
            // remove it: the second would remove the first one's new
            // socket, and both would listen. A lock taken around the check
            // lets one bind at a time; the lock goes with the file.
            let lock = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .mode(0o600)
                .open(endpoint.with_extension("lock"))
                .map_err(BindError::Other)?;
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
                return Err(BindError::Other(io::Error::last_os_error()));
            }
            match UnixListener::bind(endpoint) {
                Ok(listener) => Ok(Server { listener }),
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                    if UnixStream::connect(endpoint).is_ok() {
                        return Err(BindError::InUse);
                    }
                    // Left over from an instance that crashed.
                    let _ = std::fs::remove_file(endpoint);
                    UnixListener::bind(endpoint)
                        .map(|listener| Server { listener })
                        .map_err(BindError::Other)
                }
                Err(e) => Err(BindError::Other(e)),
            }
        }

        pub fn run(self, deliver: &mut dyn FnMut(&[u8]) -> bool) {
            for stream in self.listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(SERVER_WAIT));
                let _ = stream.set_write_timeout(Some(SERVER_WAIT));
                if let Some(answer) = answer_to(read_frame(&mut stream), deliver) {
                    let _ = stream.write_all(&[answer]);
                }
            }
        }

        /// Ends once a client has connected, without a word to it.
        #[cfg(test)]
        pub fn leave_a_client(self) {
            self.listener.accept().unwrap();
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{
        BindError, CLIENT_WAIT, MAX_MESSAGE, SERVER_WAIT, SendError, TAKEN, answer_to, read_frame,
    };
    use crate::platform::{MEDIUM_INTEGRITY as MEDIUM, integrity_of, last_rid, token_info};
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_BAD_PIPE, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND,
        ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_NOT_CONNECTED, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
        HLOCAL, INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACL, EqualSid, GetAce, INHERIT_ONLY_ACE, LABEL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
        SYSTEM_MANDATORY_LABEL_ACE, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, GetCurrentProcessId, INFINITE, ResetEvent,
        WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    /// The pipe name, NUL-terminated UTF-16.
    pub type Endpoint = Vec<u16>;

    /// Paths as UTF-16, which Windows paths are (even when not valid
    /// Unicode).
    pub fn path_bytes(path: &Path) -> Vec<u8> {
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    pub fn path_from(bytes: &[u8]) -> Option<PathBuf> {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let wide: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Some(OsString::from_wide(&wide).into())
    }

    /// A pipe per user, session and integrity level:
    /// `\\.\pipe\<program>-<session>-<level>-<user>`. A texpeek run as
    /// administrator has a pipe of its own: programs that are not must not
    /// hand it requests, and with them editor commands to run.
    pub fn endpoint(program: &str) -> Endpoint {
        let mut session = 0u32;
        unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
        let level = integrity().unwrap_or(MEDIUM);
        let user = std::env::var("USERNAME").unwrap_or_default();
        // Any user name makes a valid pipe name this way.
        let hash = super::hash(user.as_bytes());
        format!(r"\\.\pipe\{program}-{session}-{level:x}-{hash:016x}")
            .encode_utf16()
            .chain([0])
            .collect()
    }

    struct Handle(HANDLE);

    // A handle can be used from any thread.
    unsafe impl Send for Handle {}

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Memory that Windows allocated for us.
    struct Local(*mut core::ffi::c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { LocalFree(self.0 as HLOCAL) };
            }
        }
    }

    /// The user this process runs as: a `TOKEN_USER`.
    struct User(Vec<u64>);

    impl User {
        fn current() -> io::Result<User> {
            token_info(unsafe { GetCurrentProcess() }, TokenUser).map(User)
        }

        fn sid(&self) -> PSID {
            unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }
    }

    /// This process's integrity level.
    fn integrity() -> io::Result<u32> {
        integrity_of(unsafe { GetCurrentProcess() })
            .ok_or_else(|| io::Error::other("the integrity level of texpeek is unknown"))
    }

    /// The integrity level in an object's label, as the system reads it: from
    /// the first label, unless that one is only for objects made inside.
    fn label_level(sacl: *const ACL) -> u32 {
        const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;
        if sacl.is_null() {
            return MEDIUM;
        }
        for i in 0..u32::from(unsafe { (*sacl).AceCount }) {
            let mut ace = ptr::null_mut();
            if unsafe { GetAce(sacl, i, &mut ace) } == 0 {
                continue;
            }
            let ace = ace.cast::<SYSTEM_MANDATORY_LABEL_ACE>();
            let header = unsafe { (*ace).Header };
            if header.AceType == SYSTEM_MANDATORY_LABEL_ACE_TYPE {
                if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
                    return MEDIUM;
                }
                // The SID starts where `SidStart` is.
                let sid = unsafe { ptr::addr_of_mut!((*ace).SidStart) }.cast();
                return unsafe { last_rid(sid) };
            }
        }
        MEDIUM
    }

    /// Whether the pipe was made by the current user, at this process's
    /// integrity level or above. Anyone can make a pipe of any name: one
    /// made by another user, or by a program of the user's that runs with
    /// fewer rights than this one, would get our requests. No program can
    /// label an object above its own level.
    fn ours(pipe: HANDLE) -> io::Result<bool> {
        let user = User::current()?;
        let level = integrity()?;
        let mut owner: PSID = ptr::null_mut();
        let mut sacl: *mut ACL = ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let err = unsafe {
            GetSecurityInfo(
                pipe,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
                &mut owner,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut sacl,
                &mut sd,
            )
        };
        let _sd = Local(sd);
        if err != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        let owned = !owner.is_null() && unsafe { EqualSid(owner, user.sid()) } != 0;
        Ok(owned && label_level(sacl) >= level)
    }

    fn write_all(h: HANDLE, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let mut written = 0u32;
            let len = bytes.len().min(u32::MAX as usize) as u32;
            if unsafe { WriteFile(h, bytes.as_ptr(), len, &mut written, ptr::null_mut()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            bytes = &bytes[written as usize..];
        }
        Ok(())
    }

    /// Reads from a pipe handle.
    struct Reader(HANDLE);

    impl io::Read for Reader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut read = 0u32;
            let len = buf.len().min(u32::MAX as usize) as u32;
            if unsafe { ReadFile(self.0, buf.as_mut_ptr(), len, &mut read, ptr::null_mut()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(read as usize)
        }
    }

    /// What an error on a pipe that was connected means.
    fn failed(e: io::Error) -> SendError {
        const LOST: [u32; 4] = [
            ERROR_BAD_PIPE,
            ERROR_BROKEN_PIPE,
            ERROR_NO_DATA,
            ERROR_PIPE_NOT_CONNECTED,
        ];
        let lost = e.kind() == io::ErrorKind::UnexpectedEof
            || e.raw_os_error().is_some_and(|c| LOST.contains(&(c as u32)));
        if lost {
            SendError::Lost(e)
        } else {
            SendError::Other(e)
        }
    }

    /// Sends a framed message; true if the server took it.
    pub fn send(endpoint: &Endpoint, frame: &[u8]) -> Result<bool, SendError> {
        let h = unsafe {
            CreateFileW(
                endpoint.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(match unsafe { GetLastError() } {
                ERROR_FILE_NOT_FOUND => SendError::NoServer,
                ERROR_PIPE_BUSY => {
                    unsafe { WaitNamedPipeW(endpoint.as_ptr(), 500) };
                    SendError::Busy
                }
                _ => SendError::Other(io::Error::last_os_error()),
            });
        }
        let h = Handle(h);
        match ours(h.0) {
            Ok(true) => {}
            Ok(false) => {
                return Err(SendError::Other(io::Error::other(
                    "a program of another user, or with fewer rights, listens in texpeek's place",
                )));
            }
            Err(e) => return Err(failed(e)),
        }
        // Let the running instance come to the front: Windows only lets a
        // program that the user is working with hand over the foreground.
        let mut pid = 0u32;
        if unsafe { GetNamedPipeServerProcessId(h.0, &mut pid) } != 0 {
            unsafe { AllowSetForegroundWindow(pid) };
        }
        // Pipes have no timeouts: talk on another thread, and give up on it
        // if the server does not answer in time.
        let frame = frame.to_vec();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let h = h;
            let answer = write_all(h.0, &frame).and_then(|()| {
                let mut answer = [0];
                io::Read::read_exact(&mut Reader(h.0), &mut answer)?;
                Ok(answer[0])
            });
            let _ = tx.send(answer);
        });
        match rx.recv_timeout(CLIENT_WAIT) {
            Ok(Ok(answer)) => Ok(answer == TAKEN),
            Ok(Err(e)) => Err(failed(e)),
            Err(_) => Err(SendError::Other(io::ErrorKind::TimedOut.into())),
        }
    }

    pub struct Server {
        pipe: Handle,
    }

    impl Server {
        pub fn bind(endpoint: &Endpoint) -> Result<Server, BindError> {
            // Only the current user may use the pipe, and it is theirs even
            // when this process runs as administrator. Programs that run at
            // a lower integrity level than this one (sandboxes, or all the
            // user's programs when this one runs as administrator) cannot
            // open it at all.
            let user = User::current().map_err(BindError::Other)?;
            let level = integrity().map_err(BindError::Other)?;
            let mut sid: *mut u16 = ptr::null_mut();
            if unsafe { ConvertSidToStringSidW(user.sid(), &mut sid) } == 0 {
                return Err(BindError::Other(io::Error::last_os_error()));
            }
            let sid_text = {
                let _sid = Local(sid.cast());
                let len = (0..).take_while(|&i| unsafe { *sid.add(i) } != 0).count();
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sid, len) })
            };
            let sddl: Vec<u16> =
                format!("O:{sid_text}D:P(A;;GA;;;{sid_text})S:(ML;;NWNR;;;S-1-16-{level})")
                    .encode_utf16()
                    .chain([0])
                    .collect();
            let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(BindError::Other(io::Error::last_os_error()));
            }
            let sd = Local(sd);
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: 0,
            };
            let h = unsafe {
                CreateNamedPipeW(
                    endpoint.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    64,
                    (MAX_MESSAGE + 64) as u32,
                    0,
                    &attributes,
                )
            };
            if h == INVALID_HANDLE_VALUE {
                return Err(match unsafe { GetLastError() } {
                    // Another instance created the pipe first.
                    ERROR_ACCESS_DENIED | ERROR_PIPE_BUSY => BindError::InUse,
                    _ => BindError::Other(io::Error::last_os_error()),
                });
            }
            Ok(Server { pipe: Handle(h) })
        }

        pub fn run(self, deliver: &mut dyn FnMut(&[u8]) -> bool) {
            let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if event.is_null() {
                return;
            }
            let io = Overlapped {
                pipe: self.pipe.0,
                event: Handle(event),
            };
            loop {
                if io.connect().is_err() {
                    // A client that came and went before the server listened
                    // leaves the pipe closing: it listens again only once
                    // disconnected.
                    unsafe { DisconnectNamedPipe(io.pipe) };
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                let deadline = Instant::now() + SERVER_WAIT;
                let mut reader = TimedReader { io: &io, deadline };
                // Wait for the client to close its end, so that it surely
                // has the answer: disconnecting throws away what it has not
                // read.
                if let Some(answer) = answer_to(read_frame(&mut reader), deliver)
                    && io.write(&[answer], SERVER_WAIT).is_ok()
                {
                    let _ = io.read(&mut [0], SERVER_WAIT);
                }
                unsafe { DisconnectNamedPipe(io.pipe) };
            }
        }

        /// Ends once a client has connected, without a word to it.
        #[cfg(test)]
        pub fn leave_a_client(self) {
            let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            let io = Overlapped {
                pipe: self.pipe.0,
                event: Handle(event),
            };
            io.connect().unwrap();
        }
    }

    /// Overlapped I/O on the server's end of the pipe, so that a client
    /// that is stuck cannot hold up the server for long.
    struct Overlapped {
        pipe: HANDLE,
        event: Handle,
    }

    impl Overlapped {
        fn new_op(&self) -> OVERLAPPED {
            unsafe { ResetEvent(self.event.0) };
            let mut op: OVERLAPPED = unsafe { std::mem::zeroed() };
            op.hEvent = self.event.0;
            op
        }

        /// Waits for an operation to end. `started` is what the call that
        /// started it returned.
        fn wait(&self, op: &mut OVERLAPPED, started: i32, timeout: u32) -> io::Result<u32> {
            if started == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return Err(io::Error::from_raw_os_error(err as i32));
                }
                if unsafe { WaitForSingleObject(self.event.0, timeout) } != WAIT_OBJECT_0 {
                    let mut n = 0;
                    unsafe {
                        CancelIoEx(self.pipe, op);
                        // The operation must be over before `op` goes.
                        GetOverlappedResult(self.pipe, op, &mut n, 1);
                    }
                    return Err(io::ErrorKind::TimedOut.into());
                }
            }
            let mut n = 0;
            if unsafe { GetOverlappedResult(self.pipe, op, &mut n, 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(n)
        }

        /// Waits for a client, for as long as it takes.
        fn connect(&self) -> io::Result<()> {
            let mut op = self.new_op();
            let started = unsafe { ConnectNamedPipe(self.pipe, &mut op) };
            if started == 0 && unsafe { GetLastError() } == ERROR_PIPE_CONNECTED {
                return Ok(());
            }
            self.wait(&mut op, started, INFINITE).map(drop)
        }

        fn read(&self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
            let mut op = self.new_op();
            let len = buf.len().min(u32::MAX as usize) as u32;
            let started =
                unsafe { ReadFile(self.pipe, buf.as_mut_ptr(), len, ptr::null_mut(), &mut op) };
            self.wait(&mut op, started, millis(timeout))
                .map(|n| n as usize)
        }

        fn write(&self, bytes: &[u8], timeout: Duration) -> io::Result<()> {
            let deadline = Instant::now() + timeout;
            let mut rest = bytes;
            while !rest.is_empty() {
                let mut op = self.new_op();
                let len = rest.len().min(u32::MAX as usize) as u32;
                let started =
                    unsafe { WriteFile(self.pipe, rest.as_ptr(), len, ptr::null_mut(), &mut op) };
                let left = deadline.saturating_duration_since(Instant::now());
                let n = self.wait(&mut op, started, millis(left))?;
                rest = &rest[n as usize..];
            }
            Ok(())
        }
    }

    fn millis(d: Duration) -> u32 {
        d.as_millis().min(u128::from(INFINITE - 1)) as u32
    }

    /// Reads from the server's end until a deadline.
    struct TimedReader<'a> {
        io: &'a Overlapped,
        deadline: Instant,
    }

    impl io::Read for TimedReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.io.read(buf, left)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn messages_round_trip() {
        let msgs = [
            Message::Activate,
            Message::Open {
                pdf: "/tmp/a b/论文.pdf".into(),
            },
            Message::Forward {
                pdf: r"C:\Users\me\doc.pdf".into(),
                tex: r"C:\Users\me\chapters\intro.tex".into(),
                line: 42,
            },
        ];
        let editors = [
            Editor::default(),
            Editor {
                command: Some(r#""C:\VS Code\Code.exe" -r -g "%f:%l""#.into()),
                ..Editor::default()
            },
            Editor {
                launched_by: Some(r"C:\VS Code\Code.exe".into()),
                ..Editor::default()
            },
            Editor {
                command: Some("vim +%l %f".into()),
                launched_by: Some("/snap/code/1/usr/share/code/code".into()),
                launch_args: vec!["--no-sandbox".into(), "--user-data-dir=/tmp/a b".into()],
            },
        ];
        for message in msgs {
            for editor in editors.clone() {
                let r = Request {
                    message: message.clone(),
                    editor,
                };
                assert_eq!(Request::decode(&r.encode().unwrap()), Some(r));
            }
        }
        let field = |f: &[u8]| {
            let mut out = (f.len() as u32).to_le_bytes().to_vec();
            out.extend_from_slice(f);
            out
        };
        let message = |fields: &[&[u8]]| {
            let mut out = MAGIC.to_vec();
            for f in fields {
                out.extend(field(f));
            }
            out
        };
        assert_eq!(Request::decode(&message(&[b"open"])), None);
        assert_eq!(Request::decode(&message(&[b"open", b""])), None);
        assert_eq!(Request::decode(&message(&[b"open", b"a", b"b"])), None);
        assert_eq!(
            Request::decode(&message(&[b"open", b"a", b"launched-by"])),
            None
        );
        assert_eq!(
            Request::decode(&message(&[b"open", b"a", b"launched-by", b""])),
            None
        );
        assert_eq!(
            Request::decode(&message(&[b"activate", b"nonsense", b"x"])),
            None
        );
        assert_eq!(
            Request::decode(&message(&[b"forward", b"a", b"b", b"x"])),
            None
        );
        let mut cut = message(&[b"open", b"a.pdf"]);
        cut.pop();
        assert_eq!(Request::decode(&cut), None);
        assert_eq!(Request::decode(b"texpeek-1\0activate"), None);
        let old = [b"texpeek-2".as_slice(), &field(b"activate")].concat();
        assert_eq!(Request::decode(&old), None);
    }

    /// Paths that are not valid Unicode still name files.
    #[test]
    fn paths_go_across_unchanged() {
        #[cfg(unix)]
        let pdf: PathBuf = {
            use std::os::unix::ffi::OsStrExt;
            std::ffi::OsStr::from_bytes(b"/doc/caf\xe9.pdf").into()
        };
        #[cfg(windows)]
        let pdf: PathBuf = {
            use std::os::windows::ffi::OsStringExt;
            let mut name: Vec<u16> = r"C:\doc\".encode_utf16().collect();
            name.extend([0xd800, u16::from(b'x'), u16::from(b'.'), u16::from(b'p')]);
            std::ffi::OsString::from_wide(&name).into()
        };
        let msg = Request {
            message: Message::Open { pdf: pdf.clone() },
            editor: Editor {
                command: Some(pdf.clone().into_os_string()),
                launched_by: Some(pdf.clone()),
                launch_args: vec![pdf.into_os_string()],
            },
        };
        assert_eq!(Request::decode(&msg.encode().unwrap()), Some(msg));
    }

    /// An endpoint of its own for each test, so tests can run in parallel
    /// and next to a running texpeek.
    fn test_endpoint(name: &str) -> imp::Endpoint {
        #[cfg(unix)]
        {
            let dir =
                std::env::temp_dir().join(format!("texpeek-test-{}-{name}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("texpeek.sock");
            let _ = std::fs::remove_file(&path);
            path
        }
        #[cfg(windows)]
        {
            format!(r"\\.\pipe\texpeek-test-{}-{name}", std::process::id())
                .encode_utf16()
                .chain([0])
                .collect()
        }
    }

    /// Programs with other names do not hear of each other's requests. That
    /// of texpeek stays what it is: another version may be running.
    #[test]
    fn each_program_has_its_own_endpoint() {
        #[cfg(unix)]
        let name = |program| {
            let path = imp::endpoint(program);
            path.file_name().map(|n| n.to_string_lossy().into_owned())
        };
        #[cfg(windows)]
        let name = |program| {
            let path = String::from_utf16_lossy(&imp::endpoint(program));
            path.strip_prefix(r"\\.\pipe\").map(str::to_owned)
        };
        let is_of = |name: &str, program: &str| {
            let rest = name.strip_prefix(program);
            rest.is_some_and(|r| r.starts_with(['-', '.']))
        };
        let texpeek = name(crate::NAME).unwrap();
        assert!(is_of(&texpeek, "texpeek"), "{texpeek}");
        let other = name("other").unwrap();
        assert!(is_of(&other, "other"), "{other}");
    }

    #[test]
    fn the_first_instance_receives_what_later_ones_send() {
        let ep = test_endpoint("handover");
        let first = Request::from(Message::Activate).encode().unwrap();
        // One that only hands over finds nobody, and does not listen.
        assert!(claim_at(&ep, &first, false).is_none());
        let Claim::First(server) = claim_at(&ep, &first, true).unwrap() else {
            panic!("nobody listens yet, so this should be the first instance");
        };
        let inbox = server.serve();
        assert!(matches!(
            claim_at(&ep, &first, false),
            Some(Claim::Delivered)
        ));
        assert!(inbox.recv_timeout(Duration::from_secs(5)).is_some());
        let msgs: Vec<Request> = (0..5)
            .map(|i| {
                Request::from(Message::Forward {
                    pdf: format!("/doc/{i}.pdf").into(),
                    tex: "/doc/main.tex".into(),
                    line: i + 1,
                })
            })
            .collect();
        // Several at once, as when an editor fires requests quickly, and
        // before anyone reads the inbox: the window may not be up yet.
        let senders: Vec<_> = msgs
            .iter()
            .map(|m| {
                let (ep, bytes) = (ep.clone(), m.encode().unwrap());
                thread::spawn(move || {
                    matches!(claim_at(&ep, &bytes, true).unwrap(), Claim::Delivered)
                })
            })
            .collect();
        for s in senders {
            assert!(s.join().unwrap(), "a message was not delivered");
        }
        let (tx, woken) = mpsc::channel();
        inbox.on_arrival(move || {
            let _ = tx.send(());
        });
        let mut got: Vec<Request> = (0..msgs.len())
            .map(|_| inbox.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        got.sort_by_key(|r| match r.message {
            Message::Forward { line, .. } => line,
            _ => 0,
        });
        assert_eq!(got, msgs);
        assert!(matches!(
            claim_at(&ep, &first, true).unwrap(),
            Claim::Delivered
        ));
        woken.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn requests_nobody_takes_are_refused() {
        let ep = test_endpoint("refused");
        let msg = Request::from(Message::Activate).encode().unwrap();
        let Claim::First(server) = claim_at(&ep, &msg, true).unwrap() else {
            panic!("nobody listens yet, so this should be the first instance");
        };
        let inbox = server.serve();
        // Not a texpeek message.
        assert!(matches!(
            claim_at(&ep, b"hello", true).unwrap(),
            Claim::Alone(_)
        ));
        // The window is gone, but the process not yet.
        drop(inbox);
        assert!(matches!(
            claim_at(&ep, &msg, true).unwrap(),
            Claim::Alone(_)
        ));
    }

    #[test]
    fn a_stuck_client_does_not_hold_up_the_others() {
        let ep = test_endpoint("stuck");
        let msg = Request::from(Message::Activate).encode().unwrap();
        let Claim::First(server) = claim_at(&ep, &msg, true).unwrap() else {
            panic!("nobody listens yet, so this should be the first instance");
        };
        let inbox = server.serve();
        // Connects, and then sends nothing and reads nothing.
        #[cfg(unix)]
        let stuck = std::os::unix::net::UnixStream::connect(&ep).unwrap();
        #[cfg(windows)]
        let stuck = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(String::from_utf16(&ep[..ep.len() - 1]).unwrap())
            .unwrap();
        assert!(matches!(
            claim_at(&ep, &msg, true).unwrap(),
            Claim::Delivered
        ));
        assert_eq!(
            inbox.recv_timeout(Duration::from_secs(5)),
            Some(Request::from(Message::Activate))
        );
        drop(stuck);
    }

    /// A client that was too slow, as on a very busy machine, is not turned
    /// down, which would open a second window: it is to try again.
    #[test]
    fn a_client_that_was_too_slow_is_not_turned_down() {
        use std::io::Read;
        let ep = test_endpoint("slow");
        let msg = Request::from(Message::Activate).encode().unwrap();
        let Claim::First(server) = claim_at(&ep, &msg, true).unwrap() else {
            panic!("nobody listens yet, so this should be the first instance");
        };
        let _inbox = server.serve();
        #[cfg(unix)]
        let mut slow = std::os::unix::net::UnixStream::connect(&ep).unwrap();
        #[cfg(windows)]
        let mut slow = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(String::from_utf16(&ep[..ep.len() - 1]).unwrap())
            .unwrap();
        let mut answer = [0];
        assert!(!matches!(slow.read(&mut answer), Ok(1)));
    }

    #[test]
    fn one_that_ends_before_it_answers_is_replaced() {
        let ep = test_endpoint("left");
        let msg = Request::from(Message::Activate).encode().unwrap();
        let Claim::First(server) = claim_at(&ep, &msg, true).unwrap() else {
            panic!("nobody listens yet, so this should be the first instance");
        };
        let leaving = thread::spawn(move || server.0.leave_a_client());
        match claim_at(&ep, &msg, true).unwrap() {
            Claim::First(_) => {}
            Claim::Delivered => panic!("nobody took it"),
            Claim::Alone(why) => panic!("alone: {why}"),
        }
        leaving.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_stale_socket_is_replaced() {
        let ep = test_endpoint("stale");
        // A socket file nobody listens on, as left by a crash.
        drop(std::os::unix::net::UnixListener::bind(&ep).unwrap());
        assert!(ep.exists());
        let bytes = Request::from(Message::Activate).encode().unwrap();
        assert!(matches!(
            claim_at(&ep, &bytes, true).unwrap(),
            Claim::First(_)
        ));
    }

    #[test]
    fn one_of_many_instances_started_at_once_listens() {
        for (round, stale) in [false, true, false, true].into_iter().enumerate() {
            let ep = test_endpoint(&format!("race{round}"));
            #[cfg(unix)]
            if stale {
                drop(std::os::unix::net::UnixListener::bind(&ep).unwrap());
            }
            #[cfg(not(unix))]
            let _ = stale;
            const N: usize = 8;
            let start = Arc::new(Barrier::new(N));
            let (tx, rx) = mpsc::channel();
            let racers: Vec<_> = (0..N)
                .map(|i| {
                    let (ep, start, tx) = (ep.clone(), start.clone(), tx.clone());
                    thread::spawn(move || {
                        let bytes = Request::from(Message::Open {
                            pdf: format!("/doc/{i}.pdf").into(),
                        })
                        .encode()
                        .unwrap();
                        start.wait();
                        match claim_at(&ep, &bytes, true).unwrap() {
                            Claim::First(server) => {
                                let _ = tx.send(server.serve());
                                "first".to_owned()
                            }
                            Claim::Delivered => "delivered".into(),
                            Claim::Alone(why) => format!("alone: {why}"),
                        }
                    })
                })
                .collect();
            let mut outcomes: Vec<String> = racers.into_iter().map(|r| r.join().unwrap()).collect();
            outcomes.sort();
            let mut expected = vec!["delivered"; N - 1];
            expected.push("first");
            assert_eq!(outcomes, expected, "round {round}, stale socket: {stale}");
            let inbox = rx.recv().unwrap();
            for _ in 0..N - 1 {
                inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        }
    }
}
