mod doc;
mod log;
mod run;
mod term;
mod view;
mod watch;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io::{IsTerminal, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{Receiver, RecvError, Select, Sender, TrySendError};
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, Event, KeyCode,
    KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, DisableLineWrap, EnableLineWrap,
    EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode,
};
use ratatui::crossterm::{execute, queue};
use ratatui::layout::Size;
use ratatui::{DefaultTerminal, Terminal};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::process::Signal;
use signal_hook::consts::{SIGCHLD, SIGHUP, SIGINT, SIGQUIT, SIGTERM};

const USAGE: &str = "Usage: stepbook [--touch] [--log PATH | --no-log] [--shared-log] FILE";

const HELP: &str = "\
stepbook shows a Markdown runbook and runs its bash blocks one at a time.

Usage: stepbook [--touch] [--log PATH | --no-log] [--shared-log] FILE

Arguments:
  FILE           The Markdown runbook.

Options:
  --touch        Touch mode, for a phone: tap a block to select it, tap it twice to
                 run it. stepbook takes the mouse.
  --log PATH     Write the log to PATH. The default is FILE with the extension .log.
  --no-log       Write no log.
  --shared-log   Let the group of the log read it: mode 0640, not 0600.
  -h, --help     Print this help.
  -V, --version  Print the version.";

#[derive(Debug, PartialEq)]
enum Command {
    Open(Args),
    Help,
    Version,
}

#[derive(Debug, PartialEq)]
struct Args {
    file: PathBuf,
    log: Option<PathBuf>,
    /// Touch mode (spec 7.5).
    touch: bool,
    /// The group of the log reads it (spec 12.1).
    shared_log: bool,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut file = None;
    let mut log = None;
    let mut no_log = false;
    let mut shared_log = false;
    let mut touch = false;
    let mut args = args.into_iter();
    let mut options_end = false;
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy();
        if options_end || !text.starts_with('-') || text == "-" {
            if file.is_some() {
                return Err(format!("unexpected argument '{text}'"));
            }
            file = Some(PathBuf::from(arg));
            continue;
        }
        match &*text {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "--" => options_end = true,
            "--no-log" => no_log = true,
            "--shared-log" => shared_log = true,
            "--touch" => touch = true,
            "--log" => match args.next() {
                Some(path) if !path.is_empty() => {
                    log = Some(set_once(log, PathBuf::from(path))?);
                }
                _ => return Err("--log needs a PATH".into()),
            },
            // The bytes of the argument, not its text: a path need not be
            // UTF-8.
            _ => match arg.as_bytes().strip_prefix(b"--log=") {
                Some([]) => return Err("--log needs a PATH".into()),
                Some(path) => log = Some(set_once(log, PathBuf::from(OsStr::from_bytes(path)))?),
                None => return Err(format!("unknown option '{text}'")),
            },
        }
    }
    let Some(file) = file else {
        return Err("the FILE argument is missing".into());
    };
    if no_log && shared_log {
        return Err("use --no-log or --shared-log, not both".into());
    }
    let log = match (log, no_log) {
        (Some(_), true) => return Err("use --log or --no-log, not both".into()),
        (Some(path), false) => Some(path),
        (None, true) => None,
        (None, false) => Some(file.with_extension("log")),
    };
    Ok(Command::Open(Args {
        file,
        log,
        touch,
        shared_log,
    }))
}

fn set_once(old: Option<PathBuf>, new: PathBuf) -> Result<PathBuf, String> {
    match old {
        Some(_) => Err("--log is given twice".into()),
        None => Ok(new),
    }
}

fn io_message(error: &std::io::Error) -> String {
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(end) => text[..end].to_string(),
        None => text,
    }
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Open(args)) => args,
        Ok(Command::Help) => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Ok(Command::Version) => {
            println!("stepbook {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            let message = doc::escaped_text(&message);
            print_error(&format!(
                "stepbook: {message}\n{USAGE}\nFor more information, run 'stepbook --help'."
            ));
            return ExitCode::from(2);
        }
    };
    match open(&args) {
        Ok(Exit::Quit) => ExitCode::SUCCESS,
        Ok(Exit::Signal(signal)) => {
            // Dies of the signal, as it would have without the cleanup.
            let _ = signal_hook::low_level::emulate_default_handler(signal);
            ExitCode::FAILURE
        }
        Err(message) => {
            print_error(&format!("stepbook: {}", doc::escaped_text(&message)));
            ExitCode::FAILURE
        }
    }
}

/// Writes an error on stderr. eprintln would panic if stderr fails, as
/// after a SIGHUP, when the terminal is gone.
fn print_error(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

#[derive(Debug, PartialEq)]
enum Exit {
    Quit,
    /// SIGTERM, SIGHUP, SIGINT or SIGQUIT.
    Signal(i32),
}

fn open(args: &Args) -> Result<Exit, String> {
    let text = read_runbook(&args.file)?;
    // Each run would append to the runbook (spec 4).
    if let Some(log) = &args.log
        && run::same_file(&args.file, log)
    {
        let log = log.display();
        return Err(format!(
            "give a log with --log PATH, or --no-log: {log} is the runbook itself"
        ));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(bash) = run::find_in_path("bash", &path) else {
        return Err("cannot find bash on the PATH".into());
    };
    let dir = std::env::current_dir()
        .map_err(|e| format!("cannot read the current directory: {}", io_message(&e)))?;
    let dir = run::start_dir(dir, std::env::var_os("PWD"));
    if !std::io::stdout().is_terminal() {
        return Err("run stepbook in a terminal: its output is not a terminal".into());
    }
    // The runs get absolute paths (spec 8.2).
    let file = dir.join(&args.file);
    let log_path = args.log.as_ref().map(|log| dir.join(log));
    // The log opens before the workspace exists: a startup error leaves
    // nothing to clean up.
    let log = match &log_path {
        Some(path) => Some(log::open(path, args.shared_log).map_err(|e| {
            let reason = io_message(&e);
            let path = path.display();
            format!("give another --log PATH, or --no-log: cannot open the log {path}: {reason}")
        })?),
        None => None,
    };
    let doc = doc::parse(&text);
    let (sender, control) = crossbeam_channel::unbounded();
    // Before the workspace exists, so that these signals always delete it,
    // with the state files of the runs. In raw mode, ctrl-c and ctrl-\ are
    // keys: SIGINT and SIGQUIT come only from kill.
    let mut signals = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT, SIGQUIT])
        .map_err(|e| format!("cannot handle signals: {}", io_message(&e)))?;
    // With SIGCHLD ignored, which a parent can leave through exec, the
    // kernel reaps the wrappers on its own: their exit status would be lost,
    // and their pid free before the hang-up of their session. Any handler
    // stops that.
    signal_hook::flag::register(SIGCHLD, Arc::default())
        .map_err(|e| format!("cannot handle signals: {}", io_message(&e)))?;
    let signal_sender = sender.clone();
    std::thread::spawn(move || {
        for signal in signals.forever() {
            let _ = signal_sender.send(Control::Signal(signal));
        }
    });
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR");
    let parent = run::workspace_parent(runtime_dir, std::env::temp_dir());
    let fail = |e: std::io::Error| {
        format!(
            "cannot create the workspace in {}: {}",
            parent.display(),
            io_message(&e)
        )
    };
    let workspace = run::Workspace::create(&parent).map_err(fail)?;
    let state = run::State::new(dir, std::env::vars_os());
    let session = run::Session::new(workspace, bash, state, file, log_path).map_err(fail)?;
    let mut terminal = set_up_terminal(session.workspace(), args.touch)
        .map_err(|e| format!("cannot set up the terminal: {}", io_message(&e)))?;
    let background = terminal_input()
        .ok()
        .and_then(|input| query_background(input.as_fd(), &mut std::io::stdout(), QUERY_WAIT));
    let title = args.file.file_name().unwrap_or(args.file.as_os_str());
    let mut view = view::View::new(doc, title.to_string_lossy().into_owned());
    view.background = background;
    view.touch = args.touch;
    let mut app = App::new(view, session, crossbeam_channel::tick(TICK));
    app.text = text;
    if std::env::var_os("HERDR_PANE_ID").is_some() {
        app.herdr = run::find_in_path("herdr", &path);
    }
    let failed = sender.clone();
    let (log, thread) = log
        .map(|file| {
            log::spawn(file, move |error| {
                let text = format!("cannot write the log: {}", io_message(&error));
                let _ = failed.send(Control::Log(text));
            })
        })
        .unzip();
    app.log = log;
    let changes = sender.clone();
    let file = app.session.file();
    let pending = app.reload_pending.clone();
    if let Err(e) = watch::spawn(file, pending, move || {
        changes.send(Control::Changed).is_ok()
    }) {
        let reason = io_message(&e);
        app.notify(format!("ctrl-r reloads: no watch of the runbook: {reason}"));
    }
    std::thread::spawn(move || read_terminal(sender));
    let result = event_loop(&mut terminal, &mut app, &control);
    run::end_runs();
    restore_terminal();
    // In ratatui-core 0.1.2, the drop of a terminal shows the cursor, and
    // reports a failure with eprintln, which panics when the terminal is
    // gone, as after a SIGHUP: stepbook would end with 101, not die of the
    // signal. restore_terminal shows the cursor.
    std::mem::forget(terminal);
    // The runs that stepbook stopped send their last output and their end
    // now: their section in the log ends with its END line (spec 11).
    app.drain_runs(&control, LOG_WAIT);
    drop(app.log.take());
    if let Some(thread) = thread {
        log::wait(&thread, LOG_WAIT);
    }
    result.map_err(|e| format!("terminal error: {}", io_message(&e)))
}

/// Enters raw mode and the alternate screen, and turns autowrap off: a
/// character that the terminal draws wider than ratatui counts must not
/// wrap into the row below and move what is there. Bracketed paste is on,
/// so that a paste never arrives as keys: a line feed in it would run the
/// selected block. In touch mode, the terminal reports the presses and
/// the releases of the mouse buttons, and the wheel (spec 7.5).
///
/// The panic hook deletes the workspace, restores the terminal, and ends
/// stepbook: after a panic in another thread, the main thread would go on
/// drawing on the restored terminal. A panic of vt100 is the exception:
/// term.rs catches it. stepbook sets up the terminal itself:
/// the panic hook of ratatui 0.30.2 reports a failed restore with eprintln,
/// which panics again when the terminal is gone, and the process aborts.
fn set_up_terminal(workspace: &Path, touch: bool) -> std::io::Result<DefaultTerminal> {
    let default_hook = std::panic::take_hook();
    let workspace = workspace.to_owned();
    std::panic::set_hook(Box::new(move |info| {
        if term::in_vt100() {
            return;
        }
        run::end_runs();
        let _ = std::fs::remove_dir_all(&workspace);
        restore_terminal();
        default_hook(info);
        std::process::exit(101);
    }));
    let set_up = || {
        enable_raw_mode()?;
        let mut stdout = std::io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            DisableLineWrap,
            EnableBracketedPaste
        )?;
        // Without --touch, a program before stepbook can have left the
        // reports on: they would take the selection of the terminal.
        mouse_reports(&mut stdout, touch)?;
        Terminal::new(CrosstermBackend::new(stdout))
    };
    set_up().inspect_err(|_| restore_terminal())
}

/// Turns on the reports of the presses and releases of the mouse buttons,
/// with the wheel (mode 1000), in the SGR encoding (mode 1006). Not the
/// reports of motion (modes 1002 and 1003), which crossterm's
/// EnableMouseCapture turns on too: a finger has no pointer to move, and
/// each move of a mouse would wake stepbook for nothing.
const MOUSE_ON: &[u8] = b"\x1b[?1000h\x1b[?1006h";

/// Turns the reports of the mouse on or off.
fn mouse_reports(out: &mut impl Write, on: bool) -> std::io::Result<()> {
    match on {
        true => out.write_all(MOUSE_ON)?,
        false => queue!(out, DisableMouseCapture)?,
    }
    out.flush()
}

/// The input of the terminal, where crossterm reads the keys: stdin if it
/// is a terminal, else /dev/tty.
fn terminal_input() -> std::io::Result<OwnedFd> {
    let stdin = std::io::stdin();
    match stdin.is_terminal() {
        true => stdin.as_fd().try_clone_to_owned(),
        false => Ok(std::fs::File::open("/dev/tty")?.into()),
    }
}

/// How long stepbook waits for the answers of the terminal at startup. A
/// terminal answers the query of its device attributes at once: the wait
/// ends there.
const QUERY_WAIT: Duration = Duration::from_millis(500);

/// The most bytes that stepbook keeps while it waits for the answers. The
/// bytes of a paste do not count.
const MAX_ANSWERS: usize = 4096;

const PASTE_START: [u8; 6] = *b"\x1b[200~";
const PASTE_END: [u8; 6] = *b"\x1b[201~";

/// How long the query waits for the next byte of a paste, or of the start
/// of one, past the end of its own wait: crossterm would read the rest of
/// the paste as keys. A terminal that never ends a paste must not hold the
/// startup forever.
const PASTE_WAIT: Duration = Duration::from_secs(5);

/// Asks the terminal for its background color (OSC 11), then for its
/// device attributes (DA1), and returns the color, as red, green and blue
/// (spec 5.3). A terminal answers in order, and every terminal answers DA1:
/// one that does not know OSC 11 gives no color, and stepbook waits no
/// longer. The keys typed before the answers are lost: they would arrive
/// mixed with them.
///
/// It reads a byte at a time, so that it never takes the start of a paste
/// after the answers. A paste that starts before them, it drops to its
/// end: crossterm would read the rest of the paste as keys, and a line
/// feed in it would run the selected block (spec 7.1).
fn query_background(
    input: BorrowedFd,
    output: &mut impl Write,
    wait: Duration,
) -> Option<(u8, u8, u8)> {
    output.write_all(b"\x1b]11;?\x1b\\\x1b[c").ok()?;
    output.flush().ok()?;
    let end = Instant::now() + wait;
    let mut answers = Vec::new();
    // While a paste goes on, its last bytes.
    let mut paste: Option<[u8; 6]> = None;
    loop {
        let answered = answers.last() == Some(&b'c') && device_attributes(&answers).is_some();
        let pasting =
            paste.is_some() || (1..PASTE_START.len()).any(|n| answers.ends_with(&PASTE_START[..n]));
        if !pasting && (answered || answers.len() >= MAX_ANSWERS) {
            break;
        }
        let left = match pasting {
            true => PASTE_WAIT,
            false => end.saturating_duration_since(Instant::now()),
        };
        let Some(byte) = read_byte(input, left) else {
            break;
        };
        match &mut paste {
            Some(window) => {
                window.rotate_left(1);
                let [.., last] = window;
                *last = byte;
                if *window == PASTE_END {
                    paste = None;
                }
            }
            None => {
                answers.push(byte);
                if answers.ends_with(&PASTE_START) {
                    paste = Some([0; 6]);
                }
            }
        }
    }
    parse_background(&answers)
}

fn read_byte(input: BorrowedFd, wait: Duration) -> Option<u8> {
    let timeout = Timespec::try_from(wait).unwrap_or_default();
    let mut fds = [PollFd::new(&input, PollFlags::IN)];
    loop {
        match rustix::event::poll(&mut fds, Some(&timeout)) {
            Ok(0) => return None,
            Ok(_) => break,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return None,
        }
    }
    let mut byte = [0];
    match rustix::io::read(input, &mut byte) {
        Ok(1) => Some(byte[0]),
        _ => None,
    }
}

/// Where the answer to DA1 starts in `bytes`, if they hold all of it:
/// `ESC [ ?`, then digits and semicolons, then `c`.
fn device_attributes(bytes: &[u8]) -> Option<usize> {
    (0..bytes.len()).find(|&i| {
        let Some(rest) = bytes[i..].strip_prefix(b"\x1b[?") else {
            return false;
        };
        let end = rest.iter().position(|b| !b.is_ascii_digit() && *b != b';');
        end.is_some_and(|end| rest[end] == b'c')
    })
}

/// The color in the answer to OSC 11 in `bytes`, before the answer to DA1:
/// `ESC ] 11 ; rgb:R/G/B`, ended by BEL or by `ESC \`, where R, G and B
/// have 1 to 4 hex digits each.
fn parse_background(bytes: &[u8]) -> Option<(u8, u8, u8)> {
    let bytes = &bytes[..device_attributes(bytes).unwrap_or(bytes.len())];
    let start = bytes.windows(5).position(|w| w == b"\x1b]11;")? + 5;
    let rest = &bytes[start..];
    let end = rest.iter().position(|&b| b == 0x07 || b == 0x1b)?;
    let text = std::str::from_utf8(&rest[..end]).ok()?;
    let mut values = text.strip_prefix("rgb:")?.split('/').map(|hex| {
        let ok = (1..=4).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit());
        let value = u32::from_str_radix(hex, 16).ok().filter(|_| ok)?;
        // A value of n digits is a fraction of 16^n - 1.
        let max = (1u32 << (4 * hex.len())) - 1;
        u8::try_from((value * 255 + max / 2) / max).ok()
    });
    let rgb = (values.next()??, values.next()??, values.next()??);
    values.next().is_none().then_some(rgb)
}

/// Ignores errors: after a SIGHUP, the terminal is gone.
fn restore_terminal() {
    let _ = execute!(
        std::io::stdout(),
        EndSynchronizedUpdate,
        EnableLineWrap,
        DisableBracketedPaste,
        // Without --touch too: the panic hook does not know the mode, and
        // the reports are off already.
        DisableMouseCapture,
        Show
    );
    let _ = disable_raw_mode();
    let _ = execute!(std::io::stdout(), LeaveAlternateScreen);
}

/// Runbooks are a few KB: the largest of ~/dev/claude/runbooks had 22 KB
/// on 2026-11-09. The view lays out the whole file at each width.
const MAX_FILE: u64 = 1024 * 1024;

/// Reads a runbook, which must be a regular file of at most `MAX_FILE`
/// bytes: a link to /dev/zero would fill the memory. The check is on the
/// path, then on the file that the open gave, and the open never blocks:
/// a reload reads the runbook on the main thread, where a FIFO renamed
/// onto its name, or a lease that another process holds on it, would
/// stop stepbook. Its lines must nest at most `doc::MAX_NESTING` levels.
fn read_runbook(path: &Path) -> Result<String, String> {
    use rustix::fs::OFlags;
    let fail = |reason: String| format!("cannot read {}: {reason}", path.display());
    // Before the open too: the open of a device, such as a serial port,
    // can act on it.
    let metadata = std::fs::metadata(path).map_err(|e| fail(io_message(&e)))?;
    if !metadata.is_file() {
        return Err(fail("not a regular file".into()));
    }
    let flags = (OFlags::NONBLOCK | OFlags::NOCTTY).bits();
    let file = (std::fs::OpenOptions::new().read(true))
        .custom_flags(flags as i32)
        .open(path)
        .map_err(|e| fail(io_message(&e)))?;
    let metadata = file.metadata().map_err(|e| fail(io_message(&e)))?;
    if !metadata.is_file() {
        return Err(fail("not a regular file".into()));
    }
    let mut bytes = Vec::new();
    (file.take(MAX_FILE + 1).read_to_end(&mut bytes)).map_err(|e| fail(io_message(&e)))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(fail("the file is larger than 1 MB".into()));
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if doc::nesting(&text) > doc::MAX_NESTING {
        return Err(fail(
            "a line nests more than 1,000 levels of quotes, lists or indent".into(),
        ));
    }
    Ok(text)
}

/// What the event loop reacts to. The main thread owns all the state,
/// and the other threads only send these (spec 13).
enum Control {
    /// An event of the terminal, and when it came.
    Terminal(std::io::Result<Event>, Instant),
    Signal(i32),
    /// A write to the log failed, as this text says.
    Log(String),
    /// The runbook changed on disk (spec 10).
    Changed,
}

/// Sends the terminal events, until the first error.
fn read_terminal(control: Sender<Control>) {
    loop {
        let event = event::read();
        let failed = event.is_err();
        if control
            .send(Control::Terminal(event, Instant::now()))
            .is_err()
            || failed
        {
            return;
        }
    }
}

/// A block that has run: its terminal, and its run while it runs.
struct Ran {
    screen: Arc<term::Shared>,
    run: Option<run::Run>,
    started: Instant,
    ended: Option<Instant>,
    /// The run in the messages to the log, unless it writes no section.
    log_id: Option<u64>,
    /// The code that ran: a reload marks the block if its code changed.
    code: String,
    /// Whether the terminal of the run hid input at the last tick: a block
    /// waits for input when it does on two ticks in a row (spec 6.2).
    hid: bool,
}

struct App {
    view: view::View,
    session: run::Session,
    /// The blocks that have run, by index. A map: a crafted runbook can
    /// hold 80,000 blocks, and few of them run.
    ran: BTreeMap<usize, Ran>,
    /// The blocks whose output changed since the last frame: their rows are
    /// made once a frame, not once a read of the PTY.
    changed: BTreeSet<usize>,
    /// While blocks run, a tick updates their time and blinks their glyph.
    ticks: Receiver<Instant>,
    /// The question in the footer, which the next key answers.
    question: Option<Question>,
    /// When the frame of the last question left stepbook, or none until
    /// it does: a tap on Yes in its first second does nothing (spec 7.5).
    asked: Option<Instant>,
    /// When the frame after the last resize or reload left stepbook, or
    /// none until it does: both move every target, and a tap in the next
    /// second does nothing (spec 7.5).
    reshaped: Option<Instant>,
    /// When the frame after the last tap that changed the buttons, the
    /// scroll or the selection, or after the last turn of the wheel that
    /// moved the selection, left stepbook, or none until it does: a tap on
    /// the bar soon after does nothing (spec 7.5).
    bar_changed: Option<Instant>,
    /// A pause of the keys started, and lasts until 1 s after the frame
    /// that shows it leaves stepbook.
    pause_pending: bool,
    /// In touch mode, the terminal has the mouse, so that the next tap
    /// opens its keyboard (spec 7.5).
    mouse_lent: bool,
    /// The size of the terminal: that of the last resize, or that of the
    /// first event before one.
    terminal_size: Option<Size>,
    /// In touch mode, the keyboard of the phone is up, as a key that came
    /// while the mouse was lent, or the last resize, shows. Unknown counts
    /// as down (spec 7.5).
    keyboard_up: bool,
    /// When the last tap came, on anything: the tap after two taps that
    /// came at once is no second tap (spec 7.5).
    tapped: Option<Instant>,
    /// For each row of the screen, the block that the last frame showed
    /// there, and when the frame that last changed that block left
    /// stepbook, or none until it does: output and reloads move the rows,
    /// and a tap aimed at the block before would hit another one (spec
    /// 7.5).
    rows: Vec<(Option<usize>, Option<Instant>)>,
    notice_until: Option<Instant>,
    /// Until when keys do nothing: see `PAUSE`.
    paused_until: Option<Instant>,
    /// While stepbook stops the runs to quit: when it kills those left.
    stopping: Option<Instant>,
    log: Option<Sender<log::Message>>,
    /// The messages that wait for room in the channel of the log.
    log_queue: VecDeque<log::Message>,
    /// The text of the runbook when stepbook last read it (spec 10).
    text: String,
    /// A change of the runbook waits in the control channel: the watcher
    /// sends no other until the loop takes it.
    reload_pending: Arc<AtomicBool>,
    /// The run of a block that a reload removed has ended: the block goes
    /// at the next frame.
    reapply: bool,
    /// A block started to wait for input: the next frame rings the bell
    /// (spec 6.2).
    bell: bool,
    /// The herdr program, if stepbook runs in a pane of herdr.
    herdr: Option<PathBuf>,
    /// In touch mode, the block of the last tap in the document view, and
    /// when it came: a second tap on it soon after runs it (spec 7.5).
    last_tap: Option<(usize, Instant)>,
}

