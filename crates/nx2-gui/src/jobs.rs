//! The output panel's log and the background work that writes to it:
//! closures on worker threads and `nx2` subprocesses whose output is
//! streamed line by line.

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Ok,
    Warn,
    Error,
    Cmd,
}

pub struct Line {
    pub time: String,
    pub level: Level,
    pub text: String,
}

/// Shared log plus the number of running jobs; cheap to clone into threads.
#[derive(Clone)]
pub struct Log {
    lines: Arc<Mutex<Vec<Line>>>,
    busy: Arc<AtomicUsize>,
    ctx: egui::Context,
}

impl Log {
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            lines: Arc::default(),
            busy: Arc::default(),
            ctx,
        }
    }

    pub fn push(&self, level: Level, text: impl Into<String>) {
        let time = crate::util::clock();
        let text = text.into();
        if let Ok(mut l) = self.lines.lock() {
            for t in text.lines() {
                l.push(Line {
                    time: time.clone(),
                    level,
                    text: t.to_string(),
                });
            }
            let n = l.len();
            if n > 20_000 {
                l.drain(..n - 20_000);
            }
        }
        self.ctx.request_repaint();
    }

    pub fn info(&self, t: impl Into<String>) {
        self.push(Level::Info, t)
    }
    pub fn ok(&self, t: impl Into<String>) {
        self.push(Level::Ok, t)
    }
    pub fn warn(&self, t: impl Into<String>) {
        self.push(Level::Warn, t)
    }
    pub fn error(&self, t: impl Into<String>) {
        self.push(Level::Error, t)
    }

    pub fn with_lines<R>(&self, f: impl FnOnce(&[Line]) -> R) -> R {
        let l = self.lines.lock().unwrap_or_else(|e| e.into_inner());
        f(&l)
    }

    pub fn clear(&self) {
        if let Ok(mut l) = self.lines.lock() {
            l.clear();
        }
    }

    pub fn busy(&self) -> usize {
        self.busy.load(Ordering::Relaxed)
    }

    /// Runs `f` on a worker thread, counted as a busy job.
    pub fn spawn(&self, f: impl FnOnce(&Log) + Send + 'static) {
        let log = self.clone();
        log.busy.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            f(&log);
            log.busy.fetch_sub(1, Ordering::Relaxed);
            log.ctx.request_repaint();
        });
    }

    /// Runs a program, streaming stdout and stderr into the log. `then`
    /// gets whether it exited successfully.
    pub fn command(
        &self,
        program: PathBuf,
        args: Vec<String>,
        then: impl FnOnce(&Log, bool) + Send + 'static,
    ) {
        self.spawn(move |log| {
            let shown: Vec<String> = args.iter().map(|a| quote(a)).collect();
            log.push(
                Level::Cmd,
                format!("$ {} {}", program.display(), shown.join(" ")),
            );
            let child = Command::new(&program)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();
            let mut child = match child {
                Ok(c) => c,
                Err(e) => {
                    log.error(format!(
                        "no se pudo ejecutar {}: {e} (revisa la ruta de nx2 en Configuración)",
                        program.display()
                    ));
                    then(log, false);
                    return;
                }
            };
            let out = child.stdout.take().map(|s| pipe(log.clone(), s, false));
            let err = child.stderr.take().map(|s| pipe(log.clone(), s, true));
            for t in [out, err].into_iter().flatten() {
                let _ = t.join();
            }
            let ok = match child.wait() {
                Ok(s) if s.success() => {
                    log.ok("terminado");
                    true
                }
                Ok(s) => {
                    log.error(format!("terminó con error ({s})"));
                    false
                }
                Err(e) => {
                    log.error(format!("error esperando al proceso: {e}"));
                    false
                }
            };
            then(log, ok);
        });
    }
}

fn quote(a: &str) -> String {
    if a.is_empty() || a.contains(|c: char| c.is_whitespace() || "'\"$\\[]()".contains(c)) {
        format!("'{}'", a.replace('\'', "'\\''"))
    } else {
        a.to_string()
    }
}

/// Reads a pipe on its own thread; progress redraws (`\r`) count as lines
/// but only every tenth one is kept, so bars do not flood the panel.
fn pipe(log: Log, s: impl Read + Send + 'static, stderr: bool) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut r = BufReader::new(s);
        let mut buf = Vec::new();
        let mut redraws = 0usize;
        loop {
            buf.clear();
            let Ok(n) = read_until_any(&mut r, &mut buf) else {
                break;
            };
            if n == 0 {
                break;
            }
            let ends_cr = buf.last() == Some(&b'\r');
            let text = String::from_utf8_lossy(&buf);
            let text = strip_ansi(text.trim_end());
            if text.trim().is_empty() {
                continue;
            }
            if ends_cr {
                redraws += 1;
                if redraws % 10 != 1 {
                    continue;
                }
            }
            let lower = text.to_ascii_lowercase();
            let level = if lower.starts_with("error") || lower.contains(" error:") {
                Level::Error
            } else if lower.starts_with("warning") || (stderr && lower.contains("warning")) {
                Level::Warn
            } else {
                Level::Info
            };
            log.push(level, text);
        }
    })
}

fn read_until_any(r: &mut impl BufRead, out: &mut Vec<u8>) -> std::io::Result<usize> {
    let mut total = 0;
    loop {
        let (done, used) = {
            let avail = r.fill_buf()?;
            if avail.is_empty() {
                return Ok(total);
            }
            match avail.iter().position(|&b| b == b'\n' || b == b'\r') {
                Some(i) => {
                    out.extend_from_slice(&avail[..=i]);
                    (true, i + 1)
                }
                None => {
                    out.extend_from_slice(avail);
                    (false, avail.len())
                }
            }
        };
        r.consume(used);
        total += used;
        if done {
            return Ok(total);
        }
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_colors_and_splits_on_carriage_returns() {
        assert_eq!(strip_ansi("\u{1b}[32mok\u{1b}[0m done"), "ok done");
        let mut r = BufReader::new(&b"a\rb\nc"[..]);
        let mut v = Vec::new();
        read_until_any(&mut r, &mut v).unwrap();
        assert_eq!(v, b"a\r");
        v.clear();
        read_until_any(&mut r, &mut v).unwrap();
        assert_eq!(v, b"b\n");
        v.clear();
        read_until_any(&mut r, &mut v).unwrap();
        assert_eq!(v, b"c");
    }

    #[test]
    fn quotes_shell_arguments() {
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("[x]"), "'[x]'");
    }
}
