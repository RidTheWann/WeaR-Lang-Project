//! Running other programs: replacing this process, and running with captured output and a time limit.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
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
const MAX_CAPTURE: usize = 64 << 20;
/// How long the output of a program that has ended may take, if somebody else holds it open. Normally it ends at once.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// Programs with their own process group, so that everything they start can be killed as well. The Ctrl+C of a terminal
/// does not reach them: they are killed when a signal ends this process.
#[cfg(unix)]
mod group {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
    use std::sync::Once;

    extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
        fn raise(signal: i32) -> i32;
        fn signal(number: i32, action: usize) -> usize;
    }
    const SIGKILL: i32 = 9;
    /// SIGHUP, SIGINT and SIGTERM.
    const ENDS: [i32; 3] = [1, 2, 15];
    const DEFAULT: usize = 0;
    const IGNORED: usize = 1;

    /// The groups that are alive; 0 is a free place. There are never more programs than threads.
    static ALIVE: [AtomicI32; 256] = [const { AtomicI32::new(0) }; 256];

    pub struct Group {
        id: i32,
    }

    pub fn prepare(cmd: &mut Command) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            for s in ENDS {
                // SAFETY: the handler only makes calls that are allowed there. Who starts a program with `nohup` does
                // not want it to end.
                unsafe {
                    if signal(s, end as *const () as usize) == IGNORED {
                        signal(s, IGNORED);
                    }
                }
            }
        });
        cmd.process_group(0);
    }

    extern "C" fn end(number: i32) {
        for id in ALIVE.iter().map(|g| g.load(SeqCst)).filter(|id| *id > 0) {
            // SAFETY: plain system call.
            unsafe { kill(-id, SIGKILL) };
        }
        // SAFETY: the signal comes again when this function ends, and then it ends the process as it would have.
        unsafe {
            signal(number, DEFAULT);
            raise(number);
        }
    }

    impl Group {
        /// The group of a program started after [`prepare`].
        pub fn of(child: &std::process::Child) -> Group {
            let id = child.id() as i32;
            ALIVE.iter().any(|g| g.compare_exchange(0, id, SeqCst, SeqCst).is_ok());
            Group { id }
        }

        /// Kills all that is left of the group. The system gives no process the number of a group that is not empty, and
        /// that of an empty one only after all others had their turn.
        pub fn kill(&self) {
            // SAFETY: plain system call; the negative number means the group.
            unsafe { kill(-self.id, SIGKILL) };
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            ALIVE.iter().any(|g| g.compare_exchange(self.id, 0, SeqCst, SeqCst).is_ok());
        }
    }
}

/// Windows sends Ctrl+C to all programs of a console.
#[cfg(not(unix))]
mod group {
    pub struct Group;

    pub fn prepare(_: &mut std::process::Command) {}

    impl Group {
        pub fn of(_: &std::process::Child) -> Group {
            Group
        }

        pub fn kill(&self) {}
    }
}

use group::Group;

/// What a program writes, while it writes it.
struct Drain {
    data: Arc<Mutex<Vec<u8>>>,
    /// Is closed at the end.
    end: Receiver<()>,
}

impl Drain {
    fn new(mut source: impl Read + Send + 'static) -> Drain {
        let data = Arc::new(Mutex::new(vec![]));
        let (open, end) = channel();
        let all = data.clone();
        std::thread::spawn(move || {
            let mut piece = vec![0; 1 << 16];
            loop {
                let n = match source.read(&mut piece) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let mut all = all.lock().unwrap_or_else(|e| e.into_inner());
                // Also reads what is too much, otherwise the program would wait for ever.
                let room = MAX_CAPTURE - all.len();
                all.extend_from_slice(&piece[..n.min(room)]);
            }
            drop::<std::sync::mpsc::Sender<()>>(open);
        });
        Drain { data, end }
    }