/// A question in the footer (spec 7.4).
#[derive(Debug, PartialEq)]
enum Question {
    /// Re-run block i.
    Rerun(usize),
    Quit,
    /// Send a paste of lines, or with a control character, to the program
    /// of a block, which did not turn on bracketed paste (spec 7.2).
    Paste {
        block: usize,
        bytes: Vec<u8>,
        lines: usize,
    },
}

/// How long stepbook waits, once it stopped the runs, for their end to
/// reach the log (spec 11).
const LOG_WAIT: Duration = Duration::from_secs(1);

/// How long the runs have to end after SIGHUP, when stepbook quits (spec
/// 11).
const STOP_WAIT: Duration = Duration::from_secs(2);

/// How long a notification shows (spec 6.1).
const NOTICE: Duration = Duration::from_secs(3);

/// How long keys do nothing after stepbook stopped sending them to a
/// program on its own (spec 7.2), or after a reload that moved the
/// selection or changed its code (spec 10).
const PAUSE: Duration = Duration::from_secs(1);

enum Incoming {
    Control(Control),
    Tick,
    Run(usize, run::Event),
}

/// The notification of the mouse that stepbook lends to the terminal,
/// for its keyboard (spec 7.5).
const KEYBOARD: &str = "tap the screen to show the keyboard";

/// The notification of a tap that a guard dropped (spec 7.5).
const MOVED: &str = "screen moved: tap again";

/// The most bytes of the line editor (spec 7.5): the line mode of the
/// kernel keeps at most 4,095 bytes of a line, and the footer measures the
/// whole line at each frame.
const MAX_LINE: usize = 4095;

/// The most time between the two taps of a double tap, which runs a block
/// in touch mode (spec 7.5).
const DOUBLE_TAP: Duration = Duration::from_millis(400);

/// The least time between the two taps of a double tap (spec 7.5). A
/// finger takes longer to tap again: two taps that come closer are two
/// taps that the network delivered at once.
const TAP_GAP: Duration = Duration::from_millis(50);

/// The blink of the glyph of a running block, and the update of its time
/// (spec 6.2).
const TICK: Duration = Duration::from_millis(500);

/// After output, the loop reads the next events for this long before it
/// draws: a program that prints a lot redraws the view at most this often.
const FRAME: Duration = Duration::from_millis(16);

impl App {
    fn new(view: view::View, session: run::Session, ticks: Receiver<Instant>) -> App {
        App {
            view,
            session,
            ran: BTreeMap::new(),
            changed: BTreeSet::new(),
            ticks,
            question: None,
            asked: None,
            // The first frame replaces the screen, as a resize does.
            reshaped: None,
            bar_changed: Instant::now().checked_sub(PAUSE),
            pause_pending: false,
            mouse_lent: false,
            terminal_size: None,
            keyboard_up: false,
            tapped: None,
            rows: Vec::new(),
            notice_until: None,
            paused_until: None,
            stopping: None,
            log: None,
            log_queue: VecDeque::new(),
            text: String::new(),
            reload_pending: Arc::default(),
            reapply: false,
            bell: false,
            herdr: None,
            last_tap: None,
        }
    }

    /// The next event, a control event first, until `deadline`, or with no
    /// end. An error means that the thread that reads the keys stopped.
    /// While the channel of the log is full, the runs that write to the
    /// log wait: their readers stop, and so do their programs.
    fn next(
        &mut self,
        control: &Receiver<Control>,
        deadline: Option<Instant>,
    ) -> Option<Result<Incoming, RecvError>> {
        loop {
            if let Ok(event) = control.try_recv() {
                return Some(Ok(Incoming::Control(event)));
            }
            let full = (self.log.as_ref()).filter(|_| !self.log_queue.is_empty());
            let runs: Vec<_> = (self.ran.iter())
                .filter(|(_, ran)| full.is_none() || ran.log_id.is_none())
                .filter_map(|(&i, ran)| Some((i, ran.run.as_ref()?)))
                .collect();
            // Not biased among the runs, so that no run's output waits for
            // another's.
            let mut select = Select::new();
            select.recv(control);
            // Without runs, the tick would only wake the loop. With runs, it
            // is operation 1 of the select, after the control channel.
            let running = self.ran.values().any(|ran| ran.run.is_some());
            if running {
                select.recv(&self.ticks);
            }
            if let Some(log) = full {
                select.send(log);
            }
            for (_, run) in &runs {
                select.recv(&run.events);
            }
            let operation = match deadline {
                Some(deadline) => select.select_deadline(deadline).ok()?,
                None => select.select(),
            };
            let send = 1 + usize::from(running);
            let first_run = send + usize::from(full.is_some());
            match (operation.index(), full) {
                (0, _) => return Some(operation.recv(control).map(Incoming::Control)),
                (1, _) if running => {
                    let _ = operation.recv(&self.ticks);
                    return Some(Ok(Incoming::Tick));
                }
                (n, Some(log)) if n == send => {
                    let message = self.log_queue.pop_front();
                    let message = message.expect("the log is full only with a queue");
                    match operation.send(log, message) {
                        Ok(()) => send_queued(log, &mut self.log_queue),
                        // The thread of the log ended.
                        Err(_) => self.log_queue.clear(),
                    }
                }
                (n, _) => {
                    let (i, run) = runs[n - first_run];
                    let event = operation.recv(&run.events);
                    let event = event.expect("a reader sends the exit status before it stops");
                    return Some(Ok(Incoming::Run(i, event)));
                }
            }
        }
    }

    /// The run of block `i`, while it runs.
    fn run_of(&self, i: usize) -> Option<&run::Run> {
        self.ran.get(&i)?.run.as_ref()
    }

    fn runs(&self) -> impl Iterator<Item = (usize, &run::Run)> {
        (self.ran.iter()).filter_map(|(&i, ran)| Some((i, ran.run.as_ref()?)))
    }

    /// When the loop must wake up with no event: at the end of the
    /// notification, and when the runs that stop get SIGKILL.
    fn deadline(&self) -> Option<Instant> {
        [self.notice_until, self.stopping]
            .into_iter()
            .flatten()
            .min()
    }

    /// The frame of now shows the screen of `size`: the rows whose block
    /// changed wait for `shown` to start their guard.
    fn drawn(&mut self, size: Size) {
        // The full-screen view shows no row of the document: the rows
        // compare with the last frame of the document.
        if let view::Mode::Full(_) = self.view.mode {
            return;
        }
        let blocks = self.view.row_blocks(size);
        self.rows.resize(blocks.len(), (None, None));
        for (row, block) in self.rows.iter_mut().zip(blocks) {
            if row.0 != block {
                *row = (block, None);
            }
        }
    }

    /// A frame that shows the state of now left stepbook `at` that time.
    /// The guards and the pause that wait for it start then: on a slow
    /// link, a held frame leaves the old one on the screen, and the user
    /// acts on it (spec 7.5).
    fn shown(&mut self, at: Instant) {
        self.asked.get_or_insert(at);
        self.bar_changed.get_or_insert(at);
        self.reshaped.get_or_insert(at);
        for (_, changed) in &mut self.rows {
            changed.get_or_insert(at);
        }
        if std::mem::take(&mut self.pause_pending) {
            let until = at + PAUSE;
            self.paused_until = Some(until);
            // The footer says so until the end (spec 7.2).
            self.notice_until = self.notice_until.map(|notice| notice.max(until));
        }
    }

    fn expire(&mut self) {
        let now = Instant::now();
        if self.notice_until.is_some_and(|until| now >= until) {
            self.notice_until = None;
            self.view.notice = None;
        }
    }

    /// Makes the keys do nothing for a moment, after stepbook stopped
    /// sending them to the program of block `i` on its own: the run ended,
    /// or the program left the alternate screen. Keys typed for the
    /// program would act on the document: a second ctrl-c would quit
    /// stepbook, and Down then Enter would run another block (spec 7.2).
    fn pause(&mut self, i: usize) {
        let until = self.pause_keys();
        let label = self.view.doc.label(i);
        self.view.notice = Some(format!("keys off for 1 s: {label} no longer takes them"));
        self.notice_until = Some(until);
    }

    /// Makes the keys and the taps do nothing until 1 s after the next
    /// frame leaves stepbook, and returns the end of the pause if that
    /// frame leaves now. The end stays after the pause, so that an event
    /// that came during it and waited still does nothing.
    fn pause_keys(&mut self) -> Instant {
        let until = Instant::now() + PAUSE;
        self.paused_until = Some(until);
        self.pause_pending = true;
        until
    }

    /// An event that comes now, as the tests send them.
    #[cfg(test)]
    fn handle(&mut self, event: &Event, size: Size) -> Option<Exit> {
        self.handle_at(event, Instant::now(), size)
    }

    /// Handles `event`, which came from the terminal `at` that time. The
    /// pauses and the timing of the taps go by that time, not by the time
    /// that the loop takes the event: a frame can hold the loop, as when a
    /// slow link fills the terminal (spec 7.5).
    fn handle_at(&mut self, event: &Event, at: Instant, size: Size) -> Option<Exit> {
        let before = *self.terminal_size.get_or_insert(size);
        if let Event::Resize(columns, rows) = *event {
            self.terminal_size = Some(Size::new(columns, rows));
            // Termux keeps the width as its keyboard shows or hides. A turn
            // of the phone changes it, and the keyboard is then unknown.
            if columns != before.width {
                self.keyboard_up = false;
            } else if rows != before.height {
                self.keyboard_up = rows < before.height;
            }
        }
        if self.mouse_lent {
            if let Some(turn) = swipe_turn(event) {
                return self.handle_at(&turn, at, size);
            }
            // The keyboard shows: Termux resizes the terminal for it, and
            // the keys come.
            match event {
                Event::Key(_) => {
                    self.keyboard_up = true;
                    self.take_mouse();
                }
                Event::Paste(_) | Event::Resize(..) => self.take_mouse(),
                _ => {}
            }
        }
        if let Event::Resize(..) = event {
            self.reshaped = None;
            self.resize(size);
        }
        let paused = self.paused_until.is_some_and(|until| at < until);
        // A tap acts as a key does, and the wheel moves the selection
        // (spec 7.5).
        if self.stopping.is_some() || paused && matches!(event, Event::Key(_) | Event::Mouse(_)) {
            // A tap counts for the burst rule all the same (spec 7.5).
            if is_tap(event) {
                self.tapped = Some(at);
            }
            return None;
        }
        // Without --touch, the terminal can still report the mouse for a
        // program before stepbook: a double click must not run a block.
        if let Event::Mouse(mouse) = event {
            return self
                .view
                .touch
                .then(|| self.mouse(mouse, at, size))
                .flatten();
        }
        if let Some(question) = self.question.take() {
            match event {
                // On a screen too small for the view, the question does not
                // show, and no key answers it (spec 6.1).
                Event::Key(key) if key.kind == KeyEventKind::Press && !view::too_small(size) => {
                    self.view.question = None;
                    let yes = key.code == KeyCode::Char('y') && key.modifiers.is_empty();
                    match question {
                        // As Enter, y runs no code off the screen (spec 7.1):
                        // after a resize, it shows the block and asks again.
                        Question::Rerun(i) if yes => match self.view.reveal(size) {
                            // A reload can give the block a problem, such as
                            // a duplicate name, after the question.
                            true => match self.view.doc.blocks[i].problem {
                                Some(problem) => self.notify(format!("cannot run: {problem}")),
                                None => self.start(i, size),
                            },
                            false => self.ask(Question::Rerun(i)),
                        },
                        // The Quit button asks without runs too.
                        Question::Quit if yes && self.runs().next().is_none() => {
                            return Some(Exit::Quit);
                        }
                        Question::Quit if yes => self.stop_runs(),
                        Question::Paste { block, bytes, .. } if yes => {
                            if let Some(run) = self.ran.get(&block).and_then(|ran| ran.run.as_ref())
                            {
                                run.write(&bytes);
                            }
                        }
                        Question::Rerun(_) | Question::Quit | Question::Paste { .. } => {}
                    }
                }
                _ => self.question = Some(question),
            }
            return None;
        }
        // ctrl-o leaves, and so does a key or a paste on a screen too small
        // for the view, which does not show what it does (spec 6.1, 7.2).
        if let Some(i) = self.view.input_block() {
            let key = |key: &KeyEvent| key.kind != KeyEventKind::Release;
            let typed =
                matches!(event, Event::Key(k) if key(k)) || matches!(event, Event::Paste(_));
            let ctrl_o = matches!(event, Event::Key(k) if key(k) && is_ctrl_o(k));
            if typed && (ctrl_o || view::too_small(size)) {
                self.leave(size);
            } else if self.view.line.is_some() {
                self.edit(i, event);
            } else {
                self.send(i, event);
            }
            return None;
        }
        if let view::Mode::Full(_) = self.view.mode {
            self.browse(event, size);
            return None;
        }
        match action(event, size)? {
            Action::Quit => match self.runs().count() {
                0 => return Some(Exit::Quit),
                _ => self.ask(Question::Quit),
            },
            Action::Select(step) => self.view.select_by(step, size),
            Action::First => self.view.select_first(size),
            Action::Last => self.view.select_last(size),
            Action::Page(pages) => self.view.scroll_pages(pages, size),
            Action::Run => {
                if self.view.reveal(size)
                    && let Some(i) = self.view.selected
                {
                    self.enter(i, size);
                }
            }
            Action::Input => {
                let i = self.view.selected?;
                match (self.view.running(i), self.just_ended(i, at)) {
                    (true, _) => {
                        // A notification of the document view, such as
                        // `already running: i to type`, would hide the keys
                        // that leave input mode.
                        self.view.notice = None;
                        self.enter_input(i, size);
                    }
                    // The run ended as i came: the keys after it were
                    // typed for the program.
                    (false, true) => self.pause(i),
                    (false, false) => self.notify("not running: ↵ runs it".into()),
                }
            }
            Action::Reload => self.reload(size),
            Action::Output => {
                let i = self.view.selected?;
                if !self.ran.contains_key(&i) {
                    self.notify("no output: ↵ runs it".into());
                    return None;
                }
                // As for `i`: the keys now go to the program.
                if self.view.running(i) {
                    self.view.notice = None;
                }
                self.open_full(i, size, view::Back::Normal);
                if self.just_ended(i, at) {
                    self.pause(i);
                }
            }
        }
        None
    }

    /// A tap or a turn of the wheel, in touch mode (spec 7.5). On a screen
    /// too small for the view, which shows only a message, it does nothing.
    /// While a question shows, the wheel does nothing: `y` shows the
    /// selected block before it runs the block of the question, so the
    /// selection must not move.
    fn mouse(&mut self, mouse: &MouseEvent, at: Instant, size: Size) -> Option<Exit> {
        if view::too_small(size) {
            return None;
        }
        match mouse.kind {
            MouseEventKind::Down(_) => {
                let position = ratatui::layout::Position::new(mouse.column, mouse.row);
                let row = self.rows.get(usize::from(mouse.row));
                let moved = row.is_some_and(|(_, changed)| within(*changed, at, PAUSE));
                let hit = match self.view.hit(position, size) {
                    view::Hit::Block(_) if moved => {
                        self.moved_notice();
                        view::Hit::Nothing
                    }
                    hit => hit,
                };
                return self.tap(hit, at, size);
            }
            MouseEventKind::ScrollUp if self.question.is_none() => self.wheel(true, size),
            MouseEventKind::ScrollDown if self.question.is_none() => self.wheel(false, size),
            _ => {}
        }
        None
    }

    /// A tap on a button of the bar does what its key does (spec 7.5). Quit
    /// always asks: a stray tap must not end the session.
    fn button(&mut self, button: view::Button, at: Instant, size: Size) -> Option<Exit> {
        let key = match button {
            view::Button::Run | view::Button::Send => press(KeyCode::Enter),
            view::Button::Input => press(KeyCode::Char('i')),
            view::Button::Output => press(KeyCode::Char('o')),
            view::Button::Yes => press(KeyCode::Char('y')),
            view::Button::No => press(KeyCode::Char('n')),
            view::Button::Cancel => press(KeyCode::Esc),
            view::Button::Back => ctrl('o'),
            view::Button::Type => {
                if self.view.input_block().is_some() {
                    self.view.line = Some(view::LineEdit::default());
                    self.lend_mouse();
                }
                return None;
            }
            view::Button::Quit => {
                self.ask(Question::Quit);
                return None;
            }
        };
        let exit = self.handle_at(&key, at, size);
        // Input, or Output on a running block, sends the keys to a program.
        let keys = matches!(button, view::Button::Input | view::Button::Output);
        if keys && self.view.input_block().is_some() {
            self.lend_mouse();
        }
        exit
    }

    /// Gives the mouse to the terminal until the keyboard of the phone
    /// shows: Termux opens it on a tap only while no program takes the
    /// mouse, and no sequence opens it (spec 7.5). With the keyboard up,
    /// such a tap only shows it again: the bar would take no tap.
    fn lend_mouse(&mut self) {
        if self.keyboard_up {
            return;
        }
        self.mouse_lent = true;
        self.notify(KEYBOARD.into());
        // It lasts as long as the loan: until then, the bar takes no tap.
        self.notice_until = None;
    }

    /// Takes the mouse back.
    fn take_mouse(&mut self) {
        self.mouse_lent = false;
        self.end_notice(KEYBOARD);
    }

    /// A tap on `hit`, at `now`. While a question shows, a tap anywhere but
    /// on a button answers no, and a tap on Yes in the first second of the
    /// question does nothing. In the document view, a tap on a block
    /// selects it, and a second tap on it within `DOUBLE_TAP` acts as
    /// Enter. The view does not scroll on the first tap: the block must
    /// stay under the finger for the second one. A tap on the sidebar
    /// selects its block, as j and k do.
    fn tap(&mut self, hit: view::Hit, now: Instant, size: Size) -> Option<Exit> {
        let before = self.screen();
        let exit = self.tap_on(hit, now, size);
        if self.screen() != before {
            self.bar_changed = None;
        }
        exit
    }

    /// What a tap can change that a second tap on the bar would then act
    /// on: the buttons, the scroll, the selection.
    fn screen(&self) -> (Vec<view::Button>, usize, Option<usize>) {
        (self.view.bar(), self.view.scroll, self.view.selected)
    }

    /// See `tap`. A tap on the bar soon after a tap that changed the
    /// screen does nothing: the second tap of a double tap would land on
    /// another button, such as Run in the place of No, or act on code that
    /// the first tap only scrolled into view.
    fn tap_on(&mut self, hit: view::Hit, now: Instant, size: Size) -> Option<Exit> {
        let last = self.last_tap.take();
        let since = |at: Instant| now.saturating_duration_since(at);
        let burst = self
            .tapped
            .replace(now)
            .is_some_and(|at| since(at) < TAP_GAP);
        // The keyboard of a phone resizes the terminal as it shows, and a
        // reload renumbers the blocks: a tap aimed at the frame before
        // would hit what the new frame put there.
        if within(self.reshaped, now, PAUSE) {
            if matches!(hit, view::Hit::Block(_) | view::Hit::Sidebar(_)) {
                self.moved_notice();
            }
            return None;
        }
        match hit {
            // A tap that the user aimed at another button before the
            // question showed must not answer it.
            view::Hit::Button(view::Button::Yes) if within(self.asked, now, PAUSE) => {}
            view::Hit::Button(_) if within(self.bar_changed, now, DOUBLE_TAP) => {}
            view::Hit::Button(button) => return self.button(button, now, size),
            _ if self.question.is_some() => {
                return self.handle_at(&press(KeyCode::Char('n')), now, size);
            }
            _ if self.view.mode != view::Mode::Normal => {}
            view::Hit::Block(i) => {
                let first = last.filter(|&(j, _)| j == i).map(|(_, at)| at);
                let double = !burst && first.is_some_and(|at| since(at) < DOUBLE_TAP);
                if double && self.view.selected == Some(i) {
                    return self.handle_at(&press(KeyCode::Enter), now, size);
                }
                self.view.selected = Some(i);
                self.end_notice(MOVED);
                // After two taps that came at once, on any block, the next
                // tap is no second tap either.
                self.last_tap = (!burst).then_some((i, now));
            }
            view::Hit::Sidebar(i) => {
                self.view.select(i, size);
                self.end_notice(MOVED);
            }
            view::Hit::Nothing => {}
        }
        None
    }

    /// Says that a tap did nothing because the screen moved under it: a
    /// tap on Run then would act on the block selected before (spec 7.5).
    /// Only a tap that would have selected a block gets it: in input
    /// mode, or under a question, such a tap does nothing else anyway.
    fn moved_notice(&mut self) {
        // Another notification, such as the summary of a reload, matters
        // more.
        let selects = self.view.mode == view::Mode::Normal && self.question.is_none();
        if selects && self.view.notice.is_none() {
            self.notify(MOVED.into());
        }
    }

    /// Ends the notification `text`, if no other one took its place.
    fn end_notice(&mut self, text: &str) {
        if self.view.notice.as_deref() == Some(text) {
            (self.view.notice, self.notice_until) = (None, None);
        }
    }

    /// A turn of the wheel, `up` or down (spec 7.5). In the full-screen
    /// view of a program on the alternate screen, it sends an arrow, as a
    /// terminal does without mouse reports: less and htop scroll.
    fn wheel(&mut self, up: bool, size: Size) {
        self.last_tap = None;
        let selected = self.view.selected;
        let key = press(if up { KeyCode::Up } else { KeyCode::Down });
        match &self.view.mode {
            view::Mode::Normal | view::Mode::Input(_) => {
                self.view.scroll_rows(if up { -1 } else { 1 }, size);
                // A fling goes on after the finger lifts: Run must not act
                // on a selection that the user did not see (spec 7.5).
                if self.view.selected != selected {
                    self.bar_changed = None;
                }
            }
            view::Mode::Full(full) => {
                let i = full.block;
                match (self.view.running(i), self.view.alternate(i)) {
                    // Nothing reaches the program while the line editor is
                    // open.
                    (true, true) if self.view.line.is_none() => self.send(i, &key),
                    (true, _) => {}
                    (false, _) => self.browse(&key, size),
                }
            }
        }
    }

