use std::io::{self, Read};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: u64 = 4 * 1024 * 1024;

pub struct Capture {
    pub exit: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub failure: Option<&'static str>,
}

impl Capture {
    fn failed(reason: &'static str) -> Self {
        Self {
            exit: None,
            signal: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            failure: Some(reason),
        }
    }
}

fn drain(pipe: impl Read + Send + 'static) -> Receiver<io::Result<Vec<u8>>> {
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let result = pipe.take(OUTPUT_LIMIT + 1).read_to_end(&mut output);
        let _ = send.send(result.map(|_| output));
    });
    receive
}

fn observe_exit(child: &Child, deadline: Instant) -> io::Result<bool> {
    while Instant::now() < deadline {
        // SAFETY: waitid writes to our local siginfo. WNOWAIT keeps the child PID
        // reserved until the caller has stopped its group and reaped the child.
        let mut status: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        let result = unsafe { libc::waitid(libc::P_PID, child.id(), &mut status, flags) };
        if result == 0 {
            if matches!(
                status.si_code,
                libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED
            ) {
                return Ok(true);
            }
        } else {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(false)
}

pub fn capture(mut command: Command, timeout: Duration) -> Capture {
    let Ok(mut child) = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return Capture::failed("spawn_failed");
    };
    let deadline = Instant::now() + timeout;
    let stdout = drain(child.stdout.take().expect("piped stdout"));
    let stderr = drain(child.stderr.take().expect("piped stderr"));
    let exited = observe_exit(&child, deadline);
    // SAFETY: this is only the new group created by process_group(0). Our child
    // has not been reaped, so its group ID cannot belong to a different command.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    if !matches!(exited, Ok(true)) {
        let _ = child.kill();
    }
    let status = child.wait();
    match exited {
        Ok(true) => {}
        Ok(false) => return Capture::failed("timeout"),
        Err(_) => return Capture::failed("wait_failed"),
    }
    let Ok(status) = status else {
        return Capture::failed("wait_failed");
    };
    let mut capture = Capture {
        exit: status.code(),
        signal: status.signal(),
        stdout: Vec::new(),
        stderr: Vec::new(),
        failure: status.signal().map(|_| "signal"),
    };
    for (reader, output) in [(stdout, &mut capture.stdout), (stderr, &mut capture.stderr)] {
        let result = reader.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        match result {
            Ok(Ok(bytes)) if bytes.len() as u64 <= OUTPUT_LIMIT => *output = bytes,
            Ok(Ok(_)) => {
                capture.failure.get_or_insert("output_limit");
            }
            Ok(Err(_)) => {
                capture.failure.get_or_insert("output_read_failed");
            }
            Err(_) => {
                capture.failure.get_or_insert("output_incomplete");
            }
        }
    }
    capture
}
