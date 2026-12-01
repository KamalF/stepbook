# Changelog

<!-- One line per item: the release notes on GitHub keep each line break. -->

## 0.4.0 - 2026-12-01

### Added

- `--shared-log` gives the log mode 0640, not 0600, so that the users of its group can read it: for example, an agent that wrote the runbook and follows the runs.

## 0.3.0 - 2026-12-01

### Added

- Touch mode, for a phone, with `--touch`: a tap selects a block, a double tap runs it, and a swipe scrolls. stepbook then takes the mouse.
- In touch mode, a bar of buttons under the footer: Run, Input, Output and Quit in the document view, Back and Type in input mode, Yes and No under a question.
- In touch mode, a line editor in the footer, which sends a whole line to the program at once. While the echo is off, the line shows as `*`.
- In touch mode, a tap on Input, on Output while the block runs, or on Type gives the mouse to the terminal, so that the next tap opens the keyboard of the phone. stepbook takes it back as the keyboard shows, and keeps it while the keyboard is up.

### Fixed

- Without `--touch`, stepbook turns off at its start the mouse reports that an earlier program left on, so that the selection of the terminal works again.
- A key that comes while the keys do nothing, such as just after the end of a run in input mode, still does nothing when a frame held on a slow link makes stepbook take it later.

## 0.2.0 - 2026-11-19

### Added

- A block that waits at a password prompt, such as that of sudo, ssh or `read -s`, shows `waits for input, press i`. stepbook reads it from the terminal of the block: the echo is off, and the terminal is not in raw mode.
- When a block starts to wait, stepbook rings the bell of the terminal once. In a pane of herdr, which keeps the bell to itself, stepbook also asks herdr for a toast.

## 0.1.1 - 2026-11-18

### Fixed

- When stepbook ended, it could send SIGHUP and SIGKILL to a session that had just taken the pid of the wrapper of an ended run, in a window of a few microseconds. stepbook now forgets the run before it frees the pid.

### Changed

- signal-hook 0.4.6.
- The README opens with a demo, and compares stepbook with similar tools.

## 0.1.0 - 2026-11-13

The first release.

### Added

- A terminal UI that shows a Markdown runbook and runs its `bash` and `sh` blocks one by one, as you start them, with the output of each block under its code. Each run has a terminal of its own, and several blocks can run at the same time.
- Exported variables and the working directory carry over from one block to the next.
- Input mode (`i`) sends the keys to a running program, such as a password prompt. The full-screen view (`o`) shows the terminal of a block at full size, for programs such as `less`.
- When the file changes on disk, stepbook reloads it. A block keeps its output if its name stays the same, or, for an unnamed block, if its code did not change. A named block whose code changed after its run shows `changed since run`.
- A log with one section per run, between `=== START <name>` and `=== END <name> rc=<N>` lines, which a script can follow.
- The runbooks of upmd open unchanged: stepbook reads their `[name:…]` attributes. A block that starts with an `exec > >(tee -a …)` logging header writes no second section to the log.
- A control character of the file or of the output never reaches the terminal raw. stepbook shows a control character of the file as vim does, such as `^[` for ESC.

### Release

- Static binaries for x86_64 and aarch64 Linux, built with musl, and stripped of their symbols.
- The archive of each system has an attestation of its build, which `gh attestation verify` checks. It carries the licence texts of the Rust crates in `THIRD-PARTY-LICENSES-RUST.txt`.