    /// A key or a paste in the line editor of block `i` (spec 7.5). The line
    /// reaches the program only on Enter, in one write.
    fn edit(&mut self, i: usize, event: &Event) {
        if self.view.line.as_ref().is_some_and(|line| line.dropped) {
            if matches!(event, Event::Key(key) if key.kind != KeyEventKind::Release && key.code == KeyCode::Esc)
            {
                self.view.line = None;
            }
            return;
        }
        if matches!(event, Event::Key(key) if key.kind != KeyEventKind::Release && key.code == KeyCode::Enter)
        {
            return self.send_line(i);
        }
        let Some(line) = &mut self.view.line else {
            return;
        };
        let room = |text: &String, more: usize| text.len() + more <= MAX_LINE;
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Esc => self.view.line = None,
                KeyCode::Backspace => {
                    line.text.pop();
                }
                KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => line.text.clear(),
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && room(&line.text, c.len_utf8()) =>
                {
                    line.text.push(c);
                }
                _ => {}
            },
            // A line holds no control character: a line feed would end it.
            // Lines joined into one would make a command that nobody wrote,
            // and the mask can hide it.
            Event::Paste(text) => {
                let text = text.trim_end_matches(['\r', '\n']);
                let why = if text.chars().any(char::is_control) {
                    "not pasted: the line editor takes no line break or control character"
                } else if !room(&line.text, text.len()) {
                    "not pasted: the line editor takes at most 4,095 bytes"
                } else {
                    line.text.push_str(text);
                    return;
                };
                self.notify(why.into());
            }
            _ => {}
        }
    }

    /// Sends the line of the editor and a carriage return to the program of
    /// block `i`, in one write, unless the echo came back on (see `mask`).
    fn send_line(&mut self, i: usize) {
        if self.mask(self.run_of(i).is_some_and(run::Run::echo_off)) {
            return;
        }
        // Output that waits to be read counts too (see `read`).
        if self.hidden_line() && self.run_of(i).is_some_and(|run| !run.events.is_empty()) {
            return self.drop_line("line dropped: the program printed after it");
        }
        let line = self.view.line.take().unwrap_or_default();
        if let Some(run) = self.run_of(i) {
            let mut bytes = line.text.into_bytes();
            bytes.push(b'\r');
            run.write(&bytes);
        }
    }

    /// Masks the line editor while the echo of its program is off, and
    /// returns whether it dropped the line. If the echo came back on while
    /// the line holds text typed under the mask, as when a prompt times
    /// out, the next program would get the password, and the footer would
    /// show it. The keys and the taps then pause, as when stepbook stops
    /// sending the keys on its own (spec 7.2): a Send meant for the
    /// password would send an empty line to the next program.
    fn mask(&mut self, echo_off: bool) -> bool {
        let Some(line) = &mut self.view.line else {
            return false;
        };
        let ended = line.masked && !echo_off && !line.text.is_empty();
        line.masked = echo_off;
        if ended {
            self.drop_line("line dropped: the program shows input again");
        }
        ended
    }

    /// Whether the line editor holds text that its mask hides.
    fn hidden_line(&self) -> bool {
        (self.view.line.as_ref()).is_some_and(|line| line.masked && !line.text.is_empty())
    }

    /// Drops the hidden line of the editor, says why, and pauses the keys
    /// and the taps (see `mask`). The editor then takes nothing until
    /// Cancel: the rest of the password would make a hidden line for the
    /// next program.
    fn drop_line(&mut self, why: &str) {
        if let Some(line) = &mut self.view.line {
            line.text.clear();
            line.dropped = true;
        }
        self.notify(why.into());
        self.pause_keys();
    }

    /// Sends a key or a paste to the run of block `i`, in input mode or in
    /// its full-screen view. A paste of lines to a program that did not
    /// turn on bracketed paste waits for a `y` in the footer: each line
    /// would run. stepbook keeps bracketed paste on in the outer terminal,
    /// which then takes every paste for safe and gives no warning of its
    /// own.
    fn send(&mut self, i: usize, event: &Event) {
        let Some(run) = self.ran.get(&i).and_then(|ran| ran.run.as_ref()) else {
            return;
        };
        let mut lines = 0;
        let bytes = match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                term::key_bytes(key, run.screen.application_cursor())
            }
            Event::Paste(text) => {
                let bracketed = run.screen.bracketed_paste();
                // A control character runs a line too: readline takes
                // ctrl-o for Enter, as it does a line feed.
                if !bracketed && text.chars().any(|c| c.is_control() && c != '\t') {
                    let parts = text.split(['\r', '\n']);
                    lines = parts.filter(|line| !line.is_empty()).count().max(1);
                }
                term::paste_bytes(text, bracketed)
            }
            _ => return,
        };
        if lines == 0 {
            run.write(&bytes);
            return;
        }
        self.ask(Question::Paste {
            block: i,
            bytes,
            lines,
        });
    }

    /// Whether the run of block `i` ended less than 1 s before `at`.
    fn just_ended(&self, i: usize, at: Instant) -> bool {
        let ended = self.ran.get(&i).and_then(|ran| ran.ended);
        ended.is_some_and(|ended| at.saturating_duration_since(ended) < PAUSE)
    }

    /// The keys of the full-screen view after the run: they scroll the
    /// scrollback as they scroll the document view, or go back (spec 7.3).
    fn browse(&mut self, event: &Event, size: Size) {
        let view::Mode::Full(full) = &self.view.mode else {
            return;
        };
        let page = self.view.pty_size(full.block, size).1 as isize;
        let back = matches!(event, Event::Key(key) if key.kind == KeyEventKind::Press
            && (key.code == KeyCode::Esc || is_ctrl_o(key)));
        let lines = match action(event, size) {
            Some(Action::Select(step)) => -step,
            Some(Action::Page(pages)) => -pages * page,
            Some(Action::First) => isize::MAX,
            Some(Action::Last) => isize::MIN,
            Some(Action::Quit | Action::Output) => return self.leave(size),
            _ if back => return self.leave(size),
            _ => return,
        };
        self.view.scroll_full(lines, size);
    }

    /// Sends the keys to the program of block `i`: in input mode, or in its
    /// full-screen view while the program is on the alternate screen, which
    /// only that view shows (spec 6.3, 7.2).
    fn enter_input(&mut self, i: usize, size: Size) {
        match self.view.alternate(i) {
            true => self.open_full(i, size, view::Back::Input),
            false => {
                self.view.mode = view::Mode::Input(i);
                self.view.show_output_end(i, size);
            }
        }
    }

    /// Opens the full-screen view of block `i`. While the block runs, its
    /// PTY takes the screen without the footer (spec 7.3). If its program
    /// is on the alternate screen, the view goes `back` when it leaves it
    /// (spec 6.3).
    fn open_full(&mut self, i: usize, size: Size, back: view::Back) {
        self.view.mode = view::Mode::Full(view::Full {
            block: i,
            rows: term::Rows::default(),
            scroll: 0,
            back: self.view.alternate(i).then_some(back),
        });
        self.resize_pty(i, size);
        self.changed.insert(i);
    }

    fn leave(&mut self, size: Size) {
        self.view.line = None;
        let mode = std::mem::replace(&mut self.view.mode, view::Mode::Normal);
        if let view::Mode::Full(full) = mode {
            self.resize_pty(full.block, size);
            self.changed.insert(full.block);
        }
    }

    /// Gives block `i` a PTY of its size, if it runs. The kernel sends
    /// SIGWINCH to the program. On a screen too small for the view, the PTY
    /// keeps its size until a resize: the layout of a crafted file at a
    /// tiny width costs too much (spec 6.1).
    fn resize_pty(&self, i: usize, size: Size) {
        let Some(ran) = self.ran.get(&i) else {
            return;
        };
        if view::too_small(size) {
            return;
        }
        if let Some(run) = &ran.run {
            let (columns, rows) = self.view.pty_size(i, size);
            let _ = run.resize(columns, rows);
            ran.screen.resize(columns, rows);
        }
    }

    /// Whether a key of the document view acts on what the screen shows:
    /// `Enter`, `i`, `o`, or the answer to a question. In input mode and
    /// in the full-screen view, keys go to the program, in order. A tap
    /// acts on what the screen shows in every mode (spec 7.5).
    fn acts(&self, event: &Event, size: Size) -> bool {
        if is_tap(event) {
            return true;
        }
        let Event::Key(key) = event else {
            return false;
        };
        let acts = self.view.mode == view::Mode::Normal
            && matches!(
                action(event, size),
                Some(Action::Run | Action::Input | Action::Output)
            );
        key.kind == KeyEventKind::Press && (self.question.is_some() || acts)
    }

    /// What `Enter` does on block `i`, by its state (spec 8.1).
    fn enter(&mut self, i: usize, size: Size) {
        if let Some(problem) = self.view.doc.blocks[i].problem {
            self.notify(format!("cannot run: {problem}"));
            return;
        }
        match self.view.status(i) {
            None => self.start(i, size),
            Some(view::Status::Running(_)) => {
                self.notify("already running: i to type, o to view".into());
            }
            Some(_) => self.ask(Question::Rerun(i)),
        }
    }

    /// Asks `question` in the footer (spec 7.4).
    fn ask(&mut self, question: Question) {
        self.asked = None;
        self.view.question = Some(self.question_text(&question));
        self.question = Some(question);
    }

    /// The text of `question`, with the label that its block has now.
    fn question_text(&self, question: &Question) -> String {
        match question {
            Question::Rerun(i) => format!("Re-run {}?", self.view.doc.label(*i)),
            Question::Quit => match self.runs().count() {
                0 => "Quit?".into(),
                1 => "1 block running. Stop it and quit?".into(),
                n => format!("{n} blocks running. Stop them and quit?"),
            },
            Question::Paste { block, lines, .. } => {
                let label = self.view.doc.label(*block);
                match lines {
                    1 => format!("Paste 1 line to {label}?"),
                    n => format!("Paste {n} lines to {label}?"),
                }
            }
        }
    }

    /// Sends SIGHUP to the runs, as the close of their PTY would, before
    /// stepbook quits (spec 11).
    fn stop_runs(&mut self) {
        for (_, run) in self.runs() {
            run.signal(Signal::HUP);
        }
        self.stopping = Some(Instant::now() + STOP_WAIT);
        self.notify("stopping the blocks that run".into());
    }

    /// Whether stepbook can quit, after `stop_runs`: once no run is left,
    /// or after the wait, when it sends SIGKILL to the runs left.
    fn stopped(&self) -> bool {
        let Some(until) = self.stopping else {
            return false;
        };
        if Instant::now() >= until {
            for (_, run) in self.runs() {
                run.signal(Signal::KILL);
            }
            return true;
        }
        self.runs().next().is_none()
    }

    fn notify(&mut self, text: String) {
        self.view.notice = Some(text);
        self.notice_until = Some(Instant::now() + NOTICE);
    }

    /// Starts a run of block `i`. `enter` never starts a block that runs:
    /// a block never runs twice at a time (upmd issue K5).
    fn start(&mut self, i: usize, size: Size) {
        debug_assert!(!self.ran.get(&i).is_some_and(|ran| ran.run.is_some()));
        let code = self.view.doc.blocks[i].code.clone();
        let (columns, rows) = self.view.pty_size(i, size);
        let label = self.view.doc.label(i);
        let status = match self.session.start(&code, &label, columns, rows) {
            Ok(run) => {
                let screen = run.screen.clone();
                let started = Instant::now();
                // The header of old runbooks writes the section itself (spec
                // 12.3).
                let header = code.starts_with("exec > >(tee -a ");
                let log_id = (!header).then_some(run.id);
                let run = Some(run);
                if let Some(id) = log_id {
                    let time = SystemTime::now();
                    self.log(log::Message::Start {
                        id,
                        name: label,
                        time,
                    });
                }
                self.ran.insert(
                    i,
                    Ran {
                        screen,
                        run,
                        started,
                        ended: None,
                        log_id,
                        code,
                        hid: false,
                    },
                );
                view::Status::Running(Duration::ZERO)
            }
            Err(error) => {
                self.ran.remove(&i);
                // The session directory no longer existed (spec 8.2).
                if let run::StartError::Gone(_) = error {
                    let dir = self.session.state.dir.display().to_string();
                    self.notify(format!("session directory reset to {dir}"));
                }
                view::Status::NotStarted(error.to_string())
            }
        };
        self.view.set_status(i, status);
        self.view.set_changed(i, false);
        let _ = self.view.set_alternate(i, false);
        let _ = self.view.set_waiting(i, false);
        self.view.set_output(i, term::Rows::default(), size);
    }

    /// Reads a message from the run of block `i`. Its rows are made before
    /// the next frame.
    fn read(&mut self, i: usize, event: run::Event) {
        let ran = self.ran.get_mut(&i).expect("a message comes from a run");
        let id = ran.log_id;
        match event {
            run::Event::Output(bytes) => {
                if let Some(id) = id {
                    self.log(log::Message::Output { id, bytes });
                }
                // Output tells that the prompt of a hidden line may have
                // ended: behind a relay such as ssh -t, the echo never comes
                // back on, and a second prompt can hide input again before
                // the next frame (spec 7.5).
                if self.view.input_block() == Some(i) && self.hidden_line() {
                    self.drop_line("line dropped: the program printed after it");
                }
            }
            run::Event::Exit(status) => {
                let run = ran.run.take().expect("a run sends its exit status once");
                ran.ended = Some(Instant::now());
                let took = ran.started.elapsed();
                // A paste for the program has nowhere to go.
                if matches!(self.question, Some(Question::Paste { block, .. }) if block == i) {
                    self.question = None;
                    self.view.question = None;
                }
                if let Some(id) = id {
                    let (rc, time) = (status.rc(), SystemTime::now());
                    self.log(log::Message::End { id, rc, time });
                }
                // A reload removed the block, which stayed while it ran.
                self.reapply |= self.view.doc.blocks[i].problem == Some(doc::REMOVED);
                let saved = self.session.finish(&run);
                let input = self.view.input_block() == Some(i);
                let ended = view::Status::Ended {
                    status,
                    took,
                    saved,
                };
                self.view.set_status(i, ended);
                // The keys no longer go to the program. In the full-screen
                // view, they now scroll the output.
                if input {
                    self.view.line = None;
                    if self.view.mode == view::Mode::Input(i) {
                        self.view.mode = view::Mode::Normal;
                    }
                    self.pause(i);
                }
            }
        }
        self.changed.insert(i);
    }

    /// Reads the runbook again, and applies it (spec 10).
    fn reload(&mut self, size: Size) {
        match read_runbook(self.session.file()) {
            // An editor can write the file with no change, as vim does on
            // :w.
            Ok(text) if text == self.text => self.notify("reloaded: no change".into()),
            Ok(text) => {
                self.text = text;
                let (summary, _) = self.apply(size);
                self.notify(summary);
            }
            Err(message) => self.notify(format!("no reload: {message}")),
        }
    }

    /// Takes the blocks of `self.text`, and returns the summary of the
    /// changes for the footer, and whether the keys pause. Each block keeps
    /// the output and the result of the block that it matches. A block
    /// that the text removed stays at the end while it runs (spec 10).
    fn apply(&mut self, size: Size) -> (String, bool) {
        let old = &self.view.doc;
        let mut doc = doc::parse(&self.text);
        let mut matches = doc::match_blocks(&old.blocks, &doc.blocks);
        let mut moves = doc::moves(&matches, old.blocks.len());
        // The summary compares with the file before, which had no block
        // that a reload removed while it ran.
        let in_file = |i: usize| old.blocks[i].problem != Some(doc::REMOVED);
        let new = matches.iter().filter(|m| !m.is_some_and(in_file)).count();
        let changed = (matches.iter().zip(&doc.blocks))
            .filter(|(m, block)| m.is_some_and(|i| in_file(i) && old.blocks[i].code != block.code))
            .count();
        let removed = (moves.iter().enumerate())
            .filter(|&(i, m)| m.is_none() && in_file(i))
            .count();
        for (i, moved) in moves.iter_mut().enumerate() {
            if moved.is_none() && self.view.running(i) {
                doc.keep_removed(old, i);
                *moved = Some(matches.len());
                matches.push(Some(i));
            }
        }
        let mut ran = BTreeMap::new();
        for (j, m) in matches.iter().enumerate() {
            if let Some(run) = m.and_then(|i| self.ran.remove(&i)) {
                ran.insert(j, run);
            }
        }
        self.ran = ran;
        self.changed = self.ran.keys().copied().collect();
        let since_run = (0..doc.blocks.len()).map(|j| {
            let ran = self.ran.get(&j);
            ran.is_some_and(|ran| ran.code != doc.blocks[j].code)
        });
        let since_run = since_run.collect();
        // A Re-run question asked about the code that the block had: `y`
        // must not run other code under the same question.
        let follows = |i: usize, j: usize| old.blocks[i].code == doc.blocks[j].code;
        match &mut self.question {
            Some(Question::Rerun(i)) if moves[*i].is_some_and(|j| follows(*i, j)) => {
                *i = moves[*i].expect("the block moved");
            }
            // The question of a paste ends with its run, and a block that
            // runs stays through a reload.
            Some(Question::Paste { block: i, .. }) => {
                *i = moves[*i].expect("a block that runs stays");
            }
            Some(Question::Rerun(_)) => {
                self.question = None;
                self.view.question = None;
            }
            Some(Question::Quit) | None => {}
        }
        let before = (self.view.selected).map(|s| (moves[s], old.blocks[s].code.clone()));
        self.view.reload(doc, &matches, &moves, since_run);
        // An Enter or a `y` typed as the file changed would run code that
        // the screen did not show yet: the block that the selection moved
        // to, or the new code of the selected block (spec 10).
        let selected = self.view.selected;
        let same = |(moved, code): (Option<usize>, String)| {
            moved == selected && selected.is_some_and(|t| self.view.doc.blocks[t].code == code)
        };
        // A reload renumbers the blocks: taps wait for its frame (spec
        // 7.5).
        self.reshaped = None;
        // Keys that go to a program are not for the document.
        let pause =
            self.view.input_block().is_none() && selected.is_some() && !before.is_some_and(same);
        if pause {
            self.pause_keys();
        }
        // A reload can change the label of the block of the question.
        if let Some(question @ (Question::Rerun(_) | Question::Paste { .. })) = &self.question {
            self.view.question = Some(self.question_text(question));
        }
        self.resize(size);
        let counts = [(new, "new"), (changed, "changed"), (removed, "removed")];
        let parts: Vec<String> = (counts.iter().filter(|(n, _)| *n > 0))
            .map(|(n, what)| format!("{n} {what}"))
            .collect();
        let summary = match parts.is_empty() {
            true => "reloaded: no change".into(),
            false => format!("reloaded: {}", parts.join(", ")),
        };
        match pause {
            true => (summary + "; keys off for 1 s", true),
            false => (summary, false),
        }
    }

    /// Sends a message to the thread of the log, if there is a log. The
    /// message waits in the queue while the channel is full: the main
    /// thread never blocks on a slow disk (spec 13).
    fn log(&mut self, message: log::Message) {
        if let Some(log) = &self.log {
            self.log_queue.push_back(message);
            send_queued(log, &mut self.log_queue);
        }
    }

    /// After the event loop: reads the last output and the end of each run
    /// that writes to the log, for up to `wait`, so that the log gets them.
    fn drain_runs(&mut self, control: &Receiver<Control>, wait: Duration) {
        let deadline = Instant::now() + wait;
        let logs = |ran: &Ran| ran.run.is_some() && ran.log_id.is_some();
        while self.log.is_some() && self.ran.values().any(logs) {
            match self.next(control, Some(deadline)) {
                Some(Ok(Incoming::Run(i, event))) => self.read(i, event),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => break,
            }
        }
        if let Some(log) = &self.log {
            for message in self.log_queue.drain(..) {
                if log.send_deadline(message, deadline).is_err() {
                    break;
                }
            }
        }
    }

    /// Makes the rows of the output that changed (spec 6.3). A terminal that
    /// its reader holds gives its rows at a later frame: the reader sends an
    /// event after it.
    fn refresh(&mut self, size: Size) {
        if std::mem::take(&mut self.reapply) && self.apply(size).1 {
            self.notify("keys off for 1 s: the selection moved".into());
        }
        if self.mouse_lent && self.view.input_block().is_none() {
            self.take_mouse();
        }
        // The line editor hides its line while the echo is off, which can
        // start while the user types. In raw mode too: ssh -t keeps the
        // terminal raw in front of a remote password prompt (spec 7.5).
        let run = (self.view.input_block()).and_then(|i| self.ran.get(&i)?.run.as_ref());
        if let Some(echo_off) = run.map(run::Run::echo_off) {
            self.mask(echo_off);
        }
        // The blocks whose terminal the reader held: their rows wait for a
        // later frame, as do those that the full-screen view hides.
        let mut later = BTreeSet::new();
        let mut hidden = BTreeSet::new();
        // A switch of the view adds its block again: its frame then shows
        // the rows of the new view.
        while let Some(i) = self.changed.pop_first() {
            let Some(ran) = self.ran.get(&i) else {
                continue;
            };
            let full = match &self.view.mode {
                view::Mode::Full(full) if full.block == i => true,
                view::Mode::Full(_) => {
                    hidden.insert(i);
                    continue;
                }
                _ => false,
            };
            let want = match (full, ran.run.is_some()) {
                (true, true) => term::Want::Screen,
                (true, false) => term::Want::All,
                (false, cursor) => term::Want::Last { cursor },
            };
            let Some(rows) = ran.screen.try_rows(want) else {
                later.insert(i);
                continue;
            };
            let switched = self.view.set_alternate(i, rows.alternate);
            let rows_ended_on_alternate = rows.ended_on_alternate;
            match &mut self.view.mode {
                view::Mode::Full(full) => full.rows = rows,
                // Under the block, the rows from before the switch stay:
                // a full-screen program shows in the full-screen view.
                _ if rows.alternate => {}
                _ => self.view.set_output(i, rows, size),
            }
            // stepbook leaves the alternate screen of a run that ended on
            // it: its full-screen view stays, with the last screen.
            if switched && !rows_ended_on_alternate {
                self.switch(i, size);
                if !matches!(self.view.mode, view::Mode::Full(_)) {
                    self.changed.append(&mut hidden);
                }
            }
        }
        later.append(&mut hidden);
        self.changed = later;
    }

    /// Closes the full-screen view that opened on the alternate screen when
    /// the program leaves it, and opens the view of the block in input mode
    /// when its program enters it (spec 6.3). Only `i` and `o` make the
    /// keys go to a program.
    fn switch(&mut self, i: usize, size: Size) {
        let (alternate, running) = (self.view.alternate(i), self.view.running(i));
        match &self.view.mode {
            // A view that opened on the alternate screen closes when the
            // program leaves it. refresh holds back the rows of the blocks
            // that the view does not show.
            view::Mode::Full(full) => {
                debug_assert_eq!(full.block, i);
                let Some(back) = full.back else {
                    return;
                };
                // The keys still go to the program: the line editor stays.
                let line = self.view.line.take();
                self.leave(size);
                match back == view::Back::Input && running {
                    true => {
                        self.enter_input(i, size);
                        self.view.line = line;
                    }
                    false => self.pause(i),
                }
            }
            // The keys already go to the program: its view opens.
            view::Mode::Input(j) if *j == i && alternate => self.enter_input(i, size),
            _ => {}
        }
    }

    fn tick(&mut self) {
        self.view.blink = !self.view.blink;
        for (&i, ran) in &mut self.ran {
            if let Some(run) = &ran.run {
                let status = view::Status::Running(ran.started.elapsed());
                self.view.set_status(i, status);
                // An ncurses program turns the echo off a moment before it
                // takes the alternate screen.
                let hides = run.hides_input();
                let waiting = hides && ran.hid;
                ran.hid = hides;
                // Output that leaves the alternate screen starts no wait.
                if self.view.set_waiting(i, waiting) && waiting && !ran.screen.alternate() {
                    self.bell = true;
                    if let Some(herdr) = &self.herdr {
                        toast(herdr, &self.view.doc.label(i));
                    }
                }
            }
        }
    }

    /// Gives each running block a PTY of its new size (spec 6.3).
    fn resize(&mut self, size: Size) {
        let running: Vec<_> = self.runs().map(|(i, _)| i).collect();
        for i in running {
            self.resize_pty(i, size);
            self.changed.insert(i);
        }
    }
}