    /// All that is there at the end, or when the time is over.
    fn take(self, until: Instant) -> Vec<u8> {
        let _ = self.end.recv_timeout(until.saturating_duration_since(Instant::now()));
        std::mem::take(&mut self.data.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// Starts `cmd` with `stdin` as its input.
fn start(cmd: &mut Command, stdin: &[u8]) -> std::io::Result<(Child, Group)> {
    cmd.stdin(if stdin.is_empty() { Stdio::null() } else { Stdio::piped() });
    group::prepare(cmd);
    let mut child = cmd.spawn()?;
    let group = Group::of(&child);
    if let Some(mut pipe) = child.stdin.take() {
        let data = stdin.to_vec();
        // The program may exit without reading its input; that is not an error.
        std::thread::spawn(move || {
            let _ = pipe.write_all(&data);
        });
    }
    Ok((child, group))
}

/// Waits for the end of the program that was started at `start`, and kills it when the time is over or `too_much` says so.
fn finish(child: &mut Child, group: &Group, start: Instant, limit: Duration, too_much: impl Fn() -> bool) -> std::io::Result<(Option<i32>, Duration)> {
    let mut pause = Duration::from_micros(200);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((Some(status_code(status)), start.elapsed()));
        }
        if start.elapsed() >= limit || too_much() {
            group.kill();
            let _ = child.kill();
            let _ = child.wait();
            return Ok((None, start.elapsed()));
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(5));
    }
}

/// Runs `cmd` with `stdin` as its input and captures everything. Processes that the program leaves behind may go on until
/// the time is over, and what they write counts, too.
pub fn capture(cmd: Command, stdin: &[u8], limit: Duration) -> std::io::Result<Captured> {
    capture_with(cmd, stdin, limit, false)
}

/// The same for a program without input, and the processes that it leaves behind end with it.
pub fn capture_alone(cmd: Command, limit: Duration) -> std::io::Result<Captured> {
    capture_with(cmd, b"", limit, true)
}

fn capture_with(mut cmd: Command, stdin: &[u8], limit: Duration, alone: bool) -> std::io::Result<Captured> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let begin = Instant::now();
    let (mut child, group) = start(&mut cmd, stdin)?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(std::io::Error::other("no output pipes"));
    };
    let (stdout, stderr) = (Drain::new(stdout), Drain::new(stderr));
    let (code, elapsed) = finish(&mut child, &group, begin, limit, || false)?;
    if alone {
        group.kill();
    }
    // Who has left the group may still hold the output open.
    let soon = Instant::now() + LAST_WORDS;
    let until = if alone { soon } else { soon.max(begin + limit) };
    let (stdout, stderr) = (stdout.take(until), stderr.take(until));
    group.kill();
    Ok(Captured { code, stdout, stderr, elapsed })
}

/// Like [`capture`], but the output goes through two files, `name.stdout` and `name.stderr`, which are removed again.
/// For Wine: its background services inherit the output of the program that starts them and never close it, so a pipe
/// would not end.
pub fn capture_in_files(mut cmd: Command, stdin: &[u8], limit: Duration, name: &Path) -> std::io::Result<Captured> {
    let (out, err) = (name.with_extension("stdout"), name.with_extension("stderr"));
    cmd.stdout(File::create(&out)?).stderr(File::create(&err)?);
    let begin = Instant::now();
    let (mut child, group) = start(&mut cmd, stdin)?;
    let size = |file| std::fs::metadata(file).map_or(0, |m| m.len());
    let ended = finish(&mut child, &group, begin, limit, || size(&out).max(size(&err)) > MAX_CAPTURE as u64);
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
    fn processes_that_are_left_behind() {
        let start = Instant::now();
        let got = capture_alone(sh("sleep 30 & echo a"), Duration::from_secs(60)).unwrap();
        assert_eq!((got.code, got.out().as_str()), (Some(0), "a\n"));
        // One with a session of its own cannot be reached, but nobody waits for it.
        let got = capture_alone(sh("setsid sleep 8 & sleep 0.2; echo b"), Duration::from_secs(60)).unwrap();
        assert_eq!((got.code, got.out().as_str()), (Some(0), "b\n"));
        assert!(start.elapsed() < Duration::from_secs(8));
        // What they write in time belongs to the program.
        let got = capture(sh("(sleep 0.3; echo c) & echo b"), b"", Duration::from_secs(60)).unwrap();
        assert_eq!((got.code, got.out().as_str()), (Some(0), "b\nc\n"));
        let start = Instant::now();
        let got = capture(sh("sleep 30 & echo d"), b"", Duration::from_millis(300)).unwrap();
        assert_eq!((got.code, got.out().as_str()), (Some(0), "d\n"));
        assert!(start.elapsed() < Duration::from_secs(10));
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
