//! Running other programs: replacing this process, and running with captured output and a time limit.

use std::io::{Read, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// Exit status as a shell reports it: 128 + signal for programs killed by a signal.
pub fn status_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

/// Runs `cmd` with this process's stdin and stdout and returns its exit status. On Unix the program
/// replaces this process, so signals and terminal control reach it directly.
pub fn run_in_place(mut cmd: Command) -> std::io::Result<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(cmd.exec())
    }
    #[cfg(not(unix))]
    {
        cmd.status().map(status_code)
    }
}

pub struct Captured {
    /// None when the time limit was reached and the program was killed.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub elapsed: Duration,
}

impl Captured {
    pub fn out(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    pub fn err(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// More output than this is dropped, so that a runaway program cannot fill the memory.
const MAX_CAPTURE: u64 = 64 << 20;

/// Starts `cmd` in its own process group so that [`kill_tree`] also reaches its children.
pub fn own_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = cmd;
}

/// Kills a process started after [`own_group`], together with everything it started.
pub fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        const SIGKILL: i32 = 9;
        // SAFETY: plain system call; the negative pid names the group created by `own_group`, and the
        // child has not been waited for, so its pid cannot have been reused.
        unsafe { kill(-(child.id() as i32), SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn drain(source: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut data = vec![];
        let mut source = source.take(MAX_CAPTURE);
        let _ = source.read_to_end(&mut data);
        // Keep reading, otherwise the program would block on a full pipe.
        let _ = std::io::copy(&mut source.into_inner(), &mut std::io::sink());
        data
    })
}

/// Runs `cmd` with `stdin` as its input and captures everything.
pub fn capture(mut cmd: Command, stdin: &[u8], limit: Duration) -> std::io::Result<Captured> {
    cmd.stdin(if stdin.is_empty() { Stdio::null() } else { Stdio::piped() });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    own_group(&mut cmd);
    let start = Instant::now();
    let mut child = cmd.spawn()?;
    if let Some(mut pipe) = child.stdin.take() {
        let data = stdin.to_vec();
        // The program may exit without reading its input; that is not an error.
        std::thread::spawn(move || {
            let _ = pipe.write_all(&data);
        });
    }
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(std::io::Error::other("no output pipes"));
    };
    let (stdout, stderr) = (drain(stdout), drain(stderr));
    let mut pause = Duration::from_micros(200);
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status_code(status));
        }
        if start.elapsed() >= limit {
            kill_tree(&mut child);
            break None;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(5));
    };
    let elapsed = start.elapsed();
    Ok(Captured {
        code,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
        elapsed,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn captures_output_and_status() {
        let got = capture(sh("cat; echo err >&2; exit 7"), b"hello", Duration::from_secs(10)).unwrap();
        assert_eq!((got.code, got.out().as_str(), got.err().as_str()), (Some(7), "hello", "err\n"));
        let got = capture(sh("kill -9 $$"), b"", Duration::from_secs(10)).unwrap();
        assert_eq!(got.code, Some(137));
    }

    #[test]
    fn time_limit_kills_children_too() {
        // The grandchild holds the pipe: without the group kill this would take 30 s.
        let start = Instant::now();
        let got = capture(sh("sleep 30 & echo a; sleep 30"), b"", Duration::from_millis(300)).unwrap();
        assert_eq!((got.code, got.out().as_str()), (None, "a\n"));
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