fn send_queued(log: &Sender<log::Message>, queue: &mut VecDeque<log::Message>) {
    while let Some(message) = queue.pop_front() {
        match log.try_send(message) {
            Ok(()) => {}
            Err(TrySendError::Full(message)) => return queue.push_front(message),
            Err(TrySendError::Disconnected(_)) => return queue.clear(),
        }
    }
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    control: &Receiver<Control>,
) -> std::io::Result<Exit> {
    let mut size = terminal.size()?;
    // Whether the terminal reports the mouse to stepbook.
    let mut mouse = app.view.touch;
    // A key that waits for the next frame.
    let mut waiting = None;
    loop {
        app.refresh(size);
        // A terminal can draw a grapheme of prose wider than ratatui counts
        // it, and shift the rest of its row. ratatui-core 0.1.2 sends only
        // the cells that changed, so the shift would stay on later frames,
        // where a line of code can take that row. Each frame clears the
        // screen and draws every cell, in a synchronized update that does
        // not flicker.
        queue!(
            terminal.backend_mut(),
            BeginSynchronizedUpdate,
            Clear(ClearType::All)
        )?;
        terminal.swap_buffers();
        terminal.draw(|frame| app.view.draw(frame))?;
        app.drawn(size);
        execute!(terminal.backend_mut(), EndSynchronizedUpdate)?;
        app.shown(Instant::now());
        let wanted = app.view.touch && !app.mouse_lent;
        if mouse != wanted {
            mouse = wanted;
            mouse_reports(terminal.backend_mut(), mouse)?;
        }
        if std::mem::take(&mut app.bell) {
            terminal.backend_mut().write_all(b"\x07")?;
            terminal.backend_mut().flush()?;
        }
        // The events of one frame: if output starts it, those of the next
        // FRAME; if another event starts it, no other. A deadline of the app
        // also ends the frame. crossbeam-channel 0.5.17 returns a ready event
        // even after the deadline, so the loop checks the end of the frame
        // itself: else a block that prints without a pause would let no
        // frame end.
        let mut frame = None;
        if let Some((event, at)) = waiting.take() {
            if let Some(exit) = app.handle_at(&event, at, size) {
                return Ok(exit);
            }
            frame = Some(Instant::now());
        }
        loop {
            app.expire();
            if app.stopped() {
                return Ok(Exit::Quit);
            }
            if frame.is_some_and(|frame| Instant::now() >= frame) {
                break;
            }
            let deadline = [frame, app.deadline()].into_iter().flatten().min();
            let Some(incoming) = app.next(control, deadline) else {
                frame.get_or_insert(Instant::now());
                continue;
            };
            let Ok(incoming) = incoming else {
                let error = "the thread that reads the keys stopped";
                return Err(std::io::Error::other(error));
            };
            let wait = match incoming {
                Incoming::Control(Control::Terminal(event, at)) => {
                    let event = event?;
                    if let Event::Resize(columns, rows) = event {
                        size = Size::new(columns, rows);
                    }
                    // Such a key acts on what the screen shows: after other
                    // events, it waits for the frame that shows them (spec
                    // 7.1).
                    if frame.is_some() && app.acts(&event, size) {
                        waiting = Some((event, at));
                        break;
                    }
                    let Some(wait) = frame_wait(&event, app.mouse_lent) else {
                        continue;
                    };
                    if let Some(exit) = app.handle_at(&event, at, size) {
                        return Ok(exit);
                    }
                    wait
                }
                Incoming::Control(Control::Signal(signal)) => return Ok(Exit::Signal(signal)),
                Incoming::Control(Control::Log(text)) => {
                    app.notify(text);
                    Duration::ZERO
                }
                Incoming::Control(Control::Changed) => {
                    // Before the read: a change during it sends a new event.
                    app.reload_pending.store(false, Ordering::Release);
                    app.reload(size);
                    Duration::ZERO
                }
                Incoming::Tick => {
                    app.tick();
                    Duration::ZERO
                }
                Incoming::Run(i, event) => {
                    app.read(i, event);
                    FRAME
                }
            };
            frame.get_or_insert(Instant::now() + wait);
        }
    }
}

/// The turn of the wheel that an `↑` or a `↓` stands for while stepbook
/// lends the mouse: Termux then sends a swipe on the alternate screen as
/// these keys (spec 7.5).
fn swipe_turn(event: &Event) -> Option<Event> {
    let Event::Key(key) = event else {
        return None;
    };
    let kind = match key.code {
        KeyCode::Up => MouseEventKind::ScrollUp,
        KeyCode::Down => MouseEventKind::ScrollDown,
        _ => return None,
    };
    let plain = key.modifiers.is_empty() && key.kind != KeyEventKind::Release;
    plain.then_some(Event::Mouse(MouseEvent {
        kind,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    }))
}

/// How long the events after `event` can join the frame that it starts:
/// none after a key or a tap; `FRAME` after a turn of the wheel, as after
/// output, since a swipe sends a burst of them. While the mouse is `lent`,
/// the arrows of a swipe are its turns. A release or a move of the mouse
/// changes nothing, and starts no frame (spec 7.5).
fn frame_wait(event: &Event, lent: bool) -> Option<Duration> {
    let turn = lent.then(|| swipe_turn(event)).flatten();
    match turn.as_ref().unwrap_or(event) {
        Event::Mouse(mouse) => match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => Some(FRAME),
            MouseEventKind::Down(_) => Some(Duration::ZERO),
            _ => None,
        },
        _ => Some(Duration::ZERO),
    }
}

