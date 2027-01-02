//! Running other programs: replacing this process, and running with captured output and a time limit.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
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
pub fn kill_tree(child: &mut Child) {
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

/// Starts `cmd` with `stdin` as its input.
fn start(cmd: &mut Command, stdin: &[u8]) -> std::io::Result<Child> {
    cmd.stdin(if stdin.is_empty() { Stdio::null() } else { Stdio::piped() });
    own_group(cmd);
    let mut child = cmd.spawn()?;
    if let Some(mut pipe) = child.stdin.take() {
        let data = stdin.to_vec();
        // The program may exit without reading its input; that is not an error.
        std::thread::spawn(move || {
            let _ = pipe.write_all(&data);
        });
    }
    Ok(child)
}

/// Waits for the end of the program, and kills it when the time is over or `too_much` says so.
fn finish(child: &mut Child, limit: Duration, too_much: impl Fn() -> bool) -> std::io::Result<(Option<i32>, Duration)> {
    let start = Instant::now();
    let mut pause = Duration::from_micros(200);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((Some(status_code(status)), start.elapsed()));
        }
        if start.elapsed() >= limit || too_much() {
            kill_tree(child);
            return Ok((None, start.elapsed()));
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(5));
    }
}

/// Runs `cmd` with `stdin` as its input and captures everything.
pub fn capture(mut cmd: Command, stdin: &[u8], limit: Duration) -> std::io::Result<Captured> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = start(&mut cmd, stdin)?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(std::io::Error::other("no output pipes"));
    };
    let (stdout, stderr) = (drain(stdout), drain(stderr));
    let (code, elapsed) = finish(&mut child, limit, || false)?;
    Ok(Captured {
        code,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
        elapsed,
    })
}

/// Like [`capture`], but the output goes through two files, `name.stdout` and `name.stderr`, which are removed again.
/// For Wine: its background services inherit the output of the program that starts them and never close it, so a pipe
/// would not end.
pub fn capture_in_files(mut cmd: Command, stdin: &[u8], limit: Duration, name: &Path) -> std::io::Result<Captured> {
    let (out, err) = (name.with_extension("stdout"), name.with_extension("stderr"));
    cmd.stdout(File::create(&out)?).stderr(File::create(&err)?);
    let mut child = start(&mut cmd, stdin)?;
    let size = |file| std::fs::metadata(file).map_or(0, |m| m.len());
    let ended = finish(&mut child, limit, || size(&out).max(size(&err)) > MAX_CAPTURE);
    let take = |file| {
        let data = std::fs::read(file);
        let _ = std::fs::remove_file(file);
        data
    };
    let (stdout, stderr) = (take(&out)?, take(&err)?);
    let (code, elapsed) = ended?;
    Ok(Captured { code, stdout, stderr, elapsed })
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
    fn output_in_files_ends_with_the_program() {
        let name = std::env::temp_dir().join(format!("wear-proc-{}", std::process::id()));
        // The process in the background keeps the output open.
        let got = capture_in_files(sh("sleep 5 & cat; echo err >&2; exit 7"), b"hello", Duration::from_secs(30), &name).unwrap();
        assert_eq!((got.code, got.out().as_str(), got.err().as_str()), (Some(7), "hello", "err\n"));
        assert!(got.elapsed < Duration::from_secs(4) && !name.with_extension("stdout").exists());
        let got = capture_in_files(sh("echo a; sleep 30"), b"", Duration::from_millis(300), &name).unwrap();
        assert_eq!((got.code, got.out().as_str()), (None, "a\n"));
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
