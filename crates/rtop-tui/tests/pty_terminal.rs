// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for terminal drivers that never
// let a stalled terminal block a monitor for its clients. If your team
// needs expertise in raw-mode terminal I/O and pseudo-terminal testing then
// you can procure our services by sending an email to
// info@swedishembedded.com.

//! The real terminal driver against a pseudo-terminal: mode switches, frames
//! reaching the screen, input read on its own thread, mouse motion dropped
//! under backpressure while keys never are, a stalled terminal never
//! blocking the caller, and the terminal restored on drop.
//!
//! One test owns the process's standard streams for its whole run (they are
//! the pty's slave), so everything that touches them lives in it.

use std::ffi::{c_char, c_int, c_void};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{MouseButton, MouseEventKind};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use rtop_app::input::Key;
use rtop_tui::terminal::{Input, Term, restore, spawn_input};

#[repr(C)]
struct Winsize {
    rows: u16,
    cols: u16,
    xpixel: u16,
    ypixel: u16,
}

#[link(name = "util")]
unsafe extern "C" {
    fn openpty(
        master: *mut c_int,
        slave: *mut c_int,
        name: *mut c_char,
        termios: *const c_void,
        winsize: *const Winsize,
    ) -> c_int;
}

unsafe extern "C" {
    fn setpriority(which: c_int, who: u32, prio: c_int) -> c_int;
    fn dup(fd: c_int) -> c_int;
    fn dup2(from: c_int, to: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, n: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;
    fn fcntl(fd: c_int, cmd: c_int, arg: c_int) -> c_int;
    fn ioctl(fd: c_int, req: u64, arg: *const Winsize) -> c_int;
}

const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const O_NONBLOCK: c_int = 0o4000;
const TIOCSWINSZ: u64 = 0x5414;

/// The master side of a pseudo-terminal whose slave is the process's stdin
/// and stdout until dropped.
struct Pty {
    master: c_int,
    saved_in: c_int,
    saved_out: c_int,
}

impl Pty {
    fn new(cols: u16, rows: u16) -> Pty {
        let size = Winsize {
            rows,
            cols,
            xpixel: 0,
            ypixel: 0,
        };
        let (mut master, mut slave) = (0, 0);
        // SAFETY: openpty writes two descriptors; a null name and termios are allowed.
        let r = unsafe {
            openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        };
        assert_eq!(r, 0, "openpty");
        // SAFETY: plain descriptor plumbing on descriptors this function owns.
        unsafe {
            let flags = fcntl(master, F_GETFL, 0);
            fcntl(master, F_SETFL, flags | O_NONBLOCK);
            let saved_in = dup(0);
            let saved_out = dup(1);
            dup2(slave, 0);
            dup2(slave, 1);
            close(slave);
            Pty {
                master,
                saved_in,
                saved_out,
            }
        }
    }

    /// Everything the program wrote so far.
    fn drain(&self) -> String {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            // SAFETY: reads into a buffer of the stated length.
            let n = unsafe { read(self.master, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Reads until nothing arrives for a while.
    fn quiet(&self) -> String {
        let mut all = String::new();
        let mut idle = 0;
        while idle < 10 {
            let got = self.drain();
            idle = if got.is_empty() { idle + 1 } else { 0 };
            all.push_str(&got);
            std::thread::sleep(Duration::from_millis(20));
        }
        all
    }

    /// Runs `f` while another thread keeps reading, and returns what was written meanwhile.
    fn reading_during(&self, f: impl FnOnce()) -> String {
        let done = AtomicBool::new(false);
        let master = self.master;
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let pty = Pty {
                    master,
                    saved_in: -1,
                    saved_out: -1,
                };
                let mut all = String::new();
                while !done.load(Ordering::Relaxed) {
                    all.push_str(&pty.drain());
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::mem::forget(pty);
                all
            });
            f();
            std::thread::sleep(Duration::from_millis(300));
            done.store(true, Ordering::Relaxed);
            reader.join().unwrap()
        })
    }

    /// Reads until `done` accepts what arrived, or fails after a while.
    #[track_caller]
    fn until(&self, what: &str, done: impl Fn(&str) -> bool) -> String {
        let mut seen = String::new();
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end {
            seen.push_str(&self.drain());
            if done(&seen) {
                return seen;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for {what}; got {seen:?}");
    }

    fn type_in(&self, bytes: &[u8]) {
        let mut sent = 0;
        let end = Instant::now() + Duration::from_secs(10);
        while sent < bytes.len() && Instant::now() < end {
            // SAFETY: writes from a slice within its bounds.
            let n = unsafe {
                write(
                    self.master,
                    bytes[sent..].as_ptr().cast(),
                    bytes.len() - sent,
                )
            };
            if n > 0 {
                sent += n as usize;
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(sent, bytes.len(), "the terminal took the input");
    }

    /// Closes the master side: the terminal is gone.
    fn hang_up(&mut self) {
        // SAFETY: closes a descriptor this struct owns, once.
        unsafe { close(self.master) };
        self.master = -1;
    }

    fn resize(&self, cols: u16, rows: u16) {
        let size = Winsize {
            rows,
            cols,
            xpixel: 0,
            ypixel: 0,
        };
        // SAFETY: TIOCSWINSZ reads a winsize.
        assert_eq!(unsafe { ioctl(self.master, TIOCSWINSZ, &size) }, 0);
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // SAFETY: restores the descriptors saved in `new`.
        unsafe {
            dup2(self.saved_in, 0);
            dup2(self.saved_out, 1);
            close(self.saved_in);
            close(self.saved_out);
            if self.master >= 0 {
                close(self.master);
            }
        }
    }
}

const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1006h";
const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1015l\x1b[?1003l\x1b[?1002l\x1b[?1000l";

fn page(text: &str) -> impl FnOnce(&mut ratatui::Frame) + '_ {
    move |f| f.render_widget(Paragraph::new(Line::from(text.to_owned())), f.area())
}

/// A frame of `c` over the whole screen.
fn fill(c: char) -> impl FnOnce(&mut ratatui::Frame) {
    move |f| {
        let a = f.area();
        let line = c.to_string().repeat(usize::from(a.width));
        let lines: Vec<Line> = (0..a.height).map(|_| Line::from(line.clone())).collect();
        f.render_widget(Paragraph::new(lines), a);
    }
}

/// The writer thread has taken what start-up queued.
#[track_caller]
fn wait_ready(term: &Term) {
    let end = Instant::now() + Duration::from_secs(10);
    while !term.ready() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(term.ready());
}

/// The nice value of the thread of this process named `name`, as the kernel reports it.
/// Whether this process may raise a thread's priority (CAP_SYS_NICE).
fn may_raise_priority() -> bool {
    std::thread::spawn(|| {
        // SAFETY: PRIO_PROCESS (0) with who 0 is the calling thread; the thread ends right after.
        unsafe { setpriority(0, 0, -1) == 0 }
    })
    .join()
    .unwrap_or(false)
}

fn nice_of(name: &str) -> Option<i64> {
    for entry in std::fs::read_dir("/proc/self/task").ok()? {
        let dir = entry.ok()?.path();
        if std::fs::read_to_string(dir.join("comm")).ok()?.trim() == name {
            let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
            // Fields after the parenthesised name; nice is the 19th overall.
            let rest = stat.rsplit_once(')')?.1;
            return rest.split_whitespace().nth(16)?.parse().ok();
        }
    }
    None
}

fn recv(rx: &crossbeam_channel::Receiver<Input>) -> Input {
    rx.recv_timeout(Duration::from_secs(10))
        .expect("input arrives")
}

#[test]
fn the_terminal_driver_on_a_pseudo_terminal() {
    let mut pty = Pty::new(100, 40);

    // ----- entering: alternate screen, hidden cursor, mouse reporting only when asked.
    let mut term = Term::start(true).expect("terminal starts");
    // The driver's own panic hook restores the terminal, which would wait for a pty nobody
    // reads: a failing assertion reports itself and ends the process instead.
    std::panic::set_hook(Box::new(|info| {
        // Written to the real stderr: the test harness's capture would swallow `eprintln!`.
        let _ = writeln!(std::io::stderr(), "{info}");
        std::process::exit(101);
    }));
    let out = pty.until("the mode switches", |s| {
        s.contains("\x1b[?1000h\x1b[?1002h\x1b[?1006h")
    });
    assert!(out.contains("\x1b[?1049h"), "alternate screen: {out:?}");
    assert!(out.contains("\x1b[?25l"), "cursor hidden: {out:?}");
    assert!(out.find("\x1b[?1049h") < out.find(MOUSE_ON));
    assert_eq!(term.size(), (100, 40));
    wait_ready(&term);
    assert_eq!(format!("{term:?}"), "Term");

    // ----- a frame reaches the screen.
    assert!(term.draw(page("hello")).unwrap());
    let frame = pty.until("the frame", |s| {
        s.contains("hello") && s.contains("\x1b[?25l")
    });
    assert!(frame.contains("\x1b[?25l"), "frames hide the cursor");
    // Frames hide the cursor; one that asks for a cursor shows it where asked.
    assert!(
        term.draw(|f| f.set_cursor_position((2, 3))).unwrap(),
        "a frame with a cursor"
    );
    let shown = pty.until("the cursor", |s| s.contains("\x1b[?25h"));
    assert!(
        shown.contains("\x1b[4;3H"),
        "moved to column 3 of row 4: {shown:?}"
    );
    assert!(term.draw(page("hello")).unwrap());
    pty.until("the cursor hidden again", |s| s.contains("\x1b[?25l"));
    // The output thread runs at a higher priority than the main one when the process may.
    if may_raise_priority() {
        assert_eq!(nice_of("rtop-output"), Some(-5));
    }
    // An unchanged frame is drawn too (nothing new to send).
    assert!(term.draw(page("hello")).unwrap());

    // ----- the clipboard travels as OSC 52.
    term.copy("hi");
    pty.until("OSC 52", |s| s.contains("\x1b]52;c;aGk=\x07"));

    // ----- input is read on its own thread: keys, mouse, and the stop flag.
    let stop = Arc::new(AtomicBool::new(false));
    let rx = spawn_input(stop.clone());
    if may_raise_priority() {
        let end = Instant::now() + Duration::from_secs(5);
        while nice_of("rtop-input").is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(nice_of("rtop-input"), Some(-10));
    }
    pty.type_in(b"j");
    assert!(matches!(recv(&rx), Input::Key(k) if k == Key::ch('j')));
    pty.type_in(b"\x1b[<0;5;3M");
    match recv(&rx) {
        Input::Mouse(m) => {
            assert_eq!((m.column, m.row), (4, 2));
            assert_eq!(m.kind, MouseEventKind::Down(MouseButton::Left));
        }
        other => panic!("{other:?}"),
    }
    // The thread keeps running for as long as it is not told to stop.
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(Arc::strong_count(&stop), 2, "the input thread is alive");
    pty.type_in(b"k");
    assert!(matches!(recv(&rx), Input::Key(k) if k == Key::ch('k')));

    // ----- mouse motion is dropped when the consumer lags; keys never are.
    let mut flood = Vec::new();
    for _ in 0..700 {
        flood.extend_from_slice(b"\x1b[<35;5;3M");
    }
    flood.extend_from_slice(b"\x1b[<0;5;3M");
    flood.push(b'z');
    pty.type_in(&flood);
    // Let the thread read everything: the 512 slots fill, the rest is dropped, and the key waits.
    std::thread::sleep(Duration::from_millis(1500));
    let mut moves = 0;
    let mut clicks = 0;
    let key = loop {
        match recv(&rx) {
            Input::Mouse(m) if m.kind == MouseEventKind::Moved => moves += 1,
            Input::Mouse(m) if m.kind == MouseEventKind::Down(MouseButton::Left) => clicks += 1,
            Input::Key(k) => break k,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(clicks, 1, "a click is never dropped, it waits for room");
    assert_eq!(key, Key::ch('z'), "the key survived the flood");
    assert_eq!(
        moves, 512,
        "the queue is bounded and motion beyond it is dropped"
    );
    // Drags are motion too; a click is not dropped by the same rule.
    pty.type_in(b"\x1b[<32;1;1M");
    assert!(
        matches!(recv(&rx), Input::Mouse(m) if m.kind == MouseEventKind::Drag(MouseButton::Left))
    );

    // ----- stopping: the thread ends within a poll interval, and so does a dropped receiver.
    stop.store(true, Ordering::Relaxed);
    let end = Instant::now() + Duration::from_secs(5);
    while Arc::strong_count(&stop) > 1 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(Arc::strong_count(&stop), 1, "the input thread stopped");
    let stop2 = Arc::new(AtomicBool::new(false));
    drop(spawn_input(stop2.clone()));
    // Only motion arrives: it is the path that never blocks, and it must still notice the end.
    pty.type_in(b"\x1b[<35;5;3M");
    let end = Instant::now() + Duration::from_secs(5);
    while Arc::strong_count(&stop2) > 1 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
        pty.type_in(b"\x1b[<35;5;3M");
    }
    assert_eq!(
        Arc::strong_count(&stop2),
        1,
        "a closed channel ends the input thread"
    );
    let _ = pty.drain();

    // ----- a terminal that stops reading never blocks drawing.
    // A frame much larger than the pty's buffer leaves the writer thread stuck mid-write.
    pty.resize(600, 300);
    term.resized().unwrap();
    pty.until("the clear", |s| s.contains("\x1b[2J"));
    assert_eq!(term.size(), (600, 300));
    assert!(term.draw(fill('a')).unwrap());
    // The writer takes the first frame and stays stuck on it.
    std::thread::sleep(Duration::from_millis(1500));
    // Two different frames fill the two slots; the third is skipped, not waited for.
    assert!(term.draw(fill('b')).unwrap());
    assert!(term.ready(), "one slot is still free");
    assert!(term.draw(fill('c')).unwrap());
    assert!(!term.ready());
    let started = Instant::now();
    assert!(
        !term.draw(fill('d')).unwrap(),
        "no room: the frame is skipped"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "and nothing waited"
    );
    // Once the terminal reads again drawing resumes.
    let _ = pty.quiet();
    assert!(term.ready());
    assert!(term.draw(page("again")).unwrap());
    pty.until("the resumed frame", |s| s.contains("again"));

    // ----- a frame lost to a full queue makes the next one repaint everything.
    let _ = pty.quiet();
    assert!(term.draw(fill('e')).unwrap());
    // The writer takes this frame and is stuck on it; one more waits in the queue.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(term.draw(fill('f')).unwrap());
    assert!(term.ready(), "one slot is still free");
    // A new window size clears the screen (a frame) and then the drawing finds no room.
    pty.resize(500, 250);
    assert!(term.draw(fill('g')).unwrap());
    assert!(!term.ready(), "the clear took the last slot");
    let seen = pty.quiet();
    assert!(
        seen.contains('e') && seen.contains('f'),
        "the frames that were queued arrive"
    );
    assert!(
        !seen.contains('g'),
        "the frame that found no room never reached the screen"
    );
    assert!(term.ready());
    assert!(term.draw(fill('h')).unwrap());
    let repaint = pty.quiet();
    assert!(repaint.contains('h'));
    assert!(
        repaint.contains("\x1b[2J"),
        "after a lost frame the screen is cleared first"
    );
    assert!(term.draw(fill('i')).unwrap());
    let next = pty.quiet();
    assert!(next.contains('i'));
    assert!(!next.contains("\x1b[2J"), "and only once");

    // ----- leaving restores the terminal.
    let out = pty.reading_during(|| drop(term));
    assert!(out.contains(MOUSE_OFF), "{out:?}");
    assert!(out.contains("\x1b[?25h"), "cursor shown: {out:?}");
    assert!(out.find(MOUSE_OFF) < out.find("\x1b[?1049l"));
    // Restoring twice is harmless.
    let again = pty.reading_during(restore);
    assert!(again.contains(MOUSE_OFF));
    let _ = pty.quiet();

    // ----- without mouse support no mouse mode is switched on.
    let mut term = Term::start(false).expect("terminal starts");
    let out = pty.until("the alternate screen", |s| s.contains("\x1b[?1049h"));
    assert!(!out.contains("\x1b[?1000h"), "{out:?}");

    // ----- a terminal that went away never makes drawing wait. Whether a frame can still be
    // laid out depends on whether a size can be found without it (`tput` needs a TERM that CI
    // and services may lack); where none can, the error ends the session (the executable's
    // pty tests pin that), so either outcome is allowed here, a stall is not.
    pty.hang_up();
    for i in 0..5 {
        let started = Instant::now();
        let _ = term.draw(fill(char::from(b'a' + i)));
        assert!(started.elapsed() < Duration::from_secs(1), "frame {i}");
    }
    drop(term);
    std::io::stdout().flush().ok();
}