/// Asks herdr for a toast about block `label`, which waits for input:
/// herdr keeps the bell of a pane to itself (spec 6.2). A thread reaps it,
/// so that a herdr that hangs never holds the loop.
fn toast(herdr: &Path, label: &str) {
    if let Ok(mut child) = toast_command(herdr, label).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// The command of `toast`. Its output would draw over the view.
fn toast_command(herdr: &Path, label: &str) -> std::process::Command {
    let mut command = std::process::Command::new(herdr);
    command
        .args(["notification", "show", "stepbook", "--body"])
        .arg(format!("{label} waits for input"))
        .args(["--sound", "request"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Whether `now` is less than `span` after `start`, or `start` is still to
/// come (none, or later than `now`, as for an event that waited behind
/// the frame that started a guard).
fn within(start: Option<Instant>, now: Instant, span: Duration) -> bool {
    start.is_none_or(|start| now.saturating_duration_since(start) < span)
}

/// The press of a key with no modifier.
fn press(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

/// The press of a key with ctrl.
fn ctrl(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

/// Whether an event is a tap, a press of a mouse button (spec 7.5).
fn is_tap(event: &Event) -> bool {
    matches!(event, Event::Mouse(mouse) if matches!(mouse.kind, MouseEventKind::Down(_)))
}

/// Whether a key is ctrl-o, which leaves input mode and the full-screen
/// view (spec 7.2, 7.3).
fn is_ctrl_o(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('o') && key.modifiers == KeyModifiers::CONTROL
}

/// What a key does in the document view (spec 7.1).
#[derive(Debug, PartialEq)]
enum Action {
    Quit,
    /// Select the block this many blocks away.
    Select(isize),
    First,
    Last,
    Page(isize),
    /// Run the selected block, if the view shows it (spec 7.1).
    Run,
    /// Enter input mode, if the selected block runs (spec 7.2).
    Input,
    /// Open the full-screen view of the selected block, if it has run
    /// (spec 7.3).
    Output,
    /// Read the runbook again (spec 10).
    Reload,
}

/// On a screen too small for the view, only the keys that quit work. A
/// paste does nothing.
fn action(event: &Event, size: Size) -> Option<Action> {
    let Event::Key(key) = event else {
        return None;
    };
    if key.kind != KeyEventKind::Press {
        return None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let action = match key.code {
        KeyCode::Char('q') => Action::Quit,
        KeyCode::Char('c') if ctrl => Action::Quit,
        KeyCode::Down | KeyCode::Char('j') => Action::Select(1),
        KeyCode::Up | KeyCode::Char('k') => Action::Select(-1),
        KeyCode::Home => Action::First,
        KeyCode::End => Action::Last,
        KeyCode::PageDown => Action::Page(1),
        KeyCode::PageUp => Action::Page(-1),
        KeyCode::Enter => Action::Run,
        KeyCode::Char('i') => Action::Input,
        // ctrl-o leaves input mode and the full-screen view: twice, it
        // would go back to them, and send the next keys to the program.
        KeyCode::Char('o') if !ctrl => Action::Output,
        KeyCode::Char('r') if ctrl => Action::Reload,
        _ => return None,
    };
    (action == Action::Quit || !view::too_small(size)).then_some(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::MouseButton;

    const SIZE: Size = Size::new(80, 24);

    fn background(answers: &[u8], wait: Duration) -> (Option<(u8, u8, u8)>, Vec<u8>) {
        let (mut terminal, input) = std::os::unix::net::UnixStream::pair().unwrap();
        terminal.write_all(answers).unwrap();
        let mut output = Vec::new();
        let color = query_background(input.as_fd(), &mut output, wait);
        (color, output)
    }

    const DA1: &[u8] = b"\x1b[?62;22c";

    #[test]
    fn the_background_comes_from_the_answer_to_osc_11_before_da1() {
        let answers = [b"\x1b]11;rgb:2828/2828/2828\x1b\\".as_slice(), DA1].concat();
        let (color, output) = background(&answers, Duration::from_secs(5));
        assert_eq!(color, Some((40, 40, 40)));
        assert_eq!(output, b"\x1b]11;?\x1b\\\x1b[c");
        // Keys typed ahead come before the answers, and are lost. A "c" in
        // them does not end the wait.
        let answers = [b"jc\x1b]11;rgb:ff/8c/0\x07".as_slice(), DA1].concat();
        assert_eq!(
            background(&answers, Duration::from_secs(5)).0,
            Some((255, 140, 0))
        );
    }

    #[test]
    fn the_wait_takes_answers_that_come_later() {
        let (mut terminal, input) = std::os::unix::net::UnixStream::pair().unwrap();
        let answer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            terminal.write_all(b"\x1b]11;rgb:0/0/0\x07").unwrap();
            std::thread::sleep(Duration::from_millis(50));
            terminal.write_all(DA1).unwrap();
            terminal
        });
        let color = query_background(input.as_fd(), &mut Vec::new(), Duration::from_secs(5));
        assert_eq!(color, Some((0, 0, 0)));
        answer.join().unwrap();
    }

    fn rest(input: &std::os::unix::net::UnixStream) -> Vec<u8> {
        std::iter::from_fn(|| read_byte(input.as_fd(), Duration::from_millis(10))).collect()
    }

    #[test]
    fn a_paste_after_the_answers_stays_whole_for_the_keys() {
        let (mut terminal, input) = std::os::unix::net::UnixStream::pair().unwrap();
        let paste = b"\x1b[200~y\ri\x1b[201~";
        terminal
            .write_all(&[b"\x1b]11;rgb:0/0/0\x07", DA1, paste].concat())
            .unwrap();
        let color = query_background(input.as_fd(), &mut Vec::new(), Duration::from_secs(5));
        assert_eq!(color, Some((0, 0, 0)));
        assert_eq!(rest(&input), paste);
    }

    #[test]
    fn a_paste_before_the_answers_is_dropped_to_its_end() {
        let (mut terminal, input) = std::os::unix::net::UnixStream::pair().unwrap();
        // Longer than the bound of the answers, which comes after it.
        let paste = [b"\x1b[200~".as_slice(), &[b'y'; 5000], b"\ri\x1b[201~"].concat();
        terminal
            .write_all(&[&paste, b"\x1b]11;rgb:0/0/0\x07".as_slice(), DA1].concat())
            .unwrap();
        let color = query_background(input.as_fd(), &mut Vec::new(), Duration::from_secs(5));
        assert_eq!(color, Some((0, 0, 0)));
        assert_eq!(rest(&input), b"");
        // A paste that starts at the bound of the answers.
        let (mut terminal, input) = std::os::unix::net::UnixStream::pair().unwrap();
        let typed = [&[b'x'; MAX_ANSWERS - 6][..], b"\x1b[200~y\ri\x1b[201~"].concat();
        terminal.write_all(&typed).unwrap();
        let wait = Duration::from_millis(50);
        assert_eq!(query_background(input.as_fd(), &mut Vec::new(), wait), None);
        assert_eq!(rest(&input), b"");
        // A paste that pauses for longer than the wait, and pastes whose
        // start comes in two parts across the end of the wait.
        let pastes: [&[&[u8]]; 3] = [
            &[b"\x1b[200~y", b"\r", b"i\x1b[201~"],
            &[b"\x1b[20", b"0~y\ri\x1b[201~"],
            &[b"\x1b[200", b"~y\ri\x1b[201~"],
        ];
        for parts in pastes {
            let (mut terminal, input) = std::os::unix::net::UnixStream::pair().unwrap();
            // The first part comes before the end of the wait, the others
            // after it.
            terminal.write_all(parts[0]).unwrap();
            let later: Vec<Vec<u8>> = parts[1..].iter().map(|part| part.to_vec()).collect();
            let typing = std::thread::spawn(move || {
                for part in later {
                    std::thread::sleep(Duration::from_millis(100));
                    terminal.write_all(&part).unwrap();
                }
                terminal
            });
            let wait = Duration::from_millis(50);
            assert_eq!(query_background(input.as_fd(), &mut Vec::new(), wait), None);
            let _terminal = typing.join().unwrap();
            assert_eq!(rest(&input), b"");
        }
    }

    #[test]
    fn without_an_answer_to_osc_11_the_wait_ends_with_da1() {
        let start = Instant::now();
        assert_eq!(background(DA1, Duration::from_secs(10)).0, None);
        assert!(start.elapsed() < Duration::from_secs(5));
        // A terminal that answers nothing gives no color at the end of the
        // wait.
        assert_eq!(background(b"", Duration::from_millis(50)).0, None);
    }

    #[test]
    fn the_answer_to_osc_11_has_1_to_4_hex_digits_per_color() {
        let parse = |answer: &str| parse_background(format!("\x1b]11;{answer}\x07").as_bytes());
        assert_eq!(parse("rgb:f/8/0"), Some((255, 136, 0)));
        assert_eq!(parse("rgb:fff/800/000"), Some((255, 128, 0)));
        assert_eq!(parse("rgb:FFFF/0000/7fff"), Some((255, 0, 127)));
        for answer in [
            "rgb:28/28",
            "rgb:28/28/28/28",
            "rgb:12345/0/0",
            "rgb:/0/0",
            "rgb:+f/0/0",
            "rgb:zz/0/0",
            "rgba:28/28/28/ff",
            "#282828",
        ] {
            assert_eq!(parse(answer), None, "{answer}");
        }
        // An OSC 11 after the answer to DA1 is not an answer.
        assert_eq!(
            parse_background(&[DA1, b"\x1b]11;rgb:0/0/0\x07"].concat()),
            None
        );
    }

    proptest::proptest! {
        #[test]
        fn any_bytes_parse_without_a_panic(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64)) {
            let _ = parse_background(&bytes);
            let answer = [b"\x1b]11;rgb:".as_slice(), &bytes, b"\x07"].concat();
            let _ = parse_background(&answer);
        }
    }

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(OsString::from))
    }

    fn open(file: &str, log: Option<&str>) -> Result<Command, String> {
        Ok(Command::Open(Args {
            file: file.into(),
            log: log.map(PathBuf::from),
            touch: false,
            shared_log: false,
        }))
    }

    #[test]
    fn the_log_defaults_to_the_file_with_the_extension_log() {
        assert_eq!(parse(&["a/run.md"]), open("a/run.md", Some("a/run.log")));
        assert_eq!(parse(&["run"]), open("run", Some("run.log")));
    }

    #[test]
    fn log_options_set_or_remove_the_log() {
        assert_eq!(
            parse(&["--log", "x.txt", "r.md"]),
            open("r.md", Some("x.txt"))
        );
        assert_eq!(parse(&["r.md", "--log=x.txt"]), open("r.md", Some("x.txt")));
        assert_eq!(parse(&["--no-log", "r.md"]), open("r.md", None));
        let Ok(Command::Open(args)) = parse(&["--shared-log", "r.md"]) else {
            panic!("not parsed");
        };
        assert!(args.shared_log && args.log == Some("r.log".into()));
    }

    #[test]
    fn touch_turns_on_touch_mode() {
        let Ok(Command::Open(args)) = parse(&["r.md", "--touch"]) else {
            panic!("not parsed");
        };
        assert!(args.touch);
        let Ok(Command::Open(args)) = parse(&["r.md"]) else {
            panic!("not parsed");
        };
        assert!(!args.touch);
    }

    #[test]
    fn log_paths_keep_bytes_that_are_not_utf_8() {
        let path = OsStr::from_bytes(b"/tmp/\xff.log");
        let joined = OsStr::from_bytes(b"--log=/tmp/\xff.log");
        for args in [vec![OsStr::new("--log"), path], vec![joined]] {
            let args = args
                .into_iter()
                .chain([OsStr::new("r.md")])
                .map(OsString::from);
            let Ok(Command::Open(parsed)) = parse_args(args) else {
                panic!("not parsed");
            };
            assert_eq!(parsed.log.as_deref(), Some(std::path::Path::new(path)));
        }
    }

    #[test]
    fn help_and_version_win_over_the_arguments_after_them() {
        assert_eq!(
            parse(&["r.md", "--bad", "-h"]),
            Err("unknown option '--bad'".into())
        );
        assert_eq!(parse(&["r.md", "--help", "--bad"]), Ok(Command::Help));
        assert_eq!(parse(&["-V"]), Ok(Command::Version));
        assert_eq!(parse(&["--version", "r.md"]), Ok(Command::Version));
    }

    #[test]
    fn a_double_dash_ends_the_options() {
        assert_eq!(parse(&["--", "-r.md"]), open("-r.md", Some("-r.log")));
        assert_eq!(parse(&["-"]), open("-", Some("-.log")));
    }

    #[test]
    fn invalid_arguments_are_errors() {
        let cases: &[(&[&str], &str)] = &[
            (&[], "the FILE argument is missing"),
            (&["--no-log"], "the FILE argument is missing"),
            (&["a.md", "b.md"], "unexpected argument 'b.md'"),
            (&["-x", "a.md"], "unknown option '-x'"),
            (&["a.md", "--log"], "--log needs a PATH"),
            (&["a.md", "--log", ""], "--log needs a PATH"),
            (&["a.md", "--log="], "--log needs a PATH"),
            (
                &["--log", "x", "--log", "y", "a.md"],
                "--log is given twice",
            ),
            (
                &["--log", "x", "--no-log", "a.md"],
                "use --log or --no-log, not both",
            ),
            (
                &["--no-log", "--shared-log", "a.md"],
                "use --no-log or --shared-log, not both",
            ),
        ];
        for (args, error) in cases {
            assert_eq!(parse(args), Err(error.to_string()), "{args:?}");
        }
    }

    #[test]
    fn keys_map_to_the_actions_of_the_document_view() {
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let cases = [
            (key(KeyCode::Char('q')), Some(Action::Quit)),
            (ctrl('c'), Some(Action::Quit)),
            (key(KeyCode::Char('c')), None),
            (key(KeyCode::Char('j')), Some(Action::Select(1))),
            (key(KeyCode::Down), Some(Action::Select(1))),
            (key(KeyCode::Char('k')), Some(Action::Select(-1))),
            (key(KeyCode::Up), Some(Action::Select(-1))),
            (key(KeyCode::Home), Some(Action::First)),
            (key(KeyCode::End), Some(Action::Last)),
            (key(KeyCode::PageDown), Some(Action::Page(1))),
            (key(KeyCode::PageUp), Some(Action::Page(-1))),
            (key(KeyCode::Enter), Some(Action::Run)),
            (key(KeyCode::Char('i')), Some(Action::Input)),
            (key(KeyCode::Char('o')), Some(Action::Output)),
            (ctrl('o'), None),
            (ctrl('r'), Some(Action::Reload)),
            (key(KeyCode::Char('r')), None),
            (key(KeyCode::Char('x')), None),
        ];
        for (key, expected) in cases {
            assert_eq!(action(&Event::Key(key), SIZE), expected, "{key:?}");
        }
    }

    #[test]
    fn key_releases_do_nothing() {
        let mut key = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        key.kind = KeyEventKind::Release;
        assert_eq!(action(&Event::Key(key), SIZE), None);
    }

    #[test]
    fn a_paste_does_nothing_in_the_document_view() {
        assert_eq!(action(&Event::Paste("\r\n".into()), SIZE), None);
    }

    #[test]
    fn a_screen_too_small_for_the_view_takes_only_the_keys_that_quit() {
        let key = |c| Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        for size in [Size::new(39, 8), Size::new(40, 7)] {
            assert_eq!(action(&key('q'), size), Some(Action::Quit));
            assert_eq!(action(&key('j'), size), None);
        }
        assert_eq!(action(&key('j'), Size::new(40, 8)), Some(Action::Select(1)));
    }

    #[test]
    fn a_runbook_that_is_a_fifo_fails_at_once() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("run.md");
        let mode = rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR;
        rustix::fs::mknodat(rustix::fs::CWD, &fifo, rustix::fs::FileType::Fifo, mode, 0).unwrap();
        let error = read_runbook(&fifo).unwrap_err();
        assert!(error.ends_with(": not a regular file"), "{error}");
    }

    #[test]
    fn io_messages_lose_the_os_error_number() {
        let error = std::io::Error::from_raw_os_error(2);
        assert_eq!(io_message(&error), "No such file or directory");
    }

    fn app(markdown: &str, tmp: &Path) -> App {
        let workspace = run::Workspace::create(tmp).unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let bash = run::find_in_path("bash", &path).unwrap();
        let state = run::State::new(tmp.into(), [("PATH".into(), path)]);
        let session = run::Session::new(workspace, bash, state, tmp.join("run.md"), None);
        let view = view::View::new(doc::parse(markdown), "run.md".into());
        App::new(view, session.unwrap(), crossbeam_channel::never())
    }

    fn enter(app: &mut App, size: Size) {
        let key = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.handle(&key, size), None);
    }

    fn key(app: &mut App, code: KeyCode) {
        let key = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        assert_eq!(app.handle(&key, SIZE), None);
    }

    fn with_log(app: &mut App, path: &Path) -> std::thread::JoinHandle<()> {
        let (log, thread) = log::spawn(log::open(path, false).unwrap(), |e| panic!("{e}"));
        app.log = Some(log);
        thread
    }

    /// The lines of the log at `path`. It takes the log of `app`, so that
    /// its thread writes them all and ends.
    fn log_lines(app: &mut App, thread: std::thread::JoinHandle<()>, path: &Path) -> Vec<String> {
        drop(app.log.take());
        thread.join().unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        text.lines().map(String::from).collect()
    }

    #[test]
    fn a_run_writes_its_section_in_the_log() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("run.log");
        let mut app = app(
            "```bash [name:hello]\nprintf 'hi\\r\\nthere'\n```\n",
            tmp.path(),
        );
        let thread = with_log(&mut app, &path);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        let lines = log_lines(&mut app, thread, &path);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[0].starts_with("=== START hello "), "{lines:?}");
        assert_eq!(lines[1..3], ["hi", "there"]);
        assert!(lines[3].starts_with("=== END hello rc=0 "), "{lines:?}");
    }

    #[test]
    fn a_run_that_ends_while_another_writes_goes_in_the_log_at_once() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("run.log");
        let text = "```bash [name:long]\necho a1; sleep 0.5; echo a2\n```\n\n\
                    ```bash [name:short]\necho b1\n```\n";
        let mut app = app(text, tmp.path());
        let thread = with_log(&mut app, &path);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !app.view.output(0).is_empty());
        key(&mut app, KeyCode::Char('j'));
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        // The times at the end of the START and END lines vary.
        let lines = log_lines(&mut app, thread, &path).into_iter().map(|line| {
            match line.starts_with("=== START") || line.starts_with("=== END") {
                true => line.rsplit_once(' ').unwrap().0.to_string(),
                false => line,
            }
        });
        let expected = [
            "=== START long",
            "a1",
            "=== START short",
            "b1",
            "=== END short rc=0",
            "=== CONTINUE long",
            "a2",
            "=== END long rc=0",
        ];
        assert_eq!(lines.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_block_with_the_header_of_old_runbooks_writes_no_section() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("run.log");
        let old = "```bash [name:old]\nexec > >(tee -a /dev/null) 2>&1\necho old\n```\n\n";
        let new = "```bash [name:new]\necho new\n```\n";
        let mut app = app(&format!("{old}{new}"), tmp.path());
        let thread = with_log(&mut app, &path);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        key(&mut app, KeyCode::Char('j'));
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        let lines = log_lines(&mut app, thread, &path);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].starts_with("=== START new "), "{lines:?}");
    }

    fn app_on_file(text: &str, tmp: &Path) -> App {
        let mut app = app(text, tmp);
        std::fs::write(app.session.file(), text).unwrap();
        app.text = text.into();
        app
    }

    fn fence(name: &str, code: &str) -> String {
        format!("```bash [name:{name}]\n{code}\n```\n\n")
    }

    #[test]
    fn a_reload_keeps_the_output_of_each_block_and_marks_the_changed_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let unnamed = "```bash\necho c\n```\n\n";
        let first = [fence("a", "echo a"), fence("b", "echo b"), unnamed.into()].concat();
        let mut app = app_on_file(&first, tmp.path());
        for _ in 0..3 {
            enter(&mut app, SIZE);
            read_until(&mut app, SIZE, |app| !running(app));
            key(&mut app, KeyCode::Char('j'));
        }
        app.view.select_first(SIZE);
        // b changes its code and moves up, c goes, and a block is new.
        let second = [
            fence("b", "echo B"),
            fence("a", "echo a"),
            fence("new", "true"),
        ]
        .concat();
        std::fs::write(app.session.file(), &second).unwrap();
        assert_eq!(app.handle(&ctrl('r'), SIZE), None);
        assert_eq!(
            app.view.notice.as_deref(),
            Some("reloaded: 1 new, 1 changed, 1 removed")
        );
        assert_eq!(app.view.selected, Some(1));
        assert_eq!(app.view.doc.label(1), "a");
        let text = |i| {
            app.view
                .output(i)
                .iter()
                .map(Line::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            (text(0), text(1), text(2)),
            (vec!["b".into()], vec!["a".into()], vec![])
        );
        assert!(app.view.changed(0) && !app.view.changed(1));
        assert!(app.view.status(2).is_none());
        // A question follows its block, and goes with it. The next key
        // answers a question: a change of the file reloads it.
        key(&mut app, KeyCode::Char('k'));
        enter(&mut app, SIZE);
        assert_eq!(app.question, Some(Question::Rerun(0)));
        std::fs::write(
            app.session.file(),
            [fence("x", "true"), second.clone()].concat(),
        )
        .unwrap();
        app.reload(SIZE);
        assert_eq!(app.question, Some(Question::Rerun(1)));
        std::fs::write(app.session.file(), fence("a", "echo a")).unwrap();
        app.reload(SIZE);
        assert_eq!((&app.question, &app.view.question), (&None, &None));
        // The selection moved to a, which Enter would run unseen: the keys
        // pause, as after the end of a run.
        let notice = app.view.notice.as_deref();
        assert_eq!(notice, Some("reloaded: 3 removed; keys off for 1 s"));
        assert!(app.paused_until.is_some());
        app.paused_until = None;
        std::fs::write(app.session.file(), &second).unwrap();
        app.reload(SIZE);
        // A run of b clears its mark, and a reload with no change says so.
        key(&mut app, KeyCode::Char('k'));
        enter(&mut app, SIZE);
        key(&mut app, KeyCode::Char('y'));
        assert!(!app.view.changed(0));
        read_until(&mut app, SIZE, |app| !running(app));
        app.handle(&ctrl('r'), SIZE);
        assert_eq!(app.view.notice.as_deref(), Some("reloaded: no change"));
    }

    #[test]
    fn a_block_that_starts_to_wait_for_input_rings_the_bell_once() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\nread -rsp 'Password: ' a\n```\n", tmp.path());
        let ring = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !app.runs().next().unwrap().1.hides_input() {
                assert!(Instant::now() < deadline, "the echo stays on");
                std::thread::sleep(Duration::from_millis(10));
            }
            // A state that lasts less than a tick does not count.
            app.tick();
            assert!(!app.bell);
            app.tick();
            assert!(std::mem::take(&mut app.bell));
        };
        enter(&mut app, SIZE);
        ring(&mut app);
        app.tick();
        assert!(!app.bell);
        // A new run of a block whose run ended while it waited starts with
        // no note, and rings again.
        app.runs().next().unwrap().1.write(b"\x03");
        read_until(&mut app, SIZE, |app| !running(app));
        enter(&mut app, SIZE);
        key(&mut app, KeyCode::Char('y'));
        assert!(!markup(&app.view.rows(80).0).contains("waits for input"));
        ring(&mut app);
    }

    #[test]
    fn output_that_leaves_the_alternate_screen_starts_no_new_wait() {
        let tmp = tempfile::tempdir().unwrap();
        let code = "```bash\n(sleep 0.5; printf '\\e[?1049h'; sleep 0.2; printf '\\e[?1049l') &\n\
                    read -rs a\n```\n";
        let mut app = app(code, tmp.path());
        enter(&mut app, SIZE);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !app.runs().next().unwrap().1.hides_input() {
            assert!(Instant::now() < deadline, "the echo stays on");
            std::thread::sleep(Duration::from_millis(10));
        }
        app.tick();
        app.tick();
        assert!(std::mem::take(&mut app.bell));
        read_until(&mut app, SIZE, |app| app.view.alternate(0));
        app.tick();
        read_until(&mut app, SIZE, |app| !app.view.alternate(0));
        app.tick();
        app.tick();
        assert!(!app.bell);
        app.runs().next().unwrap().1.write(b"x\r");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_full_screen_program_that_reads_keys_rings_no_bell() {
        let tmp = tempfile::tempdir().unwrap();
        // As htop or less: the alternate screen, then keys with no echo.
        let code = "```bash\nprintf '\\e[?1049h'\nread -rsn1 key\n```\n";
        let mut app = app(code, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| app.view.alternate(0));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !app.runs().next().unwrap().1.hides_input() {
            assert!(Instant::now() < deadline, "the echo stays on");
            std::thread::sleep(Duration::from_millis(10));
        }
        app.tick();
        app.tick();
        assert!(!app.bell);
        app.runs().next().unwrap().1.write(b"k");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_toast_asks_herdr_to_show_that_the_block_waits() {
        let command = toast_command(Path::new("/bin/herdr"), "login");
        let args: Vec<_> = command.get_args().collect();
        let expected = [
            "notification",
            "show",
            "stepbook",
            "--body",
            "login waits for input",
        ];
        assert_eq!(args, [&expected[..], &["--sound", "request"]].concat());
    }

    #[test]
    fn a_block_that_a_reload_removes_stays_until_its_run_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let first = [fence("first", "true"), fence("long", "sleep 1; echo done")].concat();
        let mut app = app_on_file(&first, tmp.path());
        key(&mut app, KeyCode::Char('j'));
        enter(&mut app, SIZE);
        // The full-screen view of the block follows it, through a change
        // of the file: its keys go to the program.
        key(&mut app, KeyCode::Char('o'));
        std::fs::write(app.session.file(), "Text.\n").unwrap();
        app.reload(SIZE);
        assert!(matches!(&app.view.mode, view::Mode::Full(full) if full.block == 0));
        app.handle(&ctrl('o'), SIZE);
        // The removed block keeps its own code.
        let (lines, blocks) = app.view.rows(60);
        let code = lines[blocks[0].clone()].iter().map(Line::to_string);
        assert!(code.into_iter().any(|line| line.contains("sleep 1")));
        // The summary compares with the file before: the block counts as
        // removed once, and its key back is a new block, with its run.
        std::fs::write(app.session.file(), "Other text.\n").unwrap();
        app.handle(&ctrl('r'), SIZE);
        assert_eq!(app.view.notice.as_deref(), Some("reloaded: no change"));
        let again = first.replace("first", "again");
        std::fs::write(app.session.file(), again.replace("echo done", "echo DONE")).unwrap();
        app.handle(&ctrl('r'), SIZE);
        // The selected block has new code, which Enter would run unseen.
        let notice = app.view.notice.as_deref();
        assert_eq!(notice, Some("reloaded: 2 new; keys off for 1 s"));
        app.paused_until = None;
        assert!(running(&app) && app.view.changed(1));
        std::fs::write(app.session.file(), "Text.\n").unwrap();
        app.handle(&ctrl('r'), SIZE);
        assert_eq!(app.view.notice.as_deref(), Some("reloaded: 2 removed"));
        assert_eq!(app.view.doc.blocks.len(), 1);
        assert_eq!(app.view.doc.blocks[0].problem, Some(doc::REMOVED));
        assert!(running(&app));
        assert_eq!(app.view.selected, Some(0));
        read_until(&mut app, SIZE, |app| !running(app));
        app.refresh(SIZE);
        assert_eq!(app.view.doc.blocks.len(), 0);
        assert_eq!(app.view.selected, None);
        // The first block of a runbook that had none takes the selection.
        std::fs::write(app.session.file(), fence("new", "true")).unwrap();
        app.handle(&ctrl('r'), SIZE);
        assert_eq!(app.view.selected, Some(0));
        // Enter would run it unseen.
        let notice = app.view.notice.as_deref();
        assert_eq!(notice, Some("reloaded: 1 new; keys off for 1 s"));
        app.paused_until = None;
        // A runbook that cannot be read: the footer says why.
        std::fs::remove_file(app.session.file()).unwrap();
        app.handle(&ctrl('r'), SIZE);
        let notice = app.view.notice.as_deref().unwrap();
        assert!(notice.starts_with("no reload: cannot read "), "{notice}");
    }

    #[test]
    fn a_run_that_stepbook_stops_ends_its_section_in_the_log() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("run.log");
        let mut app = app(
            "```bash [name:long]\necho started; sleep 30\n```\n",
            tmp.path(),
        );
        let thread = with_log(&mut app, &path);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !app.view.output(0).is_empty());
        // As at the end of stepbook, after the event loop.
        for (_, run) in app.runs() {
            run.signal(Signal::KILL);
        }
        let (_sender, control) = crossbeam_channel::unbounded();
        app.drain_runs(&control, Duration::from_secs(10));
        let lines = log_lines(&mut app, thread, &path);
        assert_eq!(lines[1], "started");
        assert!(lines[2].starts_with("=== END long rc=137 "), "{lines:?}");
    }

    #[test]
    fn a_full_log_holds_the_runs_that_write_to_it_and_loses_no_output() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\nseq 100000\n```\n", tmp.path());
        // A channel that nothing reads yet, as with a disk that hangs.
        let (log, messages) = crossbeam_channel::bounded(1);
        app.log = Some(log);
        enter(&mut app, SIZE);
        let (_sender, control) = crossbeam_channel::unbounded();
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut reads = 0;
        while let Some(incoming) = app.next(&control, Some(deadline)) {
            if let Ok(Incoming::Run(i, event)) = incoming {
                app.read(i, event);
                reads += 1;
            }
        }
        // The START line fills the channel, and the first output waits:
        // the run gets no other read, and its program waits too.
        assert_eq!((reads, app.log_queue.len()), (1, 1));
        assert!(running(&app));
        let thread = std::thread::spawn(move || {
            let mut output = Vec::new();
            for message in messages {
                if let log::Message::Output { bytes, .. } = message {
                    output.extend(bytes);
                }
            }
            output
        });
        read_until(&mut app, SIZE, |app| !running(app));
        // The messages that wait in the queue, as at the end of stepbook.
        app.drain_runs(&control, Duration::from_secs(10));
        drop(app.log.take());
        let output = String::from_utf8(thread.join().unwrap()).unwrap();
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!((lines.len(), lines.last()), (100_000, Some(&"100000")));
    }

    #[test]
    fn a_full_log_holds_only_the_runs_that_write_to_it() {
        let tmp = tempfile::tempdir().unwrap();
        // The header of old runbooks: the run writes no section.
        let text = "```bash\nexec > >(tee -a /dev/null) 2>&1\necho old\n```\n";
        let mut app = app(text, tmp.path());
        let (log, messages) = crossbeam_channel::bounded(1);
        app.log = Some(log);
        let end = |id| log::Message::End {
            id,
            rc: 0,
            time: SystemTime::now(),
        };
        app.log(end(98));
        app.log(end(99));
        assert_eq!(app.log_queue.len(), 1);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(app.log_queue.len(), 1);
        // With no run left, the loop still sends what waits, once the log
        // has room.
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            messages.iter().count()
        });
        let (_sender, control) = crossbeam_channel::unbounded();
        let deadline = Instant::now() + Duration::from_millis(500);
        assert!(app.next(&control, Some(deadline)).is_none());
        assert!(app.log_queue.is_empty());
        drop(app.log.take());
        assert_eq!(reader.join().unwrap(), 2);
    }

    #[test]
    fn the_tick_comes_while_a_block_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\nsleep 1\n```\n", tmp.path());
        app.ticks = crossbeam_channel::tick(Duration::from_millis(10));
        enter(&mut app, SIZE);
        let (_sender, control) = crossbeam_channel::unbounded();
        let deadline = Instant::now() + Duration::from_secs(5);
        let incoming = app.next(&control, Some(deadline));
        assert!(matches!(incoming, Some(Ok(Incoming::Tick))));
        app.ticks = crossbeam_channel::never();
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn the_drain_at_the_end_waits_only_for_the_runs_that_write_to_the_log() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("run.log");
        let mut app = app("```bash\ntrue\n```\n\n```bash\nsleep 30\n```\n", tmp.path());
        let thread = with_log(&mut app, &path);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        let (_sender, control) = crossbeam_channel::unbounded();
        let quick = Duration::from_secs(5);
        let start = Instant::now();
        app.drain_runs(&control, Duration::from_secs(10));
        assert!(start.elapsed() < quick);
        // A run that goes on, with no log.
        log_lines(&mut app, thread, &path);
        key(&mut app, KeyCode::Char('j'));
        enter(&mut app, SIZE);
        let start = Instant::now();
        app.drain_runs(&control, Duration::from_secs(10));
        assert!(start.elapsed() < quick);
        for (_, run) in app.runs() {
            run.signal(Signal::KILL);
        }
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn the_messages_that_wait_for_the_log_go_at_the_end() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("Text.\n", tmp.path());
        let (log, messages) = crossbeam_channel::bounded(1);
        app.log = Some(log);
        let end = |id| log::Message::End {
            id,
            rc: 0,
            time: SystemTime::now(),
        };
        app.log(end(1));
        app.log(end(2));
        assert_eq!(app.log_queue.len(), 1);
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            messages.iter().count()
        });
        let (_sender, control) = crossbeam_channel::unbounded();
        app.drain_runs(&control, Duration::from_secs(10));
        drop(app.log.take());
        assert_eq!(reader.join().unwrap(), 2);
    }

    #[test]
    fn enter_on_a_block_that_has_run_asks_before_it_runs_it_again() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash [name:count]\necho run >> runs\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        enter(&mut app, SIZE);
        assert_eq!(app.view.question.as_deref(), Some("Re-run count?"));
        // A resize is no answer, and every key but y says no.
        assert_eq!(app.handle(&Event::Resize(80, 24), SIZE), None);
        assert!(app.question.is_some());
        // A screen too small for the view does not show the question.
        let y = Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert_eq!(app.handle(&y, Size::new(30, 6)), None);
        assert!(app.question.is_some() && !running(&app));
        key(&mut app, KeyCode::Enter);
        assert_eq!(
            (app.question.as_ref(), app.view.question.as_ref()),
            (None, None)
        );
        assert!(!running(&app));
        enter(&mut app, SIZE);
        key(&mut app, KeyCode::Char('y'));
        assert_eq!(app.view.output(0), []);
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("runs")).unwrap(),
            "run\nrun\n"
        );
    }

    #[test]
    fn a_key_release_answers_no_question() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\ntrue\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        enter(&mut app, SIZE);
        let mut release = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert_eq!(app.handle(&Event::Key(release), SIZE), None);
        assert_eq!(app.question, Some(Question::Rerun(0)));
    }

    #[test]
    fn y_shows_a_block_that_a_resize_hid_and_asks_again() {
        let tmp = tempfile::tempdir().unwrap();
        let steps = "Step.\n\n".repeat(30);
        let mut app = app(&format!("{steps}```bash\ntrue\n```\n"), tmp.path());
        app.view.select_last(SIZE);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        enter(&mut app, SIZE);
        // The view scrolls back to the top, as after a resize.
        app.view.scroll = 0;
        key(&mut app, KeyCode::Char('y'));
        assert!(app.question.is_some() && !running(&app) && app.view.scroll > 0);
        key(&mut app, KeyCode::Char('y'));
        assert!(app.question.is_none() && running(&app));
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn enter_on_a_block_off_the_screen_only_shows_it() {
        let tmp = tempfile::tempdir().unwrap();
        let steps = "Step.\n\n".repeat(30);
        let mut app = app(&format!("{steps}```bash\ntrue\n```\n"), tmp.path());
        assert_eq!((app.view.selected, app.view.scroll), (Some(0), 0));
        enter(&mut app, SIZE);
        assert!(!running(&app) && app.view.scroll > 0);
        enter(&mut app, SIZE);
        assert!(running(&app));
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn enter_and_the_answers_act_on_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\ntrue\n```\n", tmp.path());
        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        assert!(app.acts(&press(KeyCode::Enter), SIZE));
        assert!(!app.acts(&press(KeyCode::Char('j')), SIZE));
        assert!(!app.acts(&Event::Resize(80, 24), SIZE));
        app.question = Some(Question::Quit);
        assert!(app.acts(&press(KeyCode::Char('j')), SIZE));
        let mut release = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert!(!app.acts(&Event::Key(release), SIZE));
    }

    #[test]
    fn enter_says_why_a_block_does_not_run() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(
            "```bash [name:a]\nread\n```\n\n```bash [name:b]\n```\n\n```bash [name:b]\n```\n",
            tmp.path(),
        );
        enter(&mut app, SIZE);
        enter(&mut app, SIZE);
        assert_eq!(
            app.view.notice.as_deref(),
            Some("already running: i to type, o to view")
        );
        // Input mode clears it, as does the full-screen view of the run:
        // it would hide the keys that leave.
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.view.notice, None);
        app.handle(&ctrl('o'), SIZE);
        enter(&mut app, SIZE);
        key(&mut app, KeyCode::Char('o'));
        assert_eq!(app.view.notice, None);
        app.handle(&ctrl('o'), SIZE);
        key(&mut app, KeyCode::Down);
        enter(&mut app, SIZE);
        assert_eq!(
            app.view.notice.as_deref(),
            Some("cannot run: duplicate name")
        );
        // The notification ends after 3 seconds, when the loop wakes up.
        let until = app.notice_until.unwrap();
        assert!(until > Instant::now() + Duration::from_millis(2_900));
        assert_eq!(app.deadline(), Some(until));
        app.expire();
        assert!(app.view.notice.is_some());
        app.notice_until = Some(Instant::now());
        app.expire();
        assert_eq!((app.view.notice.as_ref(), app.deadline()), (None, None));
        let ran = &app.ran[&0];
        ran.run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn input_mode_sends_the_keys_to_the_program_until_its_run_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(
            "```bash\nread -rs -p 'Password: ' pw\necho\necho \"got $pw\"\n```\n",
            tmp.path(),
        );
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("Password:"));
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.view.mode, view::Mode::Input(0));
        // The keys of the document view go to the program too, o
        // included: only ctrl-o leaves.
        for c in "qj ox".chars() {
            key(&mut app, KeyCode::Char(c));
        }
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(output(&app, 0), "Password:\ngot qj ox");
        assert_eq!(app.view.mode, view::Mode::Normal);
    }

    #[test]
    fn ctrl_o_leaves_input_mode_and_i_needs_a_running_block() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\necho ready\nread\n```\n", tmp.path());
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.view.mode, view::Mode::Normal);
        assert_eq!(app.view.notice.as_deref(), Some("not running: ↵ runs it"));
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.handle(&ctrl('o'), SIZE), None);
        assert_eq!(app.view.mode, view::Mode::Normal);
        // On a screen too small for the view, a key leaves input mode, and
        // goes nowhere.
        key(&mut app, KeyCode::Char('i'));
        let small = Size::new(30, 6);
        assert_eq!(app.handle(&Event::Resize(30, 6), small), None);
        let enter_key = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.handle(&enter_key, small), None);
        assert_eq!(app.view.mode, view::Mode::Normal);
        std::thread::sleep(Duration::from_millis(100));
        assert!(running(&app));
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn the_arrows_follow_the_application_cursor_mode_of_the_program() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(
            "```bash\nprintf '\\e[?1h'\necho ready\nIFS= read -rsn3 k\nprintf '%q\\n' \"$k\"\n```\n",
            tmp.path(),
        );
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('i'));
        key(&mut app, KeyCode::Up);
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(output(&app, 0), "ready\n$'\\EOA'");
    }

    #[test]
    fn a_paste_in_input_mode_reaches_the_program_between_the_marks_it_asked_for() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(
            "```bash\nprintf '\\e[?2004h'\necho ready\nIFS= read -rsN15 k\nprintf '%q\\n' \"$k\"\n```\n",
            tmp.path(),
        );
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.handle(&Event::Paste("a\tb".into()), SIZE), None);
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(output(&app, 0), "ready\n$'\\E[200~a\\tb\\E[201~'");
    }

    fn full(app: &App) -> &view::Full {
        match &app.view.mode {
            view::Mode::Full(full) => full,
            mode => panic!("not in the full-screen view: {mode:?}"),
        }
    }

    /// Reads the output of the runs and makes the rows of the full-screen
    /// view until `done`. On a slow machine, the output that the test
    /// waits for can come after the key that opened the view. While the
    /// reader of the run holds its terminal, the rows come later, with
    /// no new output.
    fn until_full_rows(app: &mut App, done: impl Fn(&[Line]) -> bool) {
        let (_sender, control) = crossbeam_channel::unbounded();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&full(app).rows.lines) {
            assert!(Instant::now() < deadline, "no rows");
            let wait = Instant::now() + Duration::from_millis(10);
            if let Some(Ok(Incoming::Run(i, event))) = app.next(&control, Some(wait)) {
                app.read(i, event);
            }
            app.refresh(SIZE);
        }
    }

    #[test]
    fn the_full_screen_view_of_a_running_block_has_the_size_of_the_screen() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\necho ready\nread\nstty size\nread\nstty size\n```\n";
        let mut app = app(block, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('o'));
        // The rows of the screen, while the block runs.
        until_full_rows(&mut app, |lines| lines.len() == 23);
        // The keys go to the program.
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| {
            markup(&full(app).rows.lines).contains("23 80")
        });
        // ctrl-o gives the PTY its size in the document view back.
        assert_eq!(app.handle(&ctrl('o'), SIZE), None);
        assert_eq!(app.view.mode, view::Mode::Normal);
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
        let (columns, rows) = app.view.pty_size(0, SIZE);
        assert_eq!(
            output(&app, 0).lines().last(),
            Some(&*format!("{rows} {columns}"))
        );
    }

    #[test]
    fn a_resize_gives_the_block_of_the_full_screen_view_the_new_screen() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\necho ready\nread\nstty size\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('o'));
        let size = Size::new(100, 30);
        assert_eq!(app.handle(&Event::Resize(100, 30), size), None);
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, size, |app| !running(app));
        // After the run, the view stays, with the scrollback and the screen.
        assert_eq!(markup(&full(&app).rows.lines), "ready\n\n29 100");
    }

    #[test]
    fn after_the_run_the_keys_of_the_full_screen_view_scroll_or_go_back() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\nseq 100\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        // Long after the end of the run, as the keys pause just after it.
        app.ran.get_mut(&0).unwrap().ended = Some(Instant::now() - Duration::from_secs(5));
        let scroll = |app: &mut App, code| {
            key(app, code);
            full(app).scroll
        };
        key(&mut app, KeyCode::Char('o'));
        app.refresh(SIZE);
        assert_eq!(full(&app).rows.lines.len(), 100);
        // The scroll counts the lines under the screen: 0 at the end, and
        // at most 77, as the screen shows 23 of the 100 lines.
        assert_eq!(scroll(&mut app, KeyCode::Up), 1);
        assert_eq!(scroll(&mut app, KeyCode::Char('k')), 2);
        assert_eq!(scroll(&mut app, KeyCode::Char('j')), 1);
        assert_eq!(scroll(&mut app, KeyCode::PageUp), 24);
        assert_eq!(scroll(&mut app, KeyCode::PageDown), 1);
        assert_eq!(scroll(&mut app, KeyCode::Down), 0);
        assert_eq!(scroll(&mut app, KeyCode::Down), 0);
        assert_eq!(scroll(&mut app, KeyCode::Home), 77);
        assert_eq!(scroll(&mut app, KeyCode::Up), 77);
        assert_eq!(scroll(&mut app, KeyCode::End), 0);
        assert_eq!(scroll(&mut app, KeyCode::Char('c')), 0);
        let back = [
            Event::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE)),
            Event::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)),
            Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            ctrl('o'),
            ctrl('c'),
        ];
        for event in back {
            assert!(matches!(app.view.mode, view::Mode::Full(_)));
            assert_eq!(app.handle(&event, SIZE), None);
            assert_eq!(app.view.mode, view::Mode::Normal, "{event:?}");
            key(&mut app, KeyCode::Char('o'));
        }
    }

    /// Reads the messages of the runs until the mode of the view is
    /// `mode`, or until the full-screen view if `mode` is `None`.
    fn until_mode(app: &mut App, mode: Option<view::Mode>) {
        read_until(app, SIZE, |app| match &mode {
            Some(mode) => app.view.mode == *mode,
            None => matches!(app.view.mode, view::Mode::Full(_)),
        });
    }

    const FULL_SCREEN: &str = "```bash
echo before
read
printf '\\e[?1049h'
echo inside
read
printf '\\e[?1049l'
read x
echo \"got $x\"
```
";

    #[test]
    fn a_full_screen_program_shows_after_o_until_it_leaves() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(FULL_SCREEN, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("before"));
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| app.view.alternate(0));
        // The keys go to a program only after i or o. Under the block,
        // the rows from before the switch stay.
        assert_eq!(app.view.mode, view::Mode::Normal);
        let under = output(&app, 0);
        assert!(
            under.starts_with("before") && !under.contains("inside"),
            "{under}"
        );
        key(&mut app, KeyCode::Char('o'));
        until_full_rows(&mut app, |lines| markup(lines).starts_with("inside\n"));
        key(&mut app, KeyCode::Enter);
        until_mode(&mut app, Some(view::Mode::Normal));
        app.ran[&0].run.as_ref().unwrap().write(b"y\n");
        read_until(&mut app, SIZE, |app| !running(app));
        // The terminal echoes the lines that the block read.
        assert_eq!(output(&app, 0), "before\n\ny\ngot y");
    }

    #[test]
    fn from_input_mode_a_full_screen_program_goes_back_to_input_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(FULL_SCREEN, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("before"));
        key(&mut app, KeyCode::Char('i'));
        key(&mut app, KeyCode::Enter);
        until_mode(&mut app, None);
        key(&mut app, KeyCode::Enter);
        until_mode(&mut app, Some(view::Mode::Input(0)));
        key(&mut app, KeyCode::Char('y'));
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        // The terminal echoes the lines that the keys typed.
        assert_eq!(output(&app, 0), "before\n\ny\ngot y");
    }

    #[test]
    fn after_ctrl_o_o_or_i_shows_the_full_screen_program_again() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(FULL_SCREEN, tmp.path());
        enter(&mut app, SIZE);
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| app.view.alternate(0));
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(full(&app).back, Some(view::Back::Input));
        assert_eq!(app.handle(&ctrl('o'), SIZE), None);
        assert_eq!(app.view.mode, view::Mode::Normal);
        key(&mut app, KeyCode::Char('o'));
        assert_eq!(full(&app).back, Some(view::Back::Normal));
        key(&mut app, KeyCode::Enter);
        until_mode(&mut app, Some(view::Mode::Normal));
        // Keys do nothing for a moment, until the pause ends.
        assert!(app.paused_until.is_some());
        app.paused_until = None;
        // Opened on the main screen, the view has no mode to go back to: it
        // stays at the end of the run.
        key(&mut app, KeyCode::Char('o'));
        assert_eq!(full(&app).back, None);
        app.ran[&0].run.as_ref().unwrap().write(b"y\n");
        read_until(&mut app, SIZE, |app| !running(app));
        assert!(matches!(app.view.mode, view::Mode::Full(_)));
    }

    #[test]
    fn a_switch_of_another_block_leaves_input_mode_as_it_is() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(&format!("{FULL_SCREEN}\n{FULL_SCREEN}"), tmp.path());
        enter(&mut app, SIZE);
        key(&mut app, KeyCode::Down);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 1).contains("before"));
        let write = |app: &App, i, bytes: &[u8]| app.ran[&i].run.as_ref().unwrap().write(bytes);
        // The keys go to block 1, and block 0 enters, then leaves, the
        // alternate screen.
        key(&mut app, KeyCode::Char('i'));
        write(&app, 0, b"\n");
        read_until(&mut app, SIZE, |app| app.view.alternate(0));
        assert_eq!(app.view.mode, view::Mode::Input(1));
        write(&app, 0, b"\n");
        read_until(&mut app, SIZE, |app| !app.view.alternate(0));
        assert_eq!(app.view.mode, view::Mode::Input(1));
        write(&app, 0, b"y\n");
        write(&app, 1, b"\n\ny\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn after_a_run_ends_in_input_mode_keys_do_nothing_for_a_moment() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\necho ready\nread\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('i'));
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(app.view.mode, view::Mode::Normal);
        let notice = "keys off for 1 s: #1 no longer takes them";
        assert_eq!(app.view.notice.as_deref(), Some(notice));
        let until = app.paused_until.unwrap();
        assert!(until > Instant::now() + Duration::from_millis(900));
        assert_eq!(app.deadline(), Some(until));
        // A second ctrl-c, typed for the program, does not quit.
        assert_eq!(app.handle(&ctrl('c'), SIZE), None);
        // At the end of the pause, it quits.
        app.paused_until = Some(Instant::now());
        assert_eq!(app.handle(&ctrl('c'), SIZE), Some(Exit::Quit));
    }

    #[test]
    fn after_a_run_ends_in_its_full_screen_view_keys_do_nothing_for_a_moment() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\necho ready\nread\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('o'));
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        key(&mut app, KeyCode::Char('q'));
        assert!(matches!(app.view.mode, view::Mode::Full(_)));
        app.paused_until = None;
        key(&mut app, KeyCode::Char('q'));
        assert_eq!(app.view.mode, view::Mode::Normal);
    }

    #[test]
    fn the_full_screen_view_of_a_run_that_ends_on_the_alternate_screen_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\necho before\nprintf '\\e[?1049h'\necho crash\nread\n```\n";
        let mut app = app(block, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| app.view.alternate(0));
        key(&mut app, KeyCode::Char('o'));
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
        let mark = "«d:[stepbook: the last screen of the full-screen program]»";
        let lines = markup(&full(&app).rows.lines);
        assert!(
            lines.starts_with(&format!("before\n{mark}\ncrash")),
            "{lines}"
        );
        // Back in the document view, the main screen shows under the block.
        app.paused_until = None;
        key(&mut app, KeyCode::Char('q'));
        app.refresh(SIZE);
        assert_eq!(output(&app, 0), "before");
    }

    #[test]
    fn the_rows_that_the_full_screen_view_hid_show_when_it_closes() {
        let tmp = tempfile::tempdir().unwrap();
        let first = "```bash\necho a\nread\necho b\n```\n";
        let mut app = app(&format!("{first}\n{FULL_SCREEN}"), tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains('a'));
        key(&mut app, KeyCode::Down);
        enter(&mut app, SIZE);
        app.ran[&1].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| app.view.alternate(1));
        key(&mut app, KeyCode::Char('o'));
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !app.view.running(0));
        assert!(!output(&app, 0).contains('b'));
        // The refresh that closes the view makes the rows that it hid.
        app.ran[&1].run.as_ref().unwrap().write(b"\n");
        until_mode(&mut app, Some(view::Mode::Normal));
        assert_eq!(output(&app, 0), "a\n\nb");
        app.ran[&1].run.as_ref().unwrap().write(b"y\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_program_that_leaves_the_alternate_screen_on_a_tiny_screen_keeps_its_pty() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\necho before\nread\nprintf '\\e[?1049h'\nread\nprintf '\\e[?1049l'\nstty size\nread\n```\n";
        let mut app = app(block, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("before"));
        key(&mut app, KeyCode::Char('i'));
        key(&mut app, KeyCode::Enter);
        until_mode(&mut app, None);
        let tiny = Size::new(80, 3);
        assert_eq!(app.handle(&Event::Resize(80, 3), tiny), None);
        // The program leaves by itself. On a screen too small for the view,
        // nothing lays the document out: the PTY keeps the size of the
        // full-screen view.
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, tiny, |app| output(app, 0).contains("23 80"));
        assert_eq!(app.view.mode, view::Mode::Input(0));
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, tiny, |app| !running(app));
    }

    #[test]
    fn o_needs_a_block_that_has_run() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\ntrue\n```\n", tmp.path());
        key(&mut app, KeyCode::Char('o'));
        assert_eq!(app.view.mode, view::Mode::Normal);
        assert_eq!(app.view.notice.as_deref(), Some("no output: ↵ runs it"));
    }

    #[test]
    fn a_paste_of_several_lines_to_a_program_without_bracketed_paste_asks_first() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\nstty -echo\necho ready\nread a\nread b\necho \"$a+$b\"\n```\n";
        let mut app = app(block, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('i'));
        let paste = |app: &mut App, text: &str| {
            assert_eq!(app.handle(&Event::Paste(text.into()), SIZE), None);
        };
        // One line with no line feed goes at once. A control character,
        // such as ctrl-o, which readline takes for Enter, asks first.
        paste(&mut app, "\x0fz");
        assert_eq!(app.view.question.as_deref(), Some("Paste 1 line to #1?"));
        key(&mut app, KeyCode::Char('n'));
        paste(&mut app, "x\t");
        paste(&mut app, "1\r2\r");
        let question = "Paste 2 lines to #1?";
        assert_eq!(app.view.question.as_deref(), Some(question));
        // The answer waits for the frame that shows the question.
        let y = Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.acts(&y, SIZE));
        key(&mut app, KeyCode::Char('n'));
        assert_eq!(app.view.mode, view::Mode::Input(0));
        paste(&mut app, "y\r");
        let question = "Paste 1 line to #1?";
        assert_eq!(app.view.question.as_deref(), Some(question));
        assert_eq!(app.handle(&y, SIZE), None);
        key(&mut app, KeyCode::Char('z'));
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        // The terminal draws the tab of the first line as spaces.
        let line = format!("x{}y+z", " ".repeat(7));
        assert!(output(&app, 0).ends_with(&line), "{}", output(&app, 0));
    }

    #[test]
    fn a_question_that_a_reload_moves_names_its_block_as_it_is_now() {
        let tmp = tempfile::tempdir().unwrap();
        let ran = "```bash\ntrue\n```\n\n";
        let reads = "```bash\necho ready\nread -t 2\n```\n\n";
        let mut app = app_on_file(&[ran, reads].concat(), tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        enter(&mut app, SIZE);
        assert_eq!(app.view.question.as_deref(), Some("Re-run #1?"));
        // A new unnamed block above shifts the labels of the others.
        let new = "```bash\necho new\n```\n\n";
        std::fs::write(app.session.file(), [new, ran, reads].concat()).unwrap();
        app.reload(SIZE);
        assert_eq!(app.view.question.as_deref(), Some("Re-run #2?"));
        key(&mut app, KeyCode::Char('n'));
        key(&mut app, KeyCode::Char('j'));
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 2).contains("ready"));
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.handle(&Event::Paste("1\r2\r".into()), SIZE), None);
        assert_eq!(app.view.question.as_deref(), Some("Paste 2 lines to #3?"));
        std::fs::write(app.session.file(), [ran, reads].concat()).unwrap();
        app.reload(SIZE);
        assert_eq!(app.view.question.as_deref(), Some("Paste 2 lines to #2?"));
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_reload_that_changes_the_code_of_a_block_ends_its_question() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_on_file(&fence("deploy", "echo safe"), tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        enter(&mut app, SIZE);
        assert_eq!(app.question, Some(Question::Rerun(0)));
        std::fs::write(app.session.file(), fence("deploy", "echo other")).unwrap();
        app.reload(SIZE);
        assert_eq!((&app.question, &app.view.question), (&None, &None));
        let notice = app.view.notice.as_deref();
        assert_eq!(notice, Some("reloaded: 1 changed; keys off for 1 s"));
    }

    #[test]
    fn y_runs_no_block_that_a_reload_gave_a_problem() {
        let tmp = tempfile::tempdir().unwrap();
        let block = fence("x", "true");
        let mut app = app_on_file(&block, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        enter(&mut app, SIZE);
        assert_eq!(app.question, Some(Question::Rerun(0)));
        std::fs::write(app.session.file(), [block.as_str(), &block].concat()).unwrap();
        app.reload(SIZE);
        key(&mut app, KeyCode::Char('y'));
        assert!(!running(&app));
        let notice = app.view.notice.as_deref();
        assert_eq!(notice, Some("cannot run: duplicate name"));
    }

    #[test]
    fn a_reload_in_the_full_screen_view_after_the_run_pauses_the_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_on_file(&fence("deploy", "echo safe"), tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        key(&mut app, KeyCode::Char('o'));
        std::fs::write(app.session.file(), fence("deploy", "echo other")).unwrap();
        app.reload(SIZE);
        // `o`, Enter and `y`, typed ahead, would run the new code unseen.
        assert!(app.paused_until.is_some_and(|until| until > Instant::now()));
    }

    #[test]
    fn a_reload_in_input_mode_pauses_no_key() {
        let tmp = tempfile::tempdir().unwrap();
        let text = fence("reads", "echo ready; read -t 2");
        let mut app = app_on_file(&text, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('i'));
        // The keys go to the program, which a change of the code does not
        // change.
        std::fs::write(app.session.file(), text.replace("ready", "set")).unwrap();
        app.reload(SIZE);
        assert_eq!(app.view.notice.as_deref(), Some("reloaded: 1 changed"));
        assert_eq!(app.paused_until, None);
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn the_question_of_a_paste_ends_with_the_run() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\necho ready\nread -t 1\n```\n";
        let mut app = app(block, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.handle(&Event::Paste("1\r2\r".into()), SIZE), None);
        assert!(app.question.is_some());
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!((app.question, app.view.question.as_ref()), (None, None));
    }

    #[test]
    fn i_or_o_just_after_the_end_of_the_run_pause_the_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\ntrue\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.view.mode, view::Mode::Normal);
        assert!(app.paused_until.is_some());
        app.paused_until = None;
        key(&mut app, KeyCode::Char('o'));
        assert!(matches!(app.view.mode, view::Mode::Full(_)) && app.paused_until.is_some());
        app.paused_until = None;
        key(&mut app, KeyCode::Char('q'));
        // Long after the end, i only says why it does nothing.
        app.ran.get_mut(&0).unwrap().ended = Some(Instant::now() - Duration::from_secs(5));
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.paused_until, None);
        assert_eq!(app.view.notice.as_deref(), Some("not running: ↵ runs it"));
    }

    #[test]
    fn enter_and_i_wait_for_the_frame_but_keys_of_input_mode_do_not() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\ntrue\n```\n", tmp.path());
        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        assert!(app.acts(&press(KeyCode::Char('i')), SIZE));
        assert!(app.acts(&press(KeyCode::Char('o')), SIZE));
        app.view.mode = view::Mode::Input(0);
        assert!(!app.acts(&press(KeyCode::Enter), SIZE));
    }

    #[test]
    fn q_quits_at_once_without_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\ntrue\n```\n", tmp.path());
        let q = Event::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert_eq!(app.handle(&q, SIZE), Some(Exit::Quit));
    }

    #[test]
    fn quit_asks_then_stops_the_runs_with_sighup() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\necho ready\nsleep 30\n```\n\n";
        let mut app = app(&block.repeat(2), tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('q'));
        assert_eq!(
            app.view.question.as_deref(),
            Some("1 block running. Stop it and quit?")
        );
        key(&mut app, KeyCode::Char('n'));
        key(&mut app, KeyCode::Down);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 1).contains("ready"));
        key(&mut app, KeyCode::Char('q'));
        let question = "2 blocks running. Stop them and quit?";
        assert_eq!(app.view.question.as_deref(), Some(question));
        key(&mut app, KeyCode::Char('y'));
        assert!(!app.stopped());
        // Keys do nothing while the runs stop.
        key(&mut app, KeyCode::Up);
        assert_eq!(app.view.selected, Some(1));
        read_until(&mut app, SIZE, |app| !running(app));
        assert!(app.stopped());
        for i in 0..2 {
            let status = app.view.status(i);
            assert!(
                matches!(
                    status,
                    Some(view::Status::Ended {
                        status: run::Status::Signal(1),
                        ..
                    })
                ),
                "{status:?}"
            );
        }
    }

    #[test]
    fn a_run_that_ignores_sighup_gets_sigkill_after_the_wait() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(
            "```bash\ntrap '' HUP\necho ready\nsleep 30\n```\n",
            tmp.path(),
        );
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('q'));
        key(&mut app, KeyCode::Char('y'));
        std::thread::sleep(Duration::from_millis(200));
        assert!(running(&app));
        app.stopping = Some(Instant::now());
        assert!(app.stopped());
        read_until(&mut app, SIZE, |app| !running(app));
        let status = app.view.status(0);
        assert!(
            matches!(
                status,
                Some(view::Status::Ended {
                    status: run::Status::Signal(9),
                    ..
                })
            ),
            "{status:?}"
        );
    }

    fn running(app: &App) -> bool {
        app.runs().next().is_some()
    }

    fn read_until(app: &mut App, size: Size, done: impl Fn(&App) -> bool) {
        let (_sender, control) = crossbeam_channel::unbounded();
        // A bug that loses an event fails the test, and does not hang it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(app) {
            let Some(Ok(Incoming::Run(i, event))) = app.next(&control, Some(deadline)) else {
                panic!("no message of a run");
            };
            app.read(i, event);
            app.refresh(size);
        }
    }

    fn output(app: &App, i: usize) -> String {
        markup(app.view.output(i))
    }

    use ratatui::text::Line;
    use view::tests::markup;

    #[test]
    fn enter_runs_the_selected_block_and_shows_its_output() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\necho hi\nexport A=1\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(output(&app, 0), "hi");
        let a = app.session.state.vars.get(OsStr::new("A"));
        assert_eq!(a.map(|a| a.to_str().unwrap()), Some("1"));
        let Some(view::Status::Ended { status, saved, .. }) = app.view.status(0) else {
            panic!("not ended: {:?}", app.view.status(0));
        };
        assert_eq!((*status, *saved), (run::Status::Code(0), true));
    }

    #[test]
    fn a_run_shows_its_exit_code_and_whether_it_saved_the_state() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\nexec bash -c 'kill -INT $$'\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        let Some(view::Status::Ended { status, saved, .. }) = app.view.status(0) else {
            panic!("not ended: {:?}", app.view.status(0));
        };
        assert_eq!((*status, *saved), (run::Status::Signal(2), false));
    }

    #[test]
    fn a_run_that_cannot_start_shows_why_and_can_run_again() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(
            "```bash
true
```
",
            tmp.path(),
        );
        app.session.state.dir = tmp.path().join("gone");
        enter(&mut app, SIZE);
        let reason = format!(
            "cannot start: directory {} no longer exists",
            tmp.path().join("gone").display()
        );
        assert_eq!(app.view.status(0), Some(&view::Status::NotStarted(reason)));
        let notice = format!("session directory reset to {}", tmp.path().display());
        assert_eq!(app.view.notice, Some(notice));
        enter(&mut app, SIZE);
        key(&mut app, KeyCode::Char('y'));
        read_until(&mut app, SIZE, |app| !running(app));
        assert!(matches!(
            app.view.status(0),
            Some(view::Status::Ended {
                status: run::Status::Code(0),
                ..
            })
        ));
    }

    #[test]
    fn a_tick_updates_the_running_blocks_and_blinks_their_glyph() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(
            "```bash
echo ready
read
```
",
            tmp.path(),
        );
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        app.ran.get_mut(&0).unwrap().started -= Duration::from_secs(5);
        app.tick();
        assert!(!app.view.blink);
        let Some(view::Status::Running(took)) = app.view.status(0) else {
            panic!("not running: {:?}", app.view.status(0));
        };
        assert!(*took >= Duration::from_secs(5));
        let ran = &app.ran[&0];
        ran.run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn enter_on_a_running_block_starts_no_second_run() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\necho ready\nread\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        enter(&mut app, SIZE);
        assert!(!app.session.workspace().join("run-2.sh").exists());
        let ran = &app.ran[&0];
        ran.run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_block_that_cannot_run_does_not_start() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(
            "```bash [name:a]\n```\n\n```bash [name:a]\n```\n",
            tmp.path(),
        );
        enter(&mut app, SIZE);
        assert!(app.ran.is_empty());
    }

    #[test]
    fn a_resize_gives_a_running_block_a_pty_of_its_new_size() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\necho ready\nread\nstty size\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        let size = Size::new(100, 30);
        assert_eq!(app.handle(&Event::Resize(100, 30), size), None);
        let ran = &app.ran[&0];
        ran.run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, size, |app| !running(app));
        let (columns, rows) = app.view.pty_size(0, size);
        assert_eq!(
            output(&app, 0).lines().last(),
            Some(&*format!("{rows} {columns}"))
        );
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    const TAP: MouseEventKind = MouseEventKind::Down(MouseButton::Left);

    const TWO_BLOCKS: &str = "```bash [name:a]\necho a\n```\n\n```bash [name:b]\necho b\n```\n";

    #[test]
    fn a_tap_selects_a_block_and_a_second_tap_on_it_soon_after_runs_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        let ms = Duration::from_millis;
        let t = Instant::now();
        app.tap(view::Hit::Block(1), t, SIZE);
        assert_eq!(app.view.selected, Some(1));
        // Too late for a double tap.
        app.tap(view::Hit::Block(1), t + DOUBLE_TAP, SIZE);
        // Taps on two blocks.
        app.tap(view::Hit::Block(0), t + DOUBLE_TAP + ms(100), SIZE);
        app.tap(view::Hit::Block(1), t + DOUBLE_TAP + ms(200), SIZE);
        assert!(!running(&app));
        app.tap(view::Hit::Block(1), t + DOUBLE_TAP + ms(300), SIZE);
        assert!(app.view.running(1) && !app.view.running(0));
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_tap_reaches_the_block_under_it_on_the_screen() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        // Under the top border of the view, row 5 of the screen shows
        // `echo b`.
        assert_eq!(app.handle(&mouse(TAP, 20, 5), SIZE), None);
        assert_eq!(app.view.selected, Some(1));
        std::thread::sleep(TAP_GAP);
        assert_eq!(app.handle(&mouse(TAP, 20, 5), SIZE), None);
        assert!(app.view.running(1));
        read_until(&mut app, SIZE, |app| !running(app));
        // A release and a move do nothing.
        app.view.selected = Some(0);
        app.handle(&mouse(MouseEventKind::Up(MouseButton::Left), 20, 5), SIZE);
        app.handle(&mouse(MouseEventKind::Moved, 20, 5), SIZE);
        assert_eq!(app.view.selected, Some(0));
        // Nor does a tap on a screen too small for the view.
        app.handle(&mouse(TAP, 20, 5), Size::new(39, 24));
        assert_eq!(app.view.selected, Some(0));
    }

    #[test]
    fn without_touch_mode_the_mouse_does_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app(TWO_BLOCKS, tmp.path());
        app.handle(&mouse(TAP, 20, 5), SIZE);
        app.handle(&mouse(TAP, 20, 5), SIZE);
        app.handle(&mouse(MouseEventKind::ScrollDown, 20, 5), SIZE);
        assert!(app.view.selected == Some(0) && !running(&app));
    }

    #[test]
    fn a_tap_on_the_sidebar_selects_its_block_and_shows_it() {
        let tmp = tempfile::tempdir().unwrap();
        let steps = "Step.\n\n".repeat(30);
        let mut app = touch_app(
            &format!("```bash\ntrue\n```\n\n{steps}```bash\ntrue\n```\n"),
            tmp.path(),
        );
        app.tap(view::Hit::Sidebar(1), Instant::now(), SIZE);
        assert!(app.view.selected == Some(1) && app.view.scroll > 0);
        // A second tap does not run it.
        app.tap(view::Hit::Sidebar(1), Instant::now(), SIZE);
        assert!(!running(&app));
    }

    #[test]
    fn taps_act_on_the_screen_as_drawn_and_pause_as_keys_do() {
        let tmp = tempfile::tempdir().unwrap();
        let steps = "Step.\n\n".repeat(30);
        let mut app = touch_app(
            &format!("```bash\ntrue\n```\n\n{steps}```bash\ntrue\n```\n"),
            tmp.path(),
        );
        assert!(app.acts(&mouse(TAP, 20, 5), SIZE));
        assert!(!app.acts(&mouse(MouseEventKind::ScrollDown, 20, 5), SIZE));
        // The wheel pauses too: it moves the selection.
        app.paused_until = Some(Instant::now() + PAUSE);
        app.handle(&mouse(TAP, 20, 1), SIZE);
        app.handle(&mouse(MouseEventKind::ScrollDown, 20, 5), SIZE);
        assert_eq!((app.view.selected, app.view.scroll), (Some(0), 0));
    }

    #[test]
    fn while_a_question_shows_a_tap_answers_no_and_the_wheel_does_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let steps = "Step.\n\n".repeat(30);
        let mut app = touch_app(
            &format!("```bash\ntrue\n```\n\n{steps}```bash\ntrue\n```\n"),
            tmp.path(),
        );
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        enter(&mut app, SIZE);
        app.view.scroll = 1;
        app.handle(&mouse(MouseEventKind::ScrollDown, 20, 5), SIZE);
        app.handle(&mouse(MouseEventKind::ScrollUp, 20, 5), SIZE);
        assert_eq!(app.view.scroll, 1);
        app.view.scroll = 0;
        assert_eq!(app.question, Some(Question::Rerun(0)));
        app.handle(&mouse(TAP, 20, 1), SIZE);
        assert!(app.question.is_none() && !running(&app));
    }

    #[test]
    fn in_input_mode_a_tap_on_a_block_does_nothing_and_the_wheel_keeps_the_selection() {
        let tmp = tempfile::tempdir().unwrap();
        let steps = "Step.\n\n".repeat(30);
        let mut app = touch_app(
            &format!("```bash\nread\n```\n\n{steps}```bash\ntrue\n```\n"),
            tmp.path(),
        );
        enter(&mut app, SIZE);
        key(&mut app, KeyCode::Char('i'));
        let now = Instant::now();
        app.tap(view::Hit::Block(1), now, SIZE);
        app.tap(view::Hit::Block(1), now, SIZE);
        app.handle(&mouse(MouseEventKind::ScrollDown, 20, 5), SIZE);
        app.handle(&mouse(MouseEventKind::ScrollDown, 20, 5), SIZE);
        app.handle(&mouse(MouseEventKind::ScrollUp, 20, 5), SIZE);
        assert_eq!(app.view.scroll, 1);
        assert_eq!(
            (app.view.selected, &app.view.mode),
            (Some(0), &view::Mode::Input(0))
        );
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn in_the_full_screen_view_the_wheel_scrolls_the_output_or_sends_arrows_to_a_full_screen_program()
     {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash
echo ready
IFS= read -rs -t 0.3 k
printf '%q\n' \"$k\"
printf '\\e[?1049h'
IFS= read -rsn6 k
printf '\\e[?1049l'
printf '%q\n' \"$k\"
seq 100
```
";
        let mut app = touch_app(block, tmp.path());
        let wheel = |app: &mut App, kind| app.handle(&mouse(kind, 20, 5), SIZE);
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        // On the main screen, the wheel sends nothing.
        key(&mut app, KeyCode::Char('o'));
        wheel(&mut app, MouseEventKind::ScrollDown);
        read_until(&mut app, SIZE, |app| app.view.alternate(0));
        // Nor while the line editor is open.
        app.button(view::Button::Type, Instant::now(), SIZE);
        wheel(&mut app, MouseEventKind::ScrollDown);
        key(&mut app, KeyCode::Esc);
        wheel(&mut app, MouseEventKind::ScrollDown);
        wheel(&mut app, MouseEventKind::ScrollUp);
        read_until(&mut app, SIZE, |app| !running(app));
        // The view opened on the main screen, so it stays open after the
        // run, on the output.
        until_full_rows(&mut app, |lines| lines.len() > 100);
        let text = markup(&full(&app).rows.lines);
        assert!(text.starts_with("ready\n''\n$'\\E[B\\E[A'\n1\n"), "{text}");
        // Long after the end of the run, as the wheel pauses just after it.
        app.paused_until = None;
        for kind in [MouseEventKind::ScrollUp; 3] {
            wheel(&mut app, kind);
        }
        wheel(&mut app, MouseEventKind::ScrollDown);
        assert_eq!(full(&app).scroll, 2);
    }

    /// An app in touch mode. At 80 by 24, the button bar takes the rows 21
    /// to 23, and the first and the last button reach the edges.
    fn touch_app(markdown: &str, tmp: &Path) -> App {
        let mut app = app(markdown, tmp);
        app.view.touch = true;
        // As if the first frame left long ago.
        app.reshaped = Instant::now().checked_sub(PAUSE);
        app
    }

    /// A tap long after the last change of the bar.
    fn tap_at(app: &mut App, column: u16, row: u16) -> Option<Exit> {
        app.bar_changed = Instant::now().checked_sub(DOUBLE_TAP);
        app.handle(&mouse(TAP, column, row), SIZE)
    }

    #[test]
    fn the_buttons_do_what_their_keys_do() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("```bash [name:a]\nread\n```\n", tmp.path());
        // Run, then Input.
        tap_at(&mut app, 0, 22);
        assert!(running(&app));
        tap_at(&mut app, 25, 22);
        assert_eq!(app.view.mode, view::Mode::Input(0));
        // Back, on the left half of the bar.
        tap_at(&mut app, 0, 22);
        assert_eq!(app.view.mode, view::Mode::Normal);
        // Output, then Back.
        tap_at(&mut app, 45, 22);
        assert!(matches!(app.view.mode, view::Mode::Full(_)));
        tap_at(&mut app, 0, 22);
        assert_eq!(app.view.mode, view::Mode::Normal);
        // Quit asks, and No ends the question.
        tap_at(&mut app, 79, 22);
        assert_eq!(app.question, Some(Question::Quit));
        tap_at(&mut app, 79, 22);
        assert!(app.question.is_none() && running(&app));
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn the_quit_button_asks_even_without_runs_and_yes_quits() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("```bash\ntrue\n```\n", tmp.path());
        assert_eq!(tap_at(&mut app, 79, 22), None);
        assert_eq!(app.view.question.as_deref(), Some("Quit?"));
        app.asked = Instant::now().checked_sub(PAUSE);
        assert_eq!(tap_at(&mut app, 40, 22), Some(Exit::Quit));
    }

    #[test]
    fn under_a_question_no_takes_the_place_of_run_and_yes_waits_a_second() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("```bash\necho ran >> count\n```\n", tmp.path());
        // Run three times in a row: the third tap answers no.
        tap_at(&mut app, 0, 22);
        read_until(&mut app, SIZE, |app| !running(app));
        tap_at(&mut app, 0, 22);
        assert_eq!(app.question, Some(Question::Rerun(0)));
        tap_at(&mut app, 0, 22);
        assert!(app.question.is_none() && !running(&app));
        // Yes, in the middle, does nothing in the first second.
        tap_at(&mut app, 0, 22);
        tap_at(&mut app, 40, 22);
        assert_eq!(app.question, Some(Question::Rerun(0)));
        app.asked = Instant::now().checked_sub(PAUSE);
        tap_at(&mut app, 40, 22);
        assert!(app.question.is_none() && running(&app));
        read_until(&mut app, SIZE, |app| !running(app));
        let count = std::fs::read_to_string(tmp.path().join("count")).unwrap();
        assert_eq!(count, "ran\nran\n");
    }

    /// Waits until the terminal of the run of block 0 hides input.
    fn until_hides_input(app: &App) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !app.ran[&0].run.as_ref().unwrap().hides_input() {
            assert!(Instant::now() < deadline, "no prompt");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Taps Run, Input and Type: the line editor of block 0 opens.
    fn open_line_editor(app: &mut App) {
        tap_at(app, 0, 22);
        tap_at(app, 25, 22);
        tap_at(app, 79, 22);
        assert!(app.view.line.is_some());
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            key(app, KeyCode::Char(c));
        }
    }

    #[test]
    fn the_line_editor_sends_its_line_on_enter_and_drops_it_on_esc() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\nIFS= read -r line\necho \"got $line\"\n```\n";
        let mut app = touch_app(block, tmp.path());
        open_line_editor(&mut app);
        type_text(&mut app, "dropped");
        key(&mut app, KeyCode::Esc);
        assert!(app.view.line.is_none() && app.view.mode == view::Mode::Input(0));
        tap_at(&mut app, 79, 22);
        type_text(&mut app, "ab");
        key(&mut app, KeyCode::Backspace);
        // A key release adds nothing.
        let mut release = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        app.handle(&Event::Key(release), SIZE);
        type_text(&mut app, "u d");
        assert_eq!(app.view.line.as_ref().unwrap().text, "au d");
        app.handle(&ctrl('u'), SIZE);
        type_text(&mut app, "é");
        // A paste of several lines adds nothing, and says why; a paste
        // loses its line breaks at its end. A key with ctrl or alt adds
        // nothing.
        app.handle(&Event::Paste("x\ny".into()), SIZE);
        assert!(app.view.notice.is_some());
        app.handle(&Event::Paste("x\ty".into()), SIZE);
        app.handle(&Event::Paste("xy\r\n".into()), SIZE);
        app.handle(&ctrl('x'), SIZE);
        let alt = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT);
        app.handle(&Event::Key(alt), SIZE);
        assert_eq!(app.view.line.as_ref().unwrap().text, "éxy");
        // Send.
        tap_at(&mut app, 0, 22);
        assert!(app.view.line.is_none());
        read_until(&mut app, SIZE, |app| !running(app));
        // The echo of the terminal, then the line that the program read.
        assert_eq!(output(&app, 0), "éxy\ngot éxy");
    }

    #[test]
    fn the_line_editor_hides_the_line_while_the_echo_is_off_in_raw_mode_too() {
        let tmp = tempfile::tempdir().unwrap();
        // As ssh -t does, in front of a remote password prompt.
        let block = "```bash\nstty raw -echo\necho ready\nhead -c 2 >/dev/null\nstty sane\n```\n";
        let mut app = touch_app(block, tmp.path());
        tap_at(&mut app, 0, 22);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        tap_at(&mut app, 25, 22);
        tap_at(&mut app, 79, 22);
        type_text(&mut app, "pw");
        app.refresh(SIZE);
        assert_eq!(app.view.line.as_ref().map(|line| line.masked), Some(true));
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn the_line_editor_holds_at_most_the_bytes_of_a_line_of_the_kernel() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("```bash\nread\n```\n", tmp.path());
        open_line_editor(&mut app);
        app.handle(&Event::Paste("a".repeat(MAX_LINE - 1)), SIZE);
        // A paste that does not fit adds nothing, and says why.
        app.handle(&Event::Paste("cd".into()), SIZE);
        assert!(app.view.notice.is_some());
        // A character of 2 bytes no longer fits, one of 1 byte does.
        type_text(&mut app, "éb");
        let text = &app.view.line.as_ref().unwrap().text;
        assert_eq!((text.len(), text.ends_with("ab")), (MAX_LINE, true));
        key(&mut app, KeyCode::Esc);
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn the_line_editor_closes_when_the_keys_no_longer_go_to_the_program() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("```bash\nread\nread\n```\n", tmp.path());
        // Type opens nothing out of input mode.
        app.button(view::Button::Type, Instant::now(), SIZE);
        assert_eq!(app.view.line, None);
        // ctrl-o leaves input mode.
        open_line_editor(&mut app);
        app.handle(&ctrl('o'), SIZE);
        assert_eq!(
            (&app.view.mode, &app.view.line),
            (&view::Mode::Normal, &None)
        );
        // A key on a screen too small for the view leaves it too.
        tap_at(&mut app, 25, 22);
        tap_at(&mut app, 79, 22);
        app.handle(&press(KeyCode::Char('x')), Size::new(30, 6));
        assert_eq!(
            (&app.view.mode, &app.view.line),
            (&view::Mode::Normal, &None)
        );
        // The end of the run closes it.
        tap_at(&mut app, 25, 22);
        tap_at(&mut app, 79, 22);
        app.ran[&0].run.as_ref().unwrap().write(b"\n\n");
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(app.view.line, None);
    }

    #[test]
    fn the_line_editor_hides_the_line_once_the_program_hides_input() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\nsleep 0.3\nIFS= read -rs pw\necho \"got $pw\"\n```\n";
        let mut app = touch_app(block, tmp.path());
        open_line_editor(&mut app);
        app.refresh(SIZE);
        assert_eq!(app.view.line.as_ref().map(|line| line.masked), Some(false));
        until_hides_input(&app);
        app.refresh(SIZE);
        assert_eq!(app.view.line.as_ref().map(|line| line.masked), Some(true));
        type_text(&mut app, "pw");
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(output(&app, 0), "got pw");
    }

    #[test]
    fn a_turn_of_the_wheel_shares_its_frame_and_a_release_starts_none() {
        let wait = |kind| frame_wait(&mouse(kind, 0, 0), false);
        assert_eq!(wait(MouseEventKind::ScrollDown), Some(FRAME));
        assert_eq!(wait(MouseEventKind::ScrollUp), Some(FRAME));
        assert_eq!(wait(TAP), Some(Duration::ZERO));
        assert_eq!(wait(MouseEventKind::Up(MouseButton::Left)), None);
        assert_eq!(wait(MouseEventKind::Moved), None);
        assert_eq!(
            frame_wait(&press(KeyCode::Enter), false),
            Some(Duration::ZERO)
        );
        // While the mouse is lent, Termux sends a swipe as arrows.
        assert_eq!(frame_wait(&press(KeyCode::Up), true), Some(FRAME));
        assert_eq!(frame_wait(&press(KeyCode::Up), false), Some(Duration::ZERO));
        // A swipe sends no shift.
        let shift = Event::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT));
        assert_eq!(frame_wait(&shift, true), Some(Duration::ZERO));
    }

    #[test]
    fn the_line_editor_stays_open_when_a_full_screen_program_goes_back_to_input_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\nprintf '\\e[?1049h'\nsleep 0.3\nprintf '\\e[?1049l'\nIFS= read -r x\necho \"got $x\"\n```\n";
        let mut app = touch_app(block, tmp.path());
        tap_at(&mut app, 0, 22);
        read_until(&mut app, SIZE, |app| app.view.alternate(0));
        key(&mut app, KeyCode::Char('i'));
        assert!(matches!(app.view.mode, view::Mode::Full(_)));
        app.button(view::Button::Type, Instant::now(), SIZE);
        type_text(&mut app, "ab");
        until_mode(&mut app, Some(view::Mode::Input(0)));
        assert_eq!(app.view.line.as_ref().map(|line| &*line.text), Some("ab"));
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        assert!(output(&app, 0).ends_with("got ab"));
    }

    #[test]
    fn the_line_editor_drops_a_hidden_line_when_its_prompt_times_out() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\nIFS= read -rs -t 0.5 pw\necho timeout\nIFS= read -r next\necho \"next=$next\"\n```\n";
        let mut app = touch_app(block, tmp.path());
        tap_at(&mut app, 0, 22);
        until_hides_input(&app);
        tap_at(&mut app, 25, 22);
        tap_at(&mut app, 79, 22);
        type_text(&mut app, "secret");
        app.refresh(SIZE);
        assert_eq!(app.view.line.as_ref().map(|line| line.masked), Some(true));
        // The prompt times out: the line was for it.
        read_until(&mut app, SIZE, |app| output(app, 0).contains("timeout"));
        assert_eq!(
            app.view.line,
            Some(view::LineEdit {
                dropped: true,
                ..view::LineEdit::default()
            })
        );
        assert!(app.view.notice.is_some());
        // The keys and the taps pause, as when stepbook stops sending the
        // keys on its own: a Send meant for the password would send an
        // empty line to the next program.
        key(&mut app, KeyCode::Enter);
        assert!(app.paused_until.is_some());
        app.paused_until = None;
        // Then the editor takes nothing until Cancel: the rest of the
        // password would make a hidden line for the next program.
        type_text(&mut app, "x");
        key(&mut app, KeyCode::Enter);
        assert_eq!(
            app.view.line,
            Some(view::LineEdit {
                dropped: true,
                ..view::LineEdit::default()
            })
        );
        key(&mut app, KeyCode::Esc);
        app.button(view::Button::Type, Instant::now(), SIZE);
        type_text(&mut app, "x");
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        assert!(output(&app, 0).ends_with("next=x"), "{}", output(&app, 0));
    }

    #[test]
    fn enter_drops_a_hidden_line_if_the_echo_is_back_on_before_the_next_frame() {
        let tmp = tempfile::tempdir().unwrap();
        let block =
            "```bash\nIFS= read -rs -t 0.5 pw\nIFS= read -r next\necho \"next=$next\"\n```\n";
        let mut app = touch_app(block, tmp.path());
        tap_at(&mut app, 0, 22);
        until_hides_input(&app);
        tap_at(&mut app, 25, 22);
        tap_at(&mut app, 79, 22);
        type_text(&mut app, "secret");
        app.refresh(SIZE);
        // The prompt times out, with no output: no frame comes.
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.ran[&0].run.as_ref().unwrap().echo_off() {
            assert!(Instant::now() < deadline, "no timeout");
            std::thread::sleep(Duration::from_millis(10));
        }
        key(&mut app, KeyCode::Enter);
        assert_eq!(
            app.view.line,
            Some(view::LineEdit {
                dropped: true,
                ..view::LineEdit::default()
            })
        );
        app.ran[&0].run.as_ref().unwrap().write(b"x\n");
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(output(&app, 0), "x\nnext=x");
    }

    #[test]
    fn taps_do_nothing_for_a_second_after_a_resize() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        // The keyboard of a phone shows, and the targets move.
        app.handle(&Event::Resize(80, 24), SIZE);
        // A tap on Run says nothing: the selection did not change.
        tap_at(&mut app, 0, 22);
        assert!(!running(&app) && app.view.notice.is_none());
        tap_at(&mut app, 20, 5);
        assert_eq!(app.view.selected, Some(0));
        assert_eq!(app.view.notice.as_deref(), Some(MOVED));
        // So does a tap on the sidebar, which selects a block too.
        app.view.notice = None;
        app.tap(view::Hit::Sidebar(1), Instant::now(), SIZE);
        assert_eq!(app.view.notice.as_deref(), Some(MOVED));
        // A tap on the sidebar that selects a block ends the notification.
        app.reshaped = Instant::now().checked_sub(PAUSE);
        app.tap(view::Hit::Sidebar(1), Instant::now(), SIZE);
        assert_eq!(app.view.notice, None);
        app.reshaped = Instant::now().checked_sub(PAUSE);
        tap_at(&mut app, 20, 5);
        assert_eq!(app.view.selected, Some(1));
    }

    #[test]
    fn a_tap_on_the_bar_does_nothing_just_after_a_tap_that_changed_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        let bar = view::Hit::Button;
        let t = Instant::now();
        // Quit asks; a double tap on the No in the place of Run must not
        // run the selected block.
        app.tap(bar(view::Button::Quit), t, SIZE);
        app.shown(t);
        let t = t + PAUSE;
        app.tap(bar(view::Button::No), t, SIZE);
        app.shown(t);
        app.tap(bar(view::Button::Run), t + Duration::from_millis(150), SIZE);
        assert!(!running(&app));
        app.tap(bar(view::Button::Run), t + DOUBLE_TAP, SIZE);
        assert!(running(&app));
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn the_line_editor_drops_a_hidden_line_on_output_in_raw_mode() {
        let tmp = tempfile::tempdir().unwrap();
        // As behind ssh -t: the terminal stays raw, and only output tells
        // that a remote prompt ended.
        let block = "```bash\nstty raw -echo\necho ready\nsleep 0.5\necho later\nhead -c 2 >/dev/null\nstty sane\n```\n";
        let mut app = touch_app(block, tmp.path());
        tap_at(&mut app, 0, 22);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        tap_at(&mut app, 25, 22);
        tap_at(&mut app, 79, 22);
        // The frame after the tap on Type sets the mask.
        app.refresh(SIZE);
        type_text(&mut app, "pw");
        read_until(&mut app, SIZE, |app| output(app, 0).contains("later"));
        assert_eq!(
            app.view.line,
            Some(view::LineEdit {
                text: String::new(),
                masked: true,
                dropped: true,
            })
        );
        assert!(app.view.notice.is_some() && app.paused_until.is_some());
        app.paused_until = None;
        key(&mut app, KeyCode::Esc);
        app.button(view::Button::Type, Instant::now(), SIZE);
        app.refresh(SIZE);
        type_text(&mut app, "ab");
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn taps_take_the_time_they_arrived_not_the_time_stepbook_handled_them() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        // Two taps that arrived at once, handled apart, as after a draw
        // that a slow link held.
        let at = Instant::now();
        app.handle_at(&mouse(TAP, 20, 5), at, SIZE);
        std::thread::sleep(TAP_GAP * 2);
        app.handle_at(&mouse(TAP, 20, 5), at, SIZE);
        assert!(app.view.selected == Some(1) && !running(&app));
    }

    #[test]
    fn the_line_editor_drops_a_hidden_line_on_output_of_its_program() {
        let tmp = tempfile::tempdir().unwrap();
        // The first prompt times out, and the second hides input at once:
        // the echo comes back on between two frames.
        let block = "```bash\nIFS= read -rs -t 0.5 -p 'pw1: ' a\necho\necho timeout\nIFS= read -rs -p 'pw2: ' b\necho\necho \"b=$b\"\n```\n";
        let mut app = touch_app(block, tmp.path());
        tap_at(&mut app, 0, 22);
        until_hides_input(&app);
        tap_at(&mut app, 25, 22);
        tap_at(&mut app, 79, 22);
        type_text(&mut app, "secret");
        app.refresh(SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("pw2:"));
        assert_eq!(app.view.line.as_ref().map(|line| &*line.text), Some(""));
        // The prompt can come in two reads: the frame that shows it reads
        // them all, before the user types.
        read_until(&mut app, SIZE, |app| {
            app.run_of(0).is_some_and(|run| run.events.is_empty())
        });
        app.paused_until = None;
        key(&mut app, KeyCode::Esc);
        app.button(view::Button::Type, Instant::now(), SIZE);
        type_text(&mut app, "x");
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        assert!(output(&app, 0).ends_with("b=x"), "{}", output(&app, 0));
    }

    #[test]
    fn enter_drops_a_hidden_line_while_output_of_its_program_waits() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\n(sleep 0.3; echo later) &\nIFS= read -rs pw\necho \"got $pw\"\n```\n";
        let mut app = touch_app(block, tmp.path());
        tap_at(&mut app, 0, 22);
        until_hides_input(&app);
        tap_at(&mut app, 25, 22);
        tap_at(&mut app, 79, 22);
        type_text(&mut app, "secret");
        app.refresh(SIZE);
        // The output waits in the channel of the run, not read yet.
        std::thread::sleep(Duration::from_millis(600));
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.view.line.as_ref().map(|line| &*line.text), Some(""));
        app.ran[&0].run.as_ref().unwrap().write(b"x\n");
        read_until(&mut app, SIZE, |app| !running(app));
        assert!(output(&app, 0).ends_with("got x"), "{}", output(&app, 0));
    }

    #[test]
    fn keys_that_came_during_a_pause_do_nothing_after_its_end() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        let start = Instant::now() - Duration::from_millis(1200);
        app.paused_until = Some(start + PAUSE);
        // The loop ends the notifications before it takes the next event,
        // which a held frame kept in the channel.
        app.expire();
        app.handle_at(
            &press(KeyCode::Down),
            start + Duration::from_millis(300),
            SIZE,
        );
        assert_eq!(app.view.selected, Some(0));
        app.handle_at(&press(KeyCode::Down), Instant::now(), SIZE);
        assert_eq!(app.view.selected, Some(1));
    }

    #[test]
    fn an_i_that_came_just_after_the_end_of_a_run_pauses_the_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app("```bash\ntrue\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        let ended = Instant::now() - Duration::from_secs(2);
        app.ran.get_mut(&0).unwrap().ended = Some(ended);
        // A second after the end, it is no longer just after.
        app.handle_at(&press(KeyCode::Char('i')), ended + PAUSE, SIZE);
        assert!(app.paused_until.is_none());
        app.handle_at(
            &press(KeyCode::Char('i')),
            ended + Duration::from_millis(300),
            SIZE,
        );
        assert!(app.paused_until.is_some());
    }

    #[test]
    fn a_guard_starts_when_a_frame_shows_what_it_guards() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("```bash\ntrue\n```\n", tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| !running(app));
        let yes = view::Hit::Button(view::Button::Yes);
        let t = Instant::now();
        app.tap(view::Hit::Button(view::Button::Run), t, SIZE);
        // A slow link holds the frame of the question for 1.5 s: the user
        // still sees the bar before it.
        let shown = t + Duration::from_millis(1500);
        app.tap(yes, shown - Duration::from_millis(100), SIZE);
        assert_eq!(app.question, Some(Question::Rerun(0)));
        app.shown(shown);
        app.tap(yes, shown + Duration::from_millis(500), SIZE);
        assert_eq!(app.question, Some(Question::Rerun(0)));
        app.tap(yes, shown + PAUSE, SIZE);
        assert!(app.question.is_none() && running(&app));
        read_until(&mut app, SIZE, |app| !running(app));
        // So does a pause.
        app.pause(0);
        let shown = Instant::now() + Duration::from_secs(2);
        app.shown(shown);
        app.handle_at(
            &press(KeyCode::Enter),
            shown + Duration::from_millis(500),
            SIZE,
        );
        assert!(app.question.is_none());
    }

    #[test]
    fn a_tap_on_a_row_that_a_frame_just_moved_does_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        let t = Instant::now();
        app.drawn(SIZE);
        app.shown(t - PAUSE);
        // The output of block a grows: on row 5, `echo b` gives way to
        // that output, under a finger aimed at b.
        let rows = term::Rows {
            lines: vec![Line::raw("1"), Line::raw("2"), Line::raw("3")],
            ..term::Rows::default()
        };
        app.view.set_output(0, rows, SIZE);
        app.drawn(SIZE);
        app.shown(t);
        let ms = Duration::from_millis;
        app.handle_at(&mouse(TAP, 20, 5), t + ms(100), SIZE);
        app.handle_at(&mouse(TAP, 20, 5), t + ms(250), SIZE);
        assert!(!running(&app));
        // The footer says why the tap did nothing: Run would act on the
        // block selected before.
        assert_eq!(app.view.notice.as_deref(), Some("screen moved: tap again"));
        // Row 2 still shows block a.
        app.view.selected = Some(1);
        app.handle_at(&mouse(TAP, 20, 2), t + ms(300), SIZE);
        assert_eq!(app.view.selected, Some(0));
        // A second later, row 5 takes taps again.
        app.handle_at(&mouse(TAP, 20, 5), t + PAUSE, SIZE);
        assert_eq!(app.view.selected, Some(0));
        app.view.selected = Some(1);
        app.handle_at(&mouse(TAP, 20, 5), t + PAUSE + ms(100), SIZE);
        assert_eq!(app.view.selected, Some(0));
    }

    #[test]
    fn the_tap_after_a_burst_on_any_block_is_no_second_tap() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        let ms = Duration::from_millis;
        let t = Instant::now();
        // Three taps at once, then one more.
        app.tap(view::Hit::Block(1), t, SIZE);
        app.tap(view::Hit::Block(1), t + ms(5), SIZE);
        app.tap(view::Hit::Block(1), t + ms(10), SIZE);
        app.tap(view::Hit::Block(1), t + ms(200), SIZE);
        // Two taps on two blocks at once, then one more.
        let t = t + Duration::from_secs(1);
        app.tap(view::Hit::Block(0), t, SIZE);
        app.tap(view::Hit::Block(1), t + ms(10), SIZE);
        app.tap(view::Hit::Block(1), t + ms(110), SIZE);
        assert!(!running(&app));
    }

    #[test]
    fn taps_do_nothing_for_a_second_after_a_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("", tmp.path());
        let text = fence("a", "true") + &fence("b", "touch b");
        std::fs::write(app.session.file(), &text).unwrap();
        app.reload(SIZE);
        let t = Instant::now();
        app.drawn(SIZE);
        app.shown(t - PAUSE);
        // A block comes before b, at the place of b, with the index of b.
        let text = fence("a", "true") + &fence("n", "touch n") + &fence("b", "touch b");
        std::fs::write(app.session.file(), &text).unwrap();
        app.reload(SIZE);
        app.drawn(SIZE);
        app.shown(t);
        let ms = Duration::from_millis;
        app.handle_at(&mouse(TAP, 20, 5), t + ms(100), SIZE);
        app.handle_at(&mouse(TAP, 20, 5), t + ms(250), SIZE);
        assert!(!running(&app));
        // A second later, taps act again.
        app.handle_at(&mouse(TAP, 20, 5), t + PAUSE, SIZE);
        assert_eq!(app.view.selected, Some(1));
    }

    #[test]
    fn a_tap_that_a_pause_drops_still_counts_for_the_next_tap() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        let ms = Duration::from_millis;
        let t = Instant::now();
        app.paused_until = Some(t + ms(5));
        app.handle_at(&mouse(TAP, 20, 5), t, SIZE);
        app.handle_at(&mouse(TAP, 20, 5), t + ms(10), SIZE);
        app.handle_at(&mouse(TAP, 20, 5), t + ms(150), SIZE);
        assert!(!running(&app));
    }

    #[test]
    fn taps_do_nothing_for_a_second_after_the_first_frame() {
        let tmp = tempfile::tempdir().unwrap();
        // The guards as App::new sets them.
        let mut app = app(TWO_BLOCKS, tmp.path());
        app.view.touch = true;
        let t = Instant::now();
        app.drawn(SIZE);
        app.shown(t);
        app.tap(
            view::Hit::Button(view::Button::Run),
            t + Duration::from_millis(100),
            SIZE,
        );
        assert!(!running(&app));
    }

    /// An app in touch mode whose first frame left `t` - 1 s: every row
    /// of the screen is as the user saw it.
    fn seen_app(markdown: &str, tmp: &Path, t: Instant) -> App {
        let mut app = touch_app(markdown, tmp);
        (app.reshaped, app.bar_changed) = (None, None);
        app.drawn(SIZE);
        app.shown(t - PAUSE);
        app
    }

    #[test]
    fn screen_moved_shows_only_where_the_tap_would_have_acted_and_ends_with_the_next_tap() {
        let tmp = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let mut app = seen_app(TWO_BLOCKS, tmp.path(), t);
        let ms = Duration::from_millis;
        let moved = |app: &mut App, at| {
            app.rows[5].1 = Some(at);
            app.handle_at(&mouse(TAP, 20, 5), at + ms(100), SIZE);
            app.view.notice.clone()
        };
        // In input mode, a tap on a block does nothing anyway.
        app.view.mode = view::Mode::Input(0);
        assert_eq!(moved(&mut app, t), None);
        app.view.mode = view::Mode::Normal;
        // It leaves another notification, such as the summary of a reload.
        app.notify("reloaded: 1 changed".into());
        assert_eq!(moved(&mut app, t).as_deref(), Some("reloaded: 1 changed"));
        app.view.notice = None;
        assert_eq!(moved(&mut app, t).as_deref(), Some(MOVED));
        // The tap that the guard takes ends it: the footer shows the
        // selected block again.
        app.handle_at(&mouse(TAP, 20, 5), t + PAUSE, SIZE);
        assert_eq!(
            (app.view.selected, app.view.notice.as_deref()),
            (Some(1), None)
        );
    }

    #[test]
    fn a_tap_on_run_that_only_scrolls_guards_the_bar_as_a_change_of_the_bar_does() {
        let tmp = tempfile::tempdir().unwrap();
        let steps = "Step.\n\n".repeat(30);
        let t = Instant::now();
        let mut app = seen_app(&format!("{steps}```bash\ntrue\n```\n"), tmp.path(), t);
        let run = view::Hit::Button(view::Button::Run);
        let ms = Duration::from_millis;
        app.tap(run, t, SIZE);
        assert!(!running(&app) && app.view.scroll > 0);
        app.shown(t);
        app.tap(run, t + ms(150), SIZE);
        assert!(!running(&app));
        app.tap(run, t + ms(500), SIZE);
        assert!(running(&app));
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_turn_of_the_wheel_that_moves_the_selection_guards_the_bar() {
        let tmp = tempfile::tempdir().unwrap();
        let steps = "Step.\n\n".repeat(30);
        let t = Instant::now();
        let text = format!("```bash\ntrue\n```\n\n{steps}```bash\ntrue\n```\n");
        let mut app = seen_app(&text, tmp.path(), t);
        for _ in 0..100 {
            app.handle_at(&mouse(MouseEventKind::ScrollDown, 20, 5), t, SIZE);
        }
        assert_eq!(app.view.selected, Some(1));
        app.shown(t);
        app.tap(
            view::Hit::Button(view::Button::Run),
            t + Duration::from_millis(50),
            SIZE,
        );
        assert!(!running(&app));
    }

    #[test]
    fn the_full_screen_view_moves_no_row_of_the_document() {
        let tmp = tempfile::tempdir().unwrap();
        let t = Instant::now();
        let mut app = seen_app(TWO_BLOCKS, tmp.path(), t);
        // Output, then Back: the document shows as before.
        app.view.mode = view::Mode::Full(view::Full {
            block: 0,
            rows: term::Rows::default(),
            scroll: 0,
            back: None,
        });
        app.drawn(SIZE);
        app.shown(t);
        app.view.mode = view::Mode::Normal;
        app.drawn(SIZE);
        app.shown(t + Duration::from_millis(100));
        app.handle_at(&mouse(TAP, 20, 5), t + Duration::from_millis(300), SIZE);
        assert_eq!(
            (app.view.selected, app.view.notice.as_deref()),
            (Some(1), None)
        );
    }

    #[test]
    fn a_tap_50_ms_after_another_is_a_second_tap() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app(TWO_BLOCKS, tmp.path());
        let t = Instant::now();
        app.tap(view::Hit::Block(1), t, SIZE);
        app.tap(view::Hit::Block(1), t + TAP_GAP, SIZE);
        assert!(running(&app));
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_turn_of_the_wheel_that_keeps_the_selection_leaves_the_bar_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let steps = "Step.\n\n".repeat(30);
        let t = Instant::now();
        let mut app = seen_app(&format!("```bash\ntrue\n```\n\n{steps}"), tmp.path(), t);
        app.handle_at(&mouse(MouseEventKind::ScrollDown, 20, 5), t, SIZE);
        app.handle_at(&mouse(MouseEventKind::ScrollUp, 20, 5), t, SIZE);
        assert_eq!((app.view.selected, app.view.scroll), (Some(0), 0));
        app.shown(t);
        app.tap(
            view::Hit::Button(view::Button::Run),
            t + Duration::from_millis(50),
            SIZE,
        );
        assert!(running(&app));
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_paste_that_would_pass_the_bytes_of_a_line_adds_nothing_even_to_a_short_line() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("```bash\nread\n```\n", tmp.path());
        open_line_editor(&mut app);
        type_text(&mut app, "a");
        app.handle(&Event::Paste("b".repeat(MAX_LINE)), SIZE);
        assert_eq!(app.view.line.as_ref().map(|line| &*line.text), Some("a"));
        key(&mut app, KeyCode::Esc);
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
    }

    #[test]
    fn a_key_release_reaches_no_program() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\necho ready\nIFS= read -rsn1 k\nprintf '%q\\n' \"$k\"\n```\n";
        let mut app = app(block, tmp.path());
        enter(&mut app, SIZE);
        read_until(&mut app, SIZE, |app| output(app, 0).contains("ready"));
        key(&mut app, KeyCode::Char('i'));
        let mut release = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        app.handle(&Event::Key(release), SIZE);
        key(&mut app, KeyCode::Char('y'));
        read_until(&mut app, SIZE, |app| !running(app));
        assert_eq!(output(&app, 0), "ready\ny");
    }

    /// The keyboard of the phone shows or hides: Termux gives the terminal
    /// `rows`. The view keeps SIZE, so that the bar stays in place.
    fn keyboard(app: &mut App, rows: u16) {
        app.handle(&Event::Resize(SIZE.width, rows), SIZE);
        app.reshaped = Instant::now().checked_sub(PAUSE);
    }

    #[test]
    fn a_tap_that_sends_the_keys_to_a_program_lends_the_mouse_until_the_keyboard_shows() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("```bash\nread\n```\n\n```bash\ntrue\n```\n", tmp.path());
        tap_at(&mut app, 0, 22);
        assert!(running(&app) && !app.mouse_lent);
        // Input: the next tap goes to the terminal, which opens its keyboard.
        tap_at(&mut app, 25, 22);
        assert!(app.mouse_lent);
        // The notification lasts while the bar takes no tap.
        assert_eq!(app.view.notice.as_deref(), Some(KEYBOARD));
        assert_eq!(app.notice_until, None);
        app.refresh(SIZE);
        assert!(app.mouse_lent);
        // The keyboard shows, and the terminal gets smaller.
        keyboard(&mut app, 14);
        assert!(!app.mouse_lent && app.view.notice.is_none());
        // It hides. Type lends the mouse too, and a paste takes it back.
        keyboard(&mut app, 24);
        tap_at(&mut app, 79, 22);
        assert!(app.mouse_lent && app.view.line.is_some());
        app.handle(&Event::Paste("a".into()), SIZE);
        assert!(!app.mouse_lent);
        // Cancel and leave. Output on the running block lends it too.
        tap_at(&mut app, 79, 22);
        app.handle(&ctrl('o'), SIZE);
        tap_at(&mut app, 45, 22);
        assert!(matches!(app.view.mode, view::Mode::Full(_)) && app.mouse_lent);
        // The mouse comes back when the keys no longer go to the program:
        // here, the run ends.
        app.ran[&0].run.as_ref().unwrap().write(b"\n");
        read_until(&mut app, SIZE, |app| !running(app));
        app.refresh(SIZE);
        assert!(!app.mouse_lent);
        // Output on a block that does not run sends no key to a program.
        app.paused_until = None;
        app.handle(&ctrl('o'), SIZE);
        tap_at(&mut app, 45, 22);
        assert!(matches!(app.view.mode, view::Mode::Full(_)) && !app.mouse_lent);
    }

    #[test]
    fn the_mouse_stays_with_stepbook_while_the_keyboard_is_up() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = touch_app("```bash\nread\n```\n", tmp.path());
        tap_at(&mut app, 0, 22);
        // The keyboard shows: a tap on the screen would not open it.
        keyboard(&mut app, 14);
        tap_at(&mut app, 25, 22);
        assert!(matches!(app.view.mode, view::Mode::Input(_)) && !app.mouse_lent);
        // It hides, so Type lends the mouse.
        keyboard(&mut app, 24);
        tap_at(&mut app, 79, 22);
        assert!(app.mouse_lent);
        // A key comes from the keyboard, which is up: after Cancel, Type
        // keeps the mouse.
        key(&mut app, KeyCode::Char('a'));
        tap_at(&mut app, 79, 22);
        tap_at(&mut app, 79, 22);
        assert!(app.view.line.is_some() && !app.mouse_lent);
        // The phone turns: the keyboard is unknown, and Type lends.
        tap_at(&mut app, 79, 22);
        app.handle(&Event::Resize(40, 24), SIZE);
        app.reshaped = Instant::now().checked_sub(PAUSE);
        tap_at(&mut app, 79, 22);
        assert!(app.view.line.is_some() && app.mouse_lent);
    }

    #[test]
    fn a_swipe_while_the_mouse_is_lent_sends_no_arrow_to_the_program() {
        let tmp = tempfile::tempdir().unwrap();
        let block = "```bash\nIFS= read -r line\nprintf 'got:%q\\n' \"$line\"\n```\n";
        let mut app = touch_app(block, tmp.path());
        tap_at(&mut app, 0, 22);
        tap_at(&mut app, 25, 22);
        assert!(app.mouse_lent);
        // Termux sends a swipe as arrows: they scroll, and the keyboard
        // is still down.
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Down);
        assert!(app.mouse_lent);
        for c in "john".chars() {
            key(&mut app, KeyCode::Char(c));
        }
        key(&mut app, KeyCode::Enter);
        read_until(&mut app, SIZE, |app| !running(app));
        assert!(output(&app, 0).ends_with("got:john"), "{}", output(&app, 0));
    }
}
