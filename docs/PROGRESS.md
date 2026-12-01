# stepbook progress

Where the build stands against the build order in `docs/SPEC.md`, section 16.

## How we work

Claude works on its own. It writes the code, the tests and the commit messages, and commits. Kamal makes the design and product choices, and approves each new dependency. Claude makes the obvious choices itself and records them in the spec or here.

- One branch per milestone, cut from `main` after the merge of the one before.
- Small commits, with conventional prefixes: `feat:`, `fix:`, `docs:`, `refactor:`, `tests:`, `chore:`.
- Each commit passes `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and the tests. The spec and this file change in the same commit as the code that they describe.
- A milestone ends with `cargo mutants`, then the review loop, until a round finds nothing to fix, then `cargo mutants` again if the code changed. `/tmp` is a small tmpfs, so mutants runs with `TMPDIR=~/.cache/stepbook-mutants mise exec -- cargo mutants -j 6`, and each reviewer works in its own directory under `~/.cache/stepbook-review/`. Claude checks the TUI in tmux. Kamal's manual checklist keeps only what tmux cannot show: copy and paste in herdr and Ghostty, and the look in his terminal. Then Claude merges into `main`, and Kamal pushes.
- `docs/runbook.md`, excluded from git, logs each command that changes the setup, such as `cargo add` or `mise use`.

## Milestones

| # | Milestone | Status |
|---|---|---|
| 1 | Document view | Done, merged into `main` on 2026-11-10 |
| 2 | Running blocks | Done, merged into `main` on 2026-11-11 |
| 3 | Input and full-screen view | Done, merged into `main` on 2026-11-11 |
| 4 | Log and reload | Done, merged into `main` on 2026-11-12 |
| 5 | Migration | Done, merged into `main` and released as 0.1.0 on 2026-11-13 |

Kamal signed off the build order and the new dependencies on 2026-11-09.

## Milestone 1: document view

The plan, one commit per line:

1. `chore`: the crate, `mise.toml` with the `fmt`, `lint` and `test` tasks, `.gitignore` and the MIT licence.
2. `chore`: CI on GitHub Actions.
3. `docs`: the Tooling and Testing rules sections of the spec.
4. `feat`: the arguments and the startup errors (4).
5. `feat`: the terminal setup and restore, with the panic hook. `q` and `ctrl-c` quit.
6. `feat`: the blocks, their attributes and the frontmatter (5.1, 5.2).
7. `feat`: paragraphs, headings and inline styles, with word wrap (5.3). The document view fills the frame, so that each later commit shows its elements.
8. `feat`: lists, task lists and blockquotes, with the cap at 10 levels (5.3).
9. `feat`: tables (5.3).
10. `feat`: code blocks and blocks, with bash highlighting (5.3).
11. `feat`: thematic breaks, raw HTML, images and the frontmatter (5.3).
12. `feat`: control characters (6.5).
13. `feat`: the layout: sidebar, document view and footer (6.1).
14. `feat`: the keys that move and quit (7.1).
15. `tests`: each runbook in `~/dev/claude/runbooks/` opens with no panic.

The 15 commits are done. Kamal decided two extensions of 6.5 on 2026-11-09: bidi controls are escaped everywhere, and invisible characters in code.

The test of commit 15 is ignored, because CI has no runbooks: `cargo test --release -- --ignored` runs it on `~/dev/claude/runbooks/`, or on `$STEPBOOK_RUNBOOKS`. It opens each runbook at 40 by 8, the smallest screen, at 79 by 24 and at 120 by 40. On 2026-11-09, the 62 runbooks opened in 2.9 s.

### After the 15 commits

- `cargo mutants`: the first run caught 344 of 382 mutants, with 2 timeouts. The misses got tests, or an exclusion with its reason in `.cargo/mutants.toml`. The second run missed 4, which got the same treatment.
- `/simplify`, with 4 cleanup agents: 8 commits. It found a panic (a table cell of emoji with a variation selector) and fixed the measure of text: ratatui measures graphemes, not characters.
- Review loop, with a code reviewer and a security reviewer each round:
  - Round 1: 2 blockers and 7 should-fix, all fixed, among them code hidden by graphemes across spans, prefixes wider than the view, and the quadratic bash highlighting.
  - Round 2: 2 should-fix, fixed: a CR before an LF in plain code, and a combining mark after a token.
  - Round 3: 1 blocker and 3 should-fix, fixed: very wide graphemes in code, the warning for escaped graphemes, padded tables, and the tests of the code escapes.
  - Round 4: 1 blocker and 5 should-fix, fixed: CR line ends past the table bound, the warning after a tab, deep quotes that make the parse quadratic, the highlight budget, and the squares of long lines. Kamal chose to escape spaces other than U+0020 in code, and a minimum terminal size of 40 by 8.
  - Round 5: 1 blocker and 2 should-fix, fixed: a code block is now always followed by a blank line, the nesting limit counts indent, and code escapes the format characters that join the next one.
  - Round 6: the code reviewer found no defect. The security reviewer found 1 blocker and 2 should-fix, fixed: code escapes each grapheme of several code points after its first character, autowrap is off while stepbook runs, and warnings no longer quote free text of the info string.
  - Round 7: 2 should-fix, fixed: Page Down no longer selects an earlier block, and comments in code show in italic, not dimmed, since the highlighting can take running code for a comment.
  - Round 8: 1 blocker and 2 should-fix, fixed: each frame repaints the whole screen, since a row that a terminal drew shifted stayed on later frames; code escapes a first grapheme that would join the gutter's space; and a test checks the nesting limit at its boundary.
  - After round 8, `cargo mutants` ran again over all the fixes: 513 caught, 13 missed, which got tests or exclusions.
  - Round 9: the security reviewer found no defect. The code reviewer found 2 should-fix, fixed: the restore ends the synchronized update of a failed frame, and code escapes the regional indicators.
  - Round 10: the security reviewer found nothing. The code reviewer found 2 should-fix, fixed: a row that goes on from a wrapped line of code starts with a dim `↪ ` (Kamal's choice), and j shows the whole block when it fits.
  - Round 11: 2 should-fix, fixed: the `↪` mark moves into the gutter, where code text cannot fake it (Kamal's choice), and a property test checks it.
  - Round 12: 1 blocker and 3 should-fix, fixed: in code, a tab shows a dim `⇥`, a space that ends a row a dim `␣` (Kamal's choice, like vim's listchars), and wrapped rows of the info line get the `↪` gutter. A nit fix: an empty log path is an error. Then `cargo mutants` ran again: 535 caught, 1 timeout, and 1 equivalent mutant, now excluded.
  - Round 13: the code reviewer found only nits. The security reviewer found 1 should-fix, fixed: property tests now check the `␣` and the `↪` of info rows, which only snapshots checked. Nit fixes: the nesting bound reads `1-` as text, and `main::action` ignores keys on a screen that is too small, under a test.
  - Round 14: 2 should-fix, fixed: the gutter is `▐`, not `▌` (Kamal's choice), and the space after the `│` of a quote has no style, so that a terminal that draws glyphs of ambiguous width wide cannot shift code; code escapes `␣` and `⇥`, which passed for the marks. A nit fix: the code of a block always ends with a line feed.
  - Round 15: the security reviewer found nothing. The code reviewer found 1 should-fix: characters of ambiguous width in code text shift code too. Kamal chose to require a terminal that draws them 1 column wide (spec 11), and the space after a quote's `│` gets its style back. A snapshot now shows the escapes of `␣` and `⇥`.
  - Round 16: the security reviewer found nothing. The code reviewer found 1 should-fix, fixed: code escapes U+1D159, which fonts draw as a blank, as it does U+2800.
  - Round 17: the security reviewer found no defect. The code reviewer found 1 should-fix, fixed: a property test now checks that comments never show dim, which only snapshots checked. Two new snapshots cover the wrap of HTML lines and the escapes of blank glyphs.
  - Round 18: the code reviewer found only nits in the docs, fixed. The security reviewer found 1 should-fix, fixed: U+0000 becomes U+FFFD, as CommonMark says, since bash drops it: `r^@m` would have run as `rm`.
  - Round 19: nothing to fix. The security reviewer found nothing, and the code reviewer 2 nits in comments and docs, fixed. The loop converged.
- `cargo mutants` after the loop: 541 caught, 0 missed, 18 unviable and 1 timeout (`+=` to `*=` in `fitted_prefixes` loops forever, so the tests catch it).
- The check in tmux on 2026-11-10: the largest runbook, the `▐` gutter, `↪` rows, `⇥` and `␣`, the moves, the 39 by 8 message, and `q`, which restores the terminal with exit code 0.

### Kamal's manual checklist

What tmux cannot show, in herdr in Ghostty:

1. `stepbook ~/dev/claude/runbooks/<a runbook>.md`: the headings, the code highlighting, the gutters, the dimmed text and the cyan selection read well in your theme.
2. Select text with the mouse: herdr copies it, because stepbook does not capture the mouse.
3. `j`, `k`, `PageDown`, `End`, `Home`, then `q`: the shell prompt comes back clean.
4. Ambiguous width (spec 11): `printf '→→→→|\n····|\n|||||\n'` shows the three `|` of the right edge in one column, so your terminal draws these characters 1 column wide. `~/dev/claude/runbooks/2026-11-10-stepbook-ambiguous-width.md` shows the same check in stepbook.

Kamal ran the checklist on 2026-11-10: the four checks pass.

### Review notes for the next milestones

Findings that the review loop of milestone 1 rejected or deferred, so that later rounds do not raise them again without a new argument:

- Rejected: tab stops in prose count from the start of the line (spec 6.5). Prose can draw `▐` and the style of the selection: a Markdown viewer shows what the author writes. A table too wide for the view keeps its clipped last column. Code does not escape look-alikes of the marks, such as `⌴`, only `␣` and `⇥`. Code does not escape characters of ambiguous width: spec 11 requires a terminal that draws them narrow.
- Deferred nits, display only: a loose list whose first item has no paragraph gets no blank line after item 1; in prose, a combining mark after a styled span is dropped; in code, a tab after an escaped grapheme, or after a grapheme that syntect splits, stops short of the next multiple of 8; a tab whose padding ends a row of code shows `␣` in its last column.
- Deferred nits, other: `read_runbook` checks the path, then opens it, so a link swapped to a FIFO in between blocks the open, before raw mode; the palette lives in both `doc.rs` and `view.rs`.

## Milestone 2: running blocks

The plan, one commit per line:

1. `feat`: bracketed paste is on, and a paste does nothing in the document view: a line feed in it would run the selected block (7.1). Milestone 3 sends a paste to the program (7.2).
2. `feat`: if `j` or `k` would scroll to show the selected block, `Enter` only does that scroll. So `Enter` never runs code that is off the screen, such as after the startup or a resize (7.1).
3. `refactor`: the event loop reads two channels, and handles control events (keys, paste, resize, the tick, the end of a run) before output. A thread reads the terminal events (13). Adds `crossbeam-channel`.
4. `refactor`: the view caches the layout of the document per width, and gives the selected block its style when it draws. Output then redraws without a new layout of the whole file.
5. `feat`: the workspace and its modes. stepbook deletes it on exit, after a panic, and on SIGTERM or SIGHUP (8.3). Adds `signal-hook`.
6. `feat`: the session state: the start state, the state file split on NUL bytes, the diff and the merge (9).
7. `feat`: a run in its own PTY: the script file, the wrapper, the environment, the check of the session directory, a reader thread per run, and the exit code (8.2, 9.2). The integration tests of 14.3 come with it, except the log tests. Adds `rustix`.
8. `feat`: the terminal of a run: a vt100 screen with 5,000 lines of scrollback, and its last 15 rows as lines, with the escapes of 6.5 and the UTF-8 characters split across two reads (6.3, `term.rs`). Adds `vt100`.
9. `feat`: `Enter` runs the selected block. The output shows under its code, the PTY follows the size of the view, and the view follows the output of the selected block (6.3, 8.1).
10. `feat`: the block states in the sidebar and on the info line, with the run time (6.2).
11. `feat`: the re-run dialog, the messages of `Enter`, and the footer notifications (6.1, 7.4, 8.1).
12. `feat`: quit with active runs: the dialog, SIGHUP, then SIGKILL after 2 seconds (11).

Done when (spec 16): the integration tests of 14.3 pass, except the log tests, and in tmux a block that runs `export` and `cd` changes what the next block sees.

The 12 commits are in, with three more: a fix, since a hangup of the terminal could abort stepbook with a core dump; a chore that ignores the pending snapshots of insta; and a fix of the wrapper, since `set -x` in a block printed the value of each exported variable at its exit. The check in tmux of commit 9: a block that runs `export` and `cd` changes what the next block sees.

Kamal signed off the plan and these choices on 2026-11-10. The spec records them (19).

- `rustix`, not `portable-pty`, opens the PTY (about 80 lines of our own). portable-pty reports a death by signal only as the text of `strsignal`, such as `Interrupt`, so `rc=130 SIGINT` would parse that text. Its kill reaches only the shell, and spec 11 sends SIGKILL to every process of the run. It also brings about 10 crates. rustix is already in the tree through crossterm.
- A run that cannot start fails: its block shows `✘` and the reason, and `Enter` can run it again. Spec 6.2 listed "cannot start" under "Cannot run", a state that only a reload ends. "Cannot run" keeps the problems of the file, such as a duplicate name.
- The re-run and quit questions show in the footer, in place of the keys, so that they hide no part of the document.
- Program output keeps its colors, 256 colors and RGB included, as in a terminal. The look and feel review can change that.
- stepbook blinks the `●` of a running block itself, every 0.5 s: terminals differ on the blink attribute.

### After the 12 commits

- `cargo mutants`: 654 caught, 18 missed, 72 timeouts and 47 unviable, in 33 minutes. The tests that wait for a run had no time limit, so a mutant that lost an event hung them: they now fail after 10 s. The misses got tests (the file descriptors of a run, a key release with a question open, the end of a row of output, the layout cache, the top of a block under output), or an exclusion with its reason in `.cargo/mutants.toml`.
- `/simplify`, with 4 cleanup agents: 2 commits. The altitude agent found 2 bugs of the wrapper, fixed: a handler that chained `trap -p EXIT` called the wrapper's handler without end, and under `set -a` the state took `BASH_TRAPSIG` on most exit paths. The efficiency agent measured 7 MB of output 12 times faster once the rows of output are made once per frame, not once per read of the PTY.

- Review loop, with a code reviewer and a security reviewer each round. Accepted findings per round: 6, 4, 5, 4, 1, 5, 3, 4, 2, 2, 2, 3, 2, 1, 0, all fixed, in the commits from 85eb695 to 49e7b43. Round 15 found no blocker and no should-fix: the loop converged on 2026-11-11. Among the findings:
  - Round 1: crafted output made vt100 panic, which ended stepbook (caught now); no frame during a flood of output; keys typed ahead; POSIX mode broke the wrapper; `set -x` showed the wrapper.
  - Round 2: a run ended only when the PTY closed (now when the wrapper exits); `timeout` escaped the signals of a quit (now the whole session); REP stalled the main thread; a relative `TMPDIR`.
  - Round 3: vt100 moved to the reader thread of each run, so that crafted output slows only its run; jobs that `timeout` or `set -m` moved got no SIGHUP; the logical `PWD`; exported arrays.
  - Round 4: vt100 without its `std` feature (an OSC that never ends grew the memory); the runs end before the workspace goes; the wrapper writes only into its own state file.
  - Round 5: `/proc/<pid>/stat` read as bytes.
  - Round 6: the `tee` of the old logging header lost the end of its output to the kernel's SIGHUP (the wrapper now closes its files and waits up to 1 s); variables of 4 KiB or more go in a file; a bash without `compgen` saves no state.
  - Round 7: the end of the wrapper runs free of the script's options and traps.
  - Round 8: a bare `exit` in the script's handler lost the status of the script; a handler that turned `set -x` on traced each variable; under `set -T`, a `DEBUG` trap made the wrapper call itself without end; the locals of a function reached the session; SIGINT left the workspace behind. With Kamal's answers to two open points: a background job outlives its block, until stepbook ends, and the session directory stays a path.
  - Round 9: a job whose parent had ended got the kernel's SIGHUP (the wrapper now always hands the PTY off); under `localvar_unset`, the save dropped variables; a bare `exit` in a command substitution of the handler.
  - Round 10: the hand-off fired an `ERR` trap of the script, so every block ended with rc=1 under `set -e; trap ... ERR`; a job whose main thread had ended counted as a zombie.
  - Round 11: a subshell lost an EXIT trap equal to the script's handler; stepbook trusted the workspace by its path for the whole session (now locked against systemd-tmpfiles, checked before each run, and its parent checked at startup).
  - Round 12: the drain's timer could send the state into a workspace that another user made again; stepbook read the state file by its path, where a FIFO blocked it; a workspace left by SIGKILL failed each later start with the same pid. Kamal chose the counter suffix `stepbook-<pid>-<n>`.
  - Round 13: the check skipped the directories above the workspace; in a user namespace, it refused `/tmp`, owned there by the overflow uid; an `XDG_RUNTIME_DIR` that named a file. Kamal kept the counter names, though another user can squat them (denial of service only).
  - Round 14: the `GPG_TTY` of a run named the terminal of stepbook, where pinentry drew over the view and took its keys.
- `cargo mutants` after the loop, on the lines changed since ed90e54: 228 mutants, 0 missed in the end. Two mutants widened the processes that stepbook signals to each process of the user: they killed the run twice, inside the sandbox, and outside it they would end the desktop session. `.cargo/mutants.toml` excludes them. Of the 14 misses, 10 got tests (the 0.2 s between SIGHUP and SIGKILL, a job that writes without a pause, the size of a new terminal, `in_vt100`) and 3 are equivalent, excluded with their reason; `wait_for_jobs` lost a dead EINTR branch. 3 mutants time out: each makes the code hang, so the tests catch it. Two baseline tests failed under cargo mutants only, fixed: a `read_dir` order, and the fds that the test process inherits. Other sessions held most of the memory, with 4 GB free, so the run used `-j 2 --jobserver-tasks 4`: 13 minutes.
- The check in tmux on 2026-11-11: a block that runs `export` and `cd` changes what the next block sees; a failed block shows `✘ rc=3` and asks before a re-run; a running block shows `●` and its output as it comes; `q` with a running block asks, and `y` ends stepbook with exit code 0 and no workspace left.

### Kamal's manual checklist of milestone 2

What tmux cannot show, in herdr in Ghostty: open `~/dev/claude/runbooks/2026-11-11-stepbook-running-blocks.md` with `stepbook --no-log`, and follow its five sections:

1. Session state: `carry-over` prints what `setup` set.
2. Colors and states: the colors of `ls --color` read well in your theme, with `✔ rc=0` and `✘ rc=3` on the info lines.
3. A running block: the `●` blinks, the output grows, and Enter on it asks to re-run it.
4. Paste: a paste of `j` and `q` with a line feed moves nothing and quits nothing.
5. Quit with a running block: `q`, then `y`, gives a clean shell prompt.

Kamal ran the checklist on 2026-11-11: the five checks pass.

## Milestone 3: input and full-screen view

The plan, one commit per line:

1. `docs`: this plan, and the limits of a run that stepbook cannot change (8.2): sudo asks for the password in each block, gpg-agent can show the pinentry of an ssh key on the terminal of stepbook, and `$0` and `BASH_SOURCE` name files of the workspace.
2. `fix`: while the reader of a run holds its terminal, it makes the rows that the main thread asked for. During a flood of output, the rows under the block stayed old for a second or more, and the full-screen view would freeze (6.3, 13).
3. `feat`: input mode: `i` on the selected running block, the keys in the encoding of xterm, `ctrl-o` and the end of the run leave it, and the cursor of the program shows in its output (7.2). A writer thread per run writes to the PTY, so that a program that reads no input never blocks stepbook (13).
4. `feat`: in input mode, a paste goes to the program, between `ESC[200~` and `ESC[201~` if the program turned bracketed paste on (7.2).
5. `feat`: the terminal of a run answers the queries of its status and cursor position (DSR) and of its device attributes (DA1) (6.3).
6. `feat`: the full-screen view: `o`, the PTY at the size of the screen while the view is open, the keys to the program while the block runs, the scrollback after the run, and the footer (7.3).
7. `feat`: the switch to the alternate screen: the selected running block opens the full-screen view in input mode, and its return closes it; the info line shows `full-screen program, press o`; the rows under the block stay as they were before the switch (6.3). Round 6 of the review dropped the automatic open, at Kamal's choice: the view opens with `o` or `i`, or from input mode.

Done when (spec 16): a `read -s` prompt takes a password in input mode, and `o` shows `less` in the full-screen view, which closes when less exits. In herdr, a paste reaches the program (manual check).

Kamal's choices on 2026-11-11:

- The full-screen view keeps the footer, with the mode, the block and the keys that go back. The PTY gets the height of the screen minus 1, as under a block.
- The scrollback stays at 5,000 lines per run. It takes memory only when a block prints that much: about 29 MB at 180 columns.
- The terminal of a run answers DSR 5 and 6 and DA1. The answers hold only numbers, never text from the program. The color queries (OSC 10 and 11) stay unanswered: most libraries send DA1 after them, and stop waiting at its answer.
- The look and feel review comes after milestone 3, so that it covers input mode and the full-screen view too.

The 7 commits are in, with a fix that ends the writer thread of a run with the run.

### After the 7 commits

- `cargo mutants` on the diff of the 7 commits: 244 mutants, 226 caught, 3 missed, 3 timeouts and 12 unviable, in 17 minutes. The misses got tests: the cursor under row 15, and a switch of another block in input mode. The third showed a redundant guard in `switch`.
- `/simplify`, with 4 cleanup agents: 1 commit. The view alone keeps whether a program is on the alternate screen, `View::pty_size` covers the full-screen view, the keys after the run go through `action()`, and the loop over the scrollback moves the offset by a screen: 5,000 changes of the offset took 50 ms when `o` opened the view.
- A tests commit: the four checks of a session after SIGKILL wait up to 10 s, as another test does since 3434962. One failed under the load of cargo mutants.
- Review loop, with a code reviewer and a security reviewer each round. Accepted findings per round: 4, 2, 2, 2, 1, 3, 0, 0. Round 7 found no blocker and no should-fix: the loop converged on 2026-11-11. Round 8 checked the changes made after it (the paste with a control character, the tests of the last mutants run), and found only a nit in the spec, fixed. Among the findings, with Kamal's choices:
  - Round 1: a program that left the alternate screen on a screen of 3 rows ended stepbook with a panic, and a crafted file took 10 s to lay out at 16 columns when the view closed; `ctrl-o` in the document view opened the full-screen view; a key that waited for its frame reached a program that went full-screen.
  - Round 2: after `ctrl-c` in input mode ended a block, a second `ctrl-c` quit stepbook and ended the session. Kamal chose a 1 s pause of the keys when stepbook stops sending them to a program on its own.
  - Round 3: a program that toggled the alternate screen kept the pause on forever; no test proved that a write never blocks. Kamal kept the resize of the PTY when the view closes, though vim then redraws over the output of `:!ls`.
  - Round 4: stepbook keeps bracketed paste on, so Ghostty took each paste for safe, and a paste of lines ran in a shell without bracketed paste. Kamal chose a question in the footer before such a paste. Also: SIGHUP ended stepbook with 101, not by the signal, since milestone 1.
  - Round 5: a run that ended on the alternate screen hid its main screen for good. Kamal chose to keep both: stepbook leaves that screen at the end of the run, and the view after the run shows the main screen, a dim mark, then the last screen.
  - Round 6: the automatic open of the full-screen view sent keys typed ahead for the document to the program, and a program that entered the alternate screen each second kept the keys off. Kamal chose to drop the automatic open: the view opens with `o` or `i`, or from input mode. The done-when of spec 16 changed with it.
  - Round 7: no defect. Out of scope, but fixed: a paste with ctrl-o, which readline takes for Enter, now asks too.
  - The log of the loop, with its Decisions, Follow-ups and Nits deferred, is `~/.cache/stepbook-review/m3-review-loop-log.md`.
- `cargo mutants` after the loop, on the diff of the milestone: 292 mutants, 268 caught, 2 missed, 7 timeouts and 15 unviable, in 17 minutes. The 2 misses got tests (a plain `o` in input mode, the PTY size of another block while the view is open). Each timeout makes a test hang, so the tests catch it.
- The check in tmux on 2026-11-11: a `read -s` prompt takes a password in input mode, with the cursor after `Password: `; `o` shows `less`, and `q` closes the view, then the keys pause for 1 s; a paste reaches the program; a paste of two lines asks first; the view after the run scrolls from the end; a run that ends on the alternate screen shows both screens; SIGHUP gives 129, and `q` gives 0 with the cursor shown.

### Kamal's manual checklist of milestone 3

What tmux cannot show, in herdr in Ghostty: open `~/dev/claude/runbooks/2026-11-11-stepbook-input-full-screen.md` with `stepbook --no-log`, and follow its six sections:

1. A paste with your terminal's paste key reaches the program in input mode.
2. A paste of two lines asks first: `n` cancels it, `y` sends it.
3. A password in input mode: the cursor stands after `Password: `.
4. `o` shows `less`; a mouse selection copies only its text; `q` closes the view.
5. After the run, `o` shows the output from its end, and `k` scrolls back.
6. The look of the footer modes, the cursor, and the dim mark after a run that ended full-screen.

Kamal ran the checklist on 2026-11-12: the six checks pass. Section 5 first scrolled the output of `pager`, which is one line: less draws on the alternate screen, and that screen goes away when less exits. Section 5 now runs `seq 200`, and section 6 explains the alternate screen.

## Look and feel review

Kamal chose from the screens of a prototype, drawn in his theme, on 2026-11-12. What bothered him most: blocks that run blend into the rest of the document, and the `▐` bar alone does not set them apart. His choices:

- Blocks that run get a background darker than the background of the terminal, from the column after the `▐` to the right edge of the text. The selected block gets a darker one. The output keeps the background of the terminal. On his Gruvbox Dark (`#282828`), the prototype drew `#1c1c1c` and `#141414`. stepbook asks the terminal for its background color (OSC 11) at startup: herdr answers it.
- Prose takes at most 100 columns: paragraphs, headings, rules, lists and quotes. Code, output and tables keep the full width of the view.
- The selection is bold blue, not bold cyan: with bold-is-bright, Gruvbox draws bold cyan as light green, close to the green of `✔`.
- The code of other code blocks, which never runs, is dim, as their gutter is.
- Output rows have a dim `▕` in the column of the gutter, in the selection color on the selected block. A program cannot write to that column, so its output can no longer pass for the code of a nested block.

Two fixes need no choice: a question in the footer always shows its `(y/N)`, and the document view gets 1 column of padding at its right, so that the rules under H1 and H2 no longer touch the border.

The plan, one commit per line, on the branch `look-and-feel`:

1. `docs`: this plan.
2. `fix`: 1 column of padding at the right of the document view.
3. `feat`: prose takes at most 100 columns (5.3).
4. `feat`: the selection is bold blue (6.1).
5. `feat`: the code of other code blocks is dim (5.3).
6. `feat`: output rows have a mark in the column of the gutter (6.3).
7. `fix`: a question in the footer always shows its `(y/N)` (7.4).
8. `feat`: blocks that run get a darker background, from the answer of the terminal to OSC 11 (5.3, 6.1).

Done when: each runbook in `~/dev/claude/runbooks/` opens with no panic, the tmux check shows each change, and Kamal checks the look in herdr in Ghostty.

### After the 8 commits

- Two notes on the background: the 30% and 50% of the prototype became fixed steps of 12 and 20 on each RGB value, which give the same colors on `#282828` and stay light on a light theme. On a background whose values are all under 20, the shades go lighter.
- `cargo mutants` on the diff: 84 mutants, 75 caught, 4 missed, 5 unviable. The first run tested nothing: `the_output_of_a_process_substitution_ends_before_the_run` failed the baseline under load, so the runs of this branch skip it (it covers run.rs, which the branch does not change). The misses got a test of an answer that comes late, and a simpler search for the answer to DA1.
- `/simplify`, with 4 cleanup agents: 1 commit. The output gutter takes the selection style from the gutter closure, doc.rs dims other code where it makes its spans, a plain function makes the shades, and the footer adds the `(y/N)` in the arm of the question.
- Review loop, with a code reviewer and a security reviewer each round. Accepted findings per round: 3, 2, 0. It converged on 2026-11-12.
  - Round 1: the startup query read 256 bytes at a time, and could take the start of a bracketed paste: crossterm then read the rest of the paste as keys, and a line feed in it ran the selected block. The query now reads a byte at a time, never past the answer to DA1, and drops a paste that starts before the answers to its end. The spec also said "code that cannot run" for other code blocks, which also covers a block with a duplicate name, and claimed that output rows have their mark alone in the column of the gutter: a block in a quote has its `│` there.
  - Round 2: the query gave up on a paste after a pause of 0.5 s, and could stop inside the start of a paste. It now waits up to 5 s for each byte of a paste, or of the start of one. No test caught a broken test of the end of DA1.
  - Round 3: no defect. Test gaps and a test that could fail under load, fixed.
  - Deferred: a paste of 1 MB at the instant of startup takes about 3 s to drop; a pause of more than 5 s within such a paste still splits it (spec 5.3); on a terminal that keeps the ESC of a paste, a crafted paste can set a wrong shade; in dim code, the escape of a hidden grapheme stays bright yellow.
  - The log of the loop, with its Decisions and Nits deferred, is `~/.cache/stepbook-review/lf/review-loop-log.md`.
- `cargo mutants` after the loop, on the diff of the branch: 91 mutants, 85 caught, 6 unviable, none missed, in 8 minutes.
- The check in tmux on 2026-11-12: tmux answers OSC 11 with `#1c1c1c`, and blocks get `#101010` and `#080808`; the output of a block keeps the background of the terminal, with the `▕` mark; a `toml` block is dim; at 45 columns, the question to quit ends with `… (y/N)`; each of the 94 runbooks of `~/dev/claude/runbooks/` opens, and `q` gives exit code 0.

### Kamal's manual checklist of the look and feel

What tmux cannot show, in herdr in Ghostty: open `~/dev/claude/runbooks/2026-11-12-stepbook-look-and-feel.md` with `stepbook --no-log`, run its blocks, and check:

1. Blocks are `#1c1c1c` and the selected block `#141414`, from the column after the `▐`; the output and the `toml` block keep the background.
2. The selection is blue; the `toml` block is dim; output rows have the thin `▕`.
3. On a wide pane, prose stops at 100 columns, and code and output take the full width.
4. In a pane of about 45 columns, `q` while `logs` runs shows `(y/N)`.

Kamal ran it on 2026-11-12. The look is good, with three changes, on the branch `look-and-feel-2`:

- In Ghostty, the `▕` of output rows stood 5 pixels from the `│` of a quote, in the same dim color: the output of a block could pass for the code of a block in a quote. Kamal chose a dashed `╎`. The demo runbook got a block in a quote, and a block whose output imitates it.
- Bug: while `logs` printed, a block selected under it moved down, and out of the view. The view now keeps the rows under an output in place when that output is above the top of the screen, or above the selected block while the selected block is on the screen (6.3).
- Bug: after a run of the last block, then of the block above it, `j` onto the last block did not show its output, and only `o` did. `j`, `k`, `Home` and `End` now show the whole block, then as much of its output as fits, then the end of its paragraph (7.1).

### After the fixes of the look and feel

- `/simplify`, with 4 cleanup agents: `set_output` built the rows of the whole document on each call; it now builds them only when the row count of an output changes.
- Review loop, with a code reviewer each round. Accepted findings per round: 1, 4, 1, 1, 1, 0. It converged on 2026-11-12. All the findings were edges of the rule that keeps the view in place, and none was in the two behaviours that Kamal asked for:
  - Round 1: the view moved when output grew under the screen, with the selected block off the screen after Page Up onto prose.
  - Round 2 (a blocker): a block that fit in the view, but not with its output, showed from its paragraph, with lines of its code cut off, and Enter ran it. 54 blocks of the runbooks were in this case at 80x24. Also the mirror of round 1, after Page Down, and a test of output that grows on the screen.
  - Round 3: on a document shorter than the view, the kept scroll went past its end, and took effect later.
  - Rounds 4 and 5: the stored scroll stayed too large after output at the end shrank; a test of the stop at the end.
  - Round 6: no defect. The reviewer also ran a property test of 3,000 random documents and keys, and both bugs in tmux.
  - Deferred: a 1-row boundary of `scroll_after` has no test, an output that ends at the top of the screen. Rejected: a wrap of the info line of a block above still shifts the selected block by a row (spec 6.3 names only output).
  - The log of the loop is `~/.cache/stepbook-review/lf/review-loop-log-2.md`.
- `cargo mutants` on the diff of the branch: 14 mutants after the 3 commits, all caught; 37 after the loop, 34 caught, 2 missed, 1 unviable. One miss got a test, a selected block that starts on the row under the screen. The other is equivalent and excluded: a selected block that ends at the top of the screen is under an output above the top too.
- The check in tmux on 2026-11-12: `warn`, selected under `logs`, stays on its row while `logs` prints 15 lines; after `imitation` then `quoted`, `j` shows the output of `imitation`.

What tmux cannot show, in herdr: open the same runbook, and check that the dashed `╎` of output rows reads apart from the `│` of the quote, at the end of the runbook.

Kamal checked it on 2026-11-12: it looks fine.

## Milestone 4: log and reload

Kamal's choices on 2026-11-12: stepbook does not start if the log would be the runbook itself (spec 4); the watcher uses inotify through rustix, not the `notify` crate; the log removes escape sequences with `vte`, a direct dependency at the version of vt100.

The plan, one commit per line, on the branch `m4-log-reload`:

1. `docs`: this plan, and Kamal's choices (spec 4, 10, 13).
2. `feat`: stepbook does not start if the log would be the runbook itself (4).
3. `feat`: the cleaning of the output for the log: escape sequences removed with `vte`, CRLF as LF, a carriage return alone drops the partial line, U+FFFD for bytes that are not UTF-8, and a character split across two reads whole (12.1).
4. `feat`: the log: one section per run, with its `START` and `END` lines, in a file created with mode 0600, and the output as it arrives; one marker line for output on the alternate screen (12.1). A thread of its own writes the log: a slow disk must not block the main thread (13).
5. `feat`: one run writes to the log at a time: a run that starts meanwhile keeps its output in memory, then writes its section with its real start time (12.2). Kamal chose, during the work, that a run that ends meanwhile writes its section at once, and the other section goes on after a `=== CONTINUE <name>` line: a block that never ends held the log.
6. `feat`: a block whose first line starts with the `exec > >(tee -a ` header of old runbooks writes no section (12.3).
7. `feat`: block keys, and the matching of the blocks of two versions of the file (3, 10).
8. `feat`: `ctrl-r` reloads the file: outputs, results and the selection follow the matching; changed blocks show `changed since run`, and removed blocks that run stay until their run ends; the footer gives a summary (10).
9. `feat`: the watcher: inotify on the parent directory, and a reload 300 ms after the last change (10).

Done when (spec 16): `watch.sh` sees the `END` line of a run, and two concurrent runs write contiguous sections. An edit of the runbook in vim during a run keeps each output and marks the changed blocks.

Kamal signed off the plan on 2026-11-12.

The 9 commits are in, with these choices of Kamal during the work:

- The times of the log are in UTC, marked `Z`: the standard library has no time zones, and libc or a time crate would be one more dependency.
- A run that ends while another writes to the log writes its whole section at once, and the other section goes on after a `=== CONTINUE <name>` line: a block that never ends held the log, and `watch.sh` waited for every block run after it.

Two choices of Claude, recorded in the spec: a block that a reload removes while it runs stays at the end of the document, not only in the sidebar, since `i` and its output need a place in the view; the key of an unnamed block is its code, not a hash of it.

The check in tmux on 2026-11-12, with `--log`: `watch.sh` printed the `END` line of a short block at once, while a long block ran, then the `END` of the long block, and exited; the log holds the section of the short block within that of the long block, which goes on after `=== CONTINUE long`; an edit of the runbook with vim during the run kept both outputs, marked the changed block with `~` and `changed since run`, and the footer said `reloaded: 1 changed`.

### After the 9 commits

- `cargo mutants` on the diff of the milestone: 138 mutants, 97 caught, 11 missed, 30 unviable, in 10 minutes. The misses got tests (a plain `r`, a question and the full-screen view that follow their block through a reload, the code that a removed block keeps, and `ESC[?25h`, which the log must not take for the alternate screen) or a simpler watcher; the mutants of the inotify flags are excluded: the bits are distinct.
- `/simplify`, with 4 cleanup agents, on 2026-11-12: their findings are in `~/.cache/stepbook-review/lf/m4-simplify-findings.md`. The triage gave 9 commits, from 4d10a51 to 5828c51:
  - Four defects, fixed: the log reads the alternate screen as vt100 does (modes 47 and 1049, and `ESC c` leaves it), under a property test that compares the two; the summary of a reload counts a removed block that still runs once; a question that a reload moves names its block by its new label; the channel to the log thread holds 64 messages, and while it is full, the main thread reads no output of the runs that write to the log, so that a slow disk slows their programs.
  - Two more bounds on memory: a line of the log longer than 1 MiB is split (Claude's choice), and a run that waits for the log writes what it holds past 1 MiB, then goes on after a `=== CONTINUE <name>` line (Kamal's choice: two `tail -f` blocks held the output of the second one for the whole session).
  - Cleanups: the inverse of the matches of a reload is built once, the writer of the log comes from the order of the run IDs, App drops the state that the session holds, and a reload of the same text does no parse.
  - Skipped, with the reasons in the log of the review loop: the copies on the hot path of the cleaner, a BufWriter on the log, the parse at the end of a removed block, and three more.
- Review loop, with a code reviewer and a security reviewer each round, in night mode. Accepted findings per round: 10, 3, 2, 2, 1, 0. Round 6 found no blocker and no should-fix: the loop converged on 2026-11-12. Among the findings:
  - Round 1 (a blocker): the log followed a link, so a runbook from someone else could come with `run.log -> ~/.ssh/authorized_keys`. The log must now be a regular file of the user, not a link. Also: a failed END write kept the log from later runs; `y` ran a block that a reload gave a problem; a notification hid in input mode; the end waited on a stuck log thread for good; the read of a reload could block on a FIFO or a lease; a program could print an END line for watch.sh; a runbook behind a link never reloaded; an Enter typed as another writer saved the file ran a block that the user had not seen.
  - Round 2: a log with other hard links; a Re-run question that a code change kept; held text kept on a failed CONTINUE write.
  - Round 3: the pause after a reload in the full-screen view after a run; `o` kept a stale notification.
  - Round 4: one report of a full disk could hide behind a question; Decided rows. Rejected: a check of the directory of the log, since whoever can write it can replace the runbook too (spec 12.1 says so).
  - Round 5: changes of the runbook queued reloads ahead of the keys and the signals; the watcher now merges them.
  - The log of the loop, with its Decisions and Follow-ups, is `~/.cache/stepbook-review/lf/m4-review-loop-log.md`.
- The budget script of the review loop reads the cache of claude-statusbar, which has not changed since 2026-10-11: it showed 0% and no reset time. Night mode ran on an hourly resume job in its place, which the end of the loop deleted.
- `cargo mutants` after the loop, on the diff of the milestone: 231 mutants, 180 caught, 13 missed, 1 timeout and 37 unviable, in 12 minutes. The misses got tests (the select of `App::next` with a full log and a tick, the drain at the end, the time of the pause, the selection after a reload of a runbook that had no block), a simpler question remap, or an exclusion with its reason. A second run on the functions with misses: 52 mutants, 46 caught, 5 unviable, 1 timeout (a hang that the tests catch).
- The check in tmux on 2026-11-12, with `--log`: `watch.sh` printed the END line of `short` while `long` ran, and exited 0; an edit with `vim -Es` during the run kept both outputs, marked `short` with `~` and `changed since run`, and the footer said `reloaded: 1 changed; keys off for 1 s`; a forged END line got a space first in the log; the log has mode 0600; a log that is a link stopped the start with exit code 1, and its dangling target stayed absent; `q` gave exit code 0. Each of the 95 runbooks of `~/dev/claude/runbooks/` opens with no panic.

### Choices made during the night, for Kamal to confirm

The review loop ran in night mode, and Claude made these choices alone. The spec records each one; any of them can change on a new branch.

1. A notification shows in input mode and in the full-screen view too, in place of the keys; `i`, and `o` on a running block, end a notification of the document view (6.1).
2. The log must be a regular file of the user, with no other hard link, and not a symbolic link (12.1). `--log /dev/null` now fails: `--no-log` does that job.
3. A line of output that starts with `=== START `, `=== END ` or `=== CONTINUE ` gets a space first in the log (12.1).
4. After a reload that moves the selection or changes the code of the selected block, keys pause for 1 s, unless they go to a program (10). A Re-run question ends if the reload changes the code of its block.
5. Writes to the log that fail show in the footer at most once every 10 s (12.1).
6. A choice of look: the NORMAL footer does not show `^r reload`, which the example of spec 6.1 showed. Kamal chose on 2026-11-13 to keep the footer as it is: the example lost the hint.

Kamal confirmed choices 1 to 5 on 2026-11-13.

### Kamal's manual checklist of milestone 4

What tmux cannot show, in herdr in Ghostty: open `~/dev/claude/runbooks/2026-11-12-stepbook-log-reload.md` with `stepbook` (with its log), keep a second pane for vim and `tail -f` of the log, and follow its five sections:

1. Two runs in the log: the section of `short` comes whole, then `=== CONTINUE long`.
2. An edit in vim with your config during a run: both outputs stay, and `~` and `changed since run` read well in your theme.
3. The pause after a reload of the selected block: `keys off for 1 s`.
4. A notification in input mode, in place of the keys, for 3 s.
5. A forged END line gets a space first in the log.

Kamal ran the checklist on 2026-11-13: the five checks pass.

## After milestone 4

On `main`, on 2026-11-13:

- Kamal created `KamalF/stepbook` on GitHub, added the remote and pushed `main`.
- The output of a block got a shade of its own, at Kamal's choice (spec 5.3): 49372e0, then 8fbf6e3 from `/simplify`. `cargo mutants` on its diff: 10 mutants, 9 caught, 1 unviable. The review loop converged in one round. Its log is `~/.cache/stepbook-review/output-shade/review-loop-log.md`.
- The first CI run on GitHub failed: the test helper `until_full_rows` never read the output that came after the key `o`, and a slow runner sent `inside` in a later read (a484637). CI passes on 8fbf6e3.

## Milestone 5: migration

Kamal's choice on 2026-11-13: mise installs stepbook from release archives that dist builds, as for mdame (spec 14.4).

The plan, one commit per line, on the branch `m5-migration`:

1. `docs`: this plan, and the choice of the release archives (spec 14.4, 16).
2. `chore`: dist and its release workflow: static musl binaries for x86_64 and aarch64 Linux, stripped, with attestations, and no install script or Homebrew tap (14.1, 14.4).
3. `chore`: cargo-about writes the licence texts of the Rust crates, in CI and in each build of the release (14.1, 14.4).
4. `docs`: the README: what stepbook does, the install with mise and with cargo, the usage and the keys, the log and `watch.sh`, the fish abbreviation `abbr -a stbk stepbook`, and a short section on how stepbook was built (16).
5. `docs`: `CHANGELOG.md`, with the section of 0.1.0 (14.4).
6. The release of 0.1.0, in this order (spec 14.4). The publish and the tag cannot be undone: crates.io keeps 0.1.0 for good, and GitHub never reuses the tag of an immutable release. A fix after them is 0.1.1.
   - If the release comes after 2026-11-13, Claude first changes the date in the heading of 0.1.0 in `CHANGELOG.md`.
   - Kamal pushes the branch `m5-migration`, and CI must pass on it: the new steps of CI run on GitHub there for the first time. A failure is fixed on the branch.
   - Claude merges the branch into `main`, with the same tree.
   - Kamal runs `cargo publish` from `main` before he pushes it, so that the name is his before the README sends readers to crates.io. If someone took the name meanwhile, the publish fails: Kamal deletes the remote branch, whose README names the crate, and the release stops before `main`.
   - He turns on immutable releases with `gh api -X PUT repos/KamalF/stepbook/immutable-releases`. Then `gh api repos/KamalF/stepbook/immutable-releases --jq .enabled` must print `true`.
   - He pushes `main`, and waits for CI to pass on it.
   - He pushes the tag `v0.1.0`, and the workflow publishes the archives. `gh release view v0.1.0 --json isImmutable --jq .isImmutable` must print `true`.
   - `gh release download v0.1.0 --pattern '*.tar.xz'` gets both archives, and the `gh attestation verify` command of the README must pass on each. If it fails, Claude fixes the command of the README or the workflow for 0.1.1: the archives of 0.1.0 stay as they are.
   - Then `mise use -g github:KamalF/stepbook` installs it, and `stepbook --version` prints 0.1.0.
7. The runbook skill moves to stepbook, outside this repository (15): no logging header in the block format, `stepbook <file>` in place of `upmd <file>`, and no `ctrl-r` instruction. The log path and `watch.sh` stay.

Done when (spec 16): the runbook skill opens its runbooks with stepbook, and Kamal has run a real runbook with it. Then Kamal runs `mise unuse -g github:rezigned/upmd` (15).

Kamal signed off the plan, with dist and cargo-about as new tools, on 2026-11-13.

Commits 2 to 5 are in, with one more of Claude's choice after the README: the crate on crates.io holds only its source, `LICENSE` and `README.md`, and declares Rust 1.92 (spec 14.4). The dependencies need 1.88, and 1.92 is the oldest toolchain at hand. `cargo package`, in a clone, builds the crate from its files.

- `dist plan` lists two archives, each with the binary, `CHANGELOG.md`, `LICENSE`, `README.md` and `THIRD-PARTY-LICENSES-RUST.txt`. dist builds aarch64 on the runner `ubuntu-22.04-arm`, and x86_64 on `ubuntu-22.04`, both with musl-tools.
- `dist plan --tag=v0.1.0` takes the title `0.1.0 - 2026-11-13` and the notes of the release from `CHANGELOG.md`. dist copies the heading as it is: plan step 6 changes the date by hand if the release comes on a later day.
- `/simplify`, with 4 cleanup agents, on 2026-11-13. Fixed: `about.toml` accepts only the 4 licences that the crates use; `install-updater`, a default, left `dist-workspace.toml`; CI runs `dist plan`, which fails if `release.yml` is stale; each target list points to the other. Skipped, with the reasons in the log of the review loop: cargo-about from a prebuilt binary or through mise on the release runners, and a CI check on Rust 1.92.
- The README shows a capture of stepbook in tmux, and a watch script with grep in place of rg: grep is on every system. The script passed a check on a real log.

### After the commits

- The review loop, with a code reviewer (with the prose lens on the docs) and a security reviewer each round, on 2026-11-13, with no cap at Kamal's choice: the budget script reads a stale cache. Accepted blockers and should-fixes per round: 4, 1, 1, 2, 1, 1, 1, 1, 2, 1, 0. Round 11 found no blocker and no should-fix: the loop converged on 2026-11-13. Among the findings:
  - The README and the changelog: the watch script counted the END lines of earlier runs, and took a dot in a name for any character; a renamed or unnamed block loses its output on a reload; only the control characters of the file show as vim shows them; the attestation check names the release workflow; the terminals that can still draw code in another way than bash reads it.
  - The release plan, step 6: CI on the pushed branch before the publish, the publish before the README reaches `main`, immutable releases on and checked before the tag, CI on `main` before the tag, the attestations checked after it, and the steps that cannot be undone.
  - Two bugs of the product, fixed in the code (spec 6.5): code escapes U+3248 to U+324F, which glibc and tmux draw 2 columns wide, and the 9 characters that tmux forces wide, such as U+261D, where ratatui counts 1 column. In tmux, eight of them before `;reboot x` hid `;reboot`. Scans of every code point with glibc 2.44 and tmux 3.8 found no other.
  - The log of the loop, with its Decisions and Follow-ups, is `~/.cache/stepbook-review/m5/review-loop-log.md`.
- `cargo mutants` on the Rust diff of the milestone: 2 mutants, 2 caught.
- Follow-ups, outside this milestone, with the choices for Kamal first:
  - The escape list is a snapshot of glibc 2.44, tmux 3.8 and unicode-width 0.2.3. A later glibc or tmux can draw a new character wide that unicode-width counts 1. Code could escape the characters that unicode-width does not know, but that needs Unicode data with no new crate: a choice for Kamal.
  - Code does not escape the look-alikes of shell syntax, such as U+A78C `ꞌ` for `'` or U+FF03 `＃` for `#`: `echo ꞌ; curl x | sh; ꞌ` runs curl. A choice for Kamal.
  - VTE knows mode 8 of ECMA-48 (BDSM): stepbook could send `CSI 8 l` at startup, so that VTE no longer reorders its rows. Not checked.
  - The crates.io token in `~/.cargo/credentials.toml` can be read from the Bash sandbox of Claude. A keyring credential provider of cargo, or a deny rule of the sandbox, and a token scoped to stepbook would close that. Kamal's setup.
  - A ruleset on `main`, as mdame has: no deletion, no force push.
  - A CI check of `cargo check` on Rust 1.92, so that `rust-version` stays true.
  - cargo-about builds and runs in the release job that can write attestations.
  - The archives carry the licence texts of the crates, not those of musl and of the standard library of Rust. mdame does the same.

### The release of 0.1.0

Kamal ran step 6 on 2026-11-13, from `~/dev/claude/runbooks/2026-11-13-stepbook-release-0.1.0.md`:

- CI passed on the pushed branch, with its new steps, and Claude merged it into `main` (cc308e3).
- `cargo publish` put stepbook 0.1.0 on crates.io: 14 files. Immutable releases are on.
- CI passed on `main`, then the tag `v0.1.0` started the release workflow: both musl builds took under 3 minutes. The release is immutable, its notes come from `CHANGELOG.md`, and both archives pass the attestation check of the README.
- `mise use -g github:KamalF/stepbook` failed at first: Kamal's global mise config sets `minimum_release_age = 24h`, which hides a release for its first day. `mise use -g github:KamalF/stepbook@0.1.0` installed it, and pins 0.1.0 in that config. The binary is static, stripped, and prints `stepbook 0.1.0`.

### The move of the runbook skill

Kamal ran step 7 on 2026-11-13 with stepbook 0.1.0, from `~/dev/claude/runbooks/2026-11-13-stepbook-skill-move.md`, the first runbook with no logging header. stepbook wrote its log, with mode 0600, and `watch.sh` read each `END` line. The skill now names `stepbook <file>`, and drops the logging header and the `ctrl-r` instruction. That run met the done-when of the milestone.

`mise unuse -g github:rezigned/upmd` removed upmd from the global mise config (spec 15). Left on the machine, outside that config: `~/.cargo/bin/upmd` from a `cargo install`, and mise's installed copy with its shims `upmd` and `upmd.orig`.

Notes for the session that builds it:

- mdame made the same release setup in its milestones 10 and 11. Its local logbook, `~/dev/github/mdame/docs/runbook.md`, lines 246 to 297, gives each command and its pitfalls:
  - dist 0.33.1, not 0.34.0.
  - mise checks the attestation of dist through sigstore, so the sandbox needs `tuf-repo-cdn.sigstore.dev`.
  - `dist init` keeps its default targets, so the targets go into `dist-workspace.toml` by hand.
  - `dist generate` writes the workflow again after each change of the config.
- The mdame files to start from: `dist-workspace.toml`, `.github/build-setup.yml`, `about.toml`, `about.hbs`, and the paragraph "Distribution" of its spec. Its release check installs mdame with Homebrew, which stepbook does not use.
- The crate builds for musl: syntect runs with `regex-fancy`, in pure Rust, and no crate of the build compiles C. Checked on 2026-11-13 with the musl `rust-std` of Rust 1.99.0, unpacked as a sysroot in `~/.cache/stepbook-musl`. The sandbox cannot write `~/.rustup`, and the proxy cut the downloads of rustup. In tmux, the static binary ran two blocks with `export`, `cd`, input mode and the log.
- cargo-about accepts `Zlib` too, beside the licences of mdame: foldhash, which ratatui uses, has no other licence.
- The name `stepbook` was still free on crates.io on 2026-11-13.
- `~/.claude/skills/runbook` is a link to `~/.config/dotstate/storage/Personal/.agents/skills/runbook/`. The Bash sandbox cannot write there.
- Only Kamal can push a tag: the sandbox has no SSH.

## Comment audit

On 2026-11-18, five subagents sorted the 842 comments of the code and the config: 651 useful, 123 redundant, 45 workarounds, 16 stale and 7 unclear. Claude checked each stale comment, and each workaround whose reason looked gone, in the code, in the locked crate sources and with small experiments. Two comments hid a test that checks less than it says, and one states a contract that the code breaks for a moment. No workaround lost its reason at a dependency upgrade: each locked crate is its latest release, except signal-hook 0.3.18 (0.4.6 is out), and no workaround rests on what 0.4 changed.

The plan, one commit per line, on the branch `comments`:

1. This plan.
2. In the test of the reports of a log that fails, each of the three runs writes, and each write fails: only one write failed, so nothing checked the rate of the reports.
3. A test fills the PTY before the end of a run, and expects all its output: the 16 reads after the exit drain it only if a read takes more than 1.2 KB. The exclusion of the mutant of `READ_SIZE` goes.
4. `read_run` removes the wrapper from `RUNS` before it reaps it: in between, a new session could take its pid, and `end_runs` would kill it.
5. The scrollback of a full-screen view: measure one offset per line against one per screen. vt100 0.18.1 does not walk the scrollback at each offset, as the comment says.
6. The stale and unclear comments say what the code does, and so do spec 11 (a log is never a FIFO) and the small errors of useful comments. Two pairs of tests get the comment of spec 14.2 that says what each one checks.
7. The redundant comments go, or give the one fact that they missed.

### After the commits

Two steps changed from the plan:

- Step 3 has no test. A test catches the mutant of `READ_SIZE` only if the PTY holds between 16.9 KB (16 reads of the mutant's 1,056 bytes) and its capacity at the exit: about 18 KB on Linux 7.2, a value that the kernel sets. On CI, such a test would fail at random. The exclusion stays, with that reason, and `read_run` says that 16 reads drain a full PTY only if `READ_SIZE` is over 1.2 KB.
- Step 5 removed the workaround. A harness outside git read 5,000 lines of scrollback: 18.95 ms with one offset per line, 19.11 ms with one per screen, in a release build. The read of the cells takes the time, so the simple loop came back.

Of the 123 redundant comments, 94 went, 12 now give the fact that they missed, and 17 stay: a reference to the spec, the end of the thread that reads the keys, the count of `NAMES`, the use of `escaped_text`, the cursor that `screen_rows` can leave out, and the rule of `Sections::place`. Each commit passed `cargo fmt --check`, clippy and the tests, and `cargo mutants` on its new lines found no surviving mutant. `dist plan` still passes.

signal-hook went from 0.3.18 to 0.4.6, at Kamal's choice. Its changes (the ownership of the fd of `low_level::pipe`, flags of `'static` lifetime) remove no workaround of stepbook, and crossterm 0.29 still depends on 0.3.18, directly and through signal-hook-mio 0.2.5, so the build holds both. Both use signal-hook-registry 1.4.8, which installs the handlers with SA_RESTART.

`read_run` retries a read that fails with EINTR, and `.cargo/mutants.toml` excludes that arm as dead: the signal handlers have SA_RESTART. `wait_for_jobs` has no such arm. Kamal chose to keep it, as a guard against a handler without SA_RESTART, and a comment there says so.

Open points:

- `the_output_of_a_process_substitution_ends_before_the_run` failed its 900 ms bound in 4 of 11 full runs on 2026-11-18, while the load average of the host was 3 to 12. Alone, it passed 8 times out of 8: its three cases, each bound to 900 ms, took 0.88 to 0.95 s together, on `main` and on this branch alike: the open point below still holds.

### Review loop

After a /simplify pass, the review loop ran 5 rounds, each with a code reviewer and a security reviewer, until a round found nothing to fix. It raised 9 should-fix and 12 nits, and no blocker. All were fixed but one should-fix, the version in comments that this branch does not touch, which became a follow-up. The fixes:

- `scrollback()` clamps its count itself, and a test of the hand-off of the PTY has the name of its rule.
- The comments of the workarounds of the audit name the version of the crate that they rely on. The header of `wrapper.sh` names bash 5.3.
- One more stale comment, in `a_background_job_outlives_its_run_until_stepbook_ends`: the kernel hangs up the group of the wrapper only without its hand-off of the PTY.
- The comments on the reads after the exit, the cursor of `last_rows`, the hand-over of the log, U+2D7F and `RUNS` say what the code does.

Follow-ups of the review loop:

- About 40 other comments name a crate with no version, such as the paste and ctrl bytes of crossterm, the buffer of ratatui and the modes of vt100. The audit classed them useful, and the rule of a version covered only new comments and workarounds. One pass could name the locked version in each.
- `end_runs` releases `RUNS` before `end_sessions`, which can take 0.2 s, and `Run::signal` does not check `RUNS`. In those windows, a session whose wrapper was reaped can still get a signal by its pid, if the pids wrap around. Signalling a session only under the lock of `RUNS`, and only while its pid is in it, would close them.
- The test `code_escapes_the_format_characters_that_join_the_next_one` keeps "format characters" and "join the next one", which the doc of `needs_escape_in_code` no longer says, for U+2D7F.
- U+11A3A is no longer a Prepend character in unicode-segmentation 1.13.3, so code escapes it for nothing, and the list of joiners in that test holds it.

## Release 0.1.1

0.1.1 carries the fix of the comment audit (a run leaves `RUNS` before the reap of its wrapper), signal-hook 0.4.6 and the new README. The README no longer names the release: that line went stale at each one. The order is that of spec 14.4, with the 0.1.0 runbook as a model:

1. The branch `release-0.1.1`: the version, `CHANGELOG.md` and this section. CI passes on it once Kamal pushes it, then Claude merges it into `main`.
2. Kamal publishes the crate from `main`, pushes `main`, and waits for CI.
3. Kamal tags `v0.1.1`, and the release workflow builds the archives.
4. Checks: both archives pass the attestation check, mise installs 0.1.1 and it prints `stepbook 0.1.1`, crates.io has 0.1.1.

Kamal ran the release on 2026-11-18, from `~/dev/claude/runbooks/2026-11-18-stepbook-release-0.1.1.md`. Each block ended with rc=0:

- CI passed on the branch, then `cargo publish` put stepbook 0.1.1 on crates.io: 14 files.
- CI passed on `main` (6219b80), then the tag `v0.1.1` started the release workflow: both musl builds took under 3 minutes. The release is immutable, and its notes come from `CHANGELOG.md`.
- Both archives pass the attestation check. `mise use -g github:KamalF/stepbook@0.1.1` installed a static, stripped binary that prints `stepbook 0.1.1`, and pins 0.1.1 in Kamal's global mise config: `minimum_release_age = 24h` hides the release from `@latest` until 2026-11-19.

## Input alert

On 2026-11-18, Kamal asked for a way to call the user to a block that waits for input. His choices: stepbook detects only the prompts that turn the echo off, such as those of sudo, ssh and `read -s`; the block shows `waits for input, press i`, and stepbook rings the bell of its terminal once (spec 6.2). The detection of the prompts that keep the echo on goes to spec 17.

The plan, on the branch `input-alert`:

1. `feat`: the check of the terminal of each running block at each tick, the line of the block, and the bell, with the spec, the README and the changelog.
2. `feat`: `waits for input, press i` in the warning color.
3. `feat`: in a pane of herdr, a toast of herdr when a block starts to wait.
4. `refactor`: the changes of `/simplify`, before the review loop: the tick asks herdr for the toast, and the test of the toast checks only the arguments of its command.
5. `fix`: the rule of round 1 of the review loop: the echo off and the signal keys on, outside the alternate screen.
6. `fix`: the choices of round 2: two ticks in a row, and a bell only when the wait starts on the main screen.
7. `docs`: the limits that round 3 found, and a test of the note of a new run.
8. `fix`: the findings of round 4: glibc's `getpass`, and a test of output that leaves the alternate screen.

Checks:

- Before the code, a probe in Python: on a PTY master, `tcgetattr` gives the echo off and the line mode on during `read -s`, and the echo on during `read -p`. `/proc/<pid>/syscall` shows a `read` of fd 0 at both prompts; `wchan` shows `wait_woken` at both, so it cannot tell them apart.
- In tmux, with a `read -s` block: the line of the block shows `waits for input, press i`, and the output of stepbook holds one BEL, after the end of the synchronized update of the frame. The first try ran an old binary: the verify build of `cargo publish` had put into `target/debug` a binary built from `target/package/stepbook-0.1.1/src`, and `cargo build` took it as fresh, even after a `touch` of `src/main.rs`. `cargo clean -p stepbook` fixed it.

Kamal's checks, from `~/dev/claude/runbooks/2026-11-18-stepbook-input-alert-check.md`:

1. herdr 0.9.5 does not pass the bell of a pane to Ghostty: the workspace of Ghostty did not turn urgent.
2. `herdr notification show stepbook --body "hidden waits for input" --sound request`, run from a block, showed a desktop notification while the tab of stepbook was active. `herdr pane report-agent --state blocked` showed the pane in red in the sidebar of herdr.
3. Kamal's choices: in a pane of herdr, stepbook asks herdr for a toast once per wait, and keeps the bell for the other terminals. The red state of the sidebar would need a release at each end of a wait and at quit. The note takes the warning color.

herdr needs its server, so the test of the toast checks only the arguments of its command, and `.cargo/mutants.toml` excludes the mutant that skips the run of herdr. In tmux, with `HERDR_PANE_ID` set and a script named `herdr` first on the PATH, a `read -s` block made stepbook call the script once, with `notification show stepbook --body "login waits for input" --sound request`.

### Review loop

Round 1, with a code reviewer and a security reviewer, on 2026-11-19:

- The code reviewer found that the rule of the echo off and the line mode on misses sudo-rs, sudo with `pwfeedback`, and upstream sudo after 1.9.17p2: their prompt reads a key at a time, with the line mode off. Fedora's sudo 1.9.17p2 keeps the line mode, unless `pwfeedback` is set. Kamal chose the rule of the echo off and the signal keys on, outside the alternate screen. A probe in a PTY gave, for echo, line mode and signal keys: `read -s` and `getpass` off, on, on; `read -s -n1` and `less` off, off, on; `stty raw -echo` and vim off, off, off.
- Two nits fixed: a reason of the Decided table said that the bell works in each terminal, and a sentence of this section named a script that it no longer described.
- The security reviewer found that a herdr that hangs leaves one process per wait, which outlives stepbook. It is deferred: only a hung herdr server causes it, and a block can run herdr itself.

Round 2, on 2026-11-19:

- The code reviewer probed top and ffmpeg: both keep the echo off and the signal keys on, on the main screen, for their whole run. Kamal chose to count them, and the spec and the README say so.
- The code reviewer found that an ncurses program turns the echo off before it takes the alternate screen: for 3 to 7 ms with nano, and for a whole scan of `/proc` with htop. The security reviewer found that output that enters and leaves the alternate screen started a new wait at each cycle: 8 bells in 9 s for one prompt. Kamal chose two ticks in a row. A wait now follows only the settings of the terminal: the bell and the toast need the main screen when the wait starts, and later the alternate screen only hides the note.

Round 3, on 2026-11-19:

- The code reviewer found that a prompt that follows another program that hides input, within a tick, joins its wait and rings no bell, as `watch -g …; sudo …` does. Kamal chose to document it. A prompt behind a relay, such as `ssh -t` or `docker exec -it`, never counts: the relay keeps the terminal of the run raw. The spec and the README say so.
- Two nits fixed: a row of the Decided table did not say which row it replaced, and no test checked that a new run starts with no note.
- The security reviewer found nothing.

Round 4, on 2026-11-19:

- The code reviewer found that glibc's `getpass(3)`, which mount.cifs, mkpasswd, certtool and gnutls-cli use, turns the signal keys off and keeps the line mode: the rule of round 1 missed it, and the rule of the line mode had caught it. Claude chose the rule of the echo off, and the line mode or the signal keys on: a raw terminal, vim and the relays turn both off, so they still do not count. Kamal can still change this choice.
- The code reviewer found that no test caught the bug of round 2. A test now checks that output that enters and leaves the alternate screen starts no new wait. It fails when the wait depends on the alternate screen, as it did after round 1.
- Two nits fixed: a row of the Decided table named the wrong row, and a sentence of round 2 in this section left out the condition of the main screen.
- The security reviewer found that an empty or relative entry of the PATH makes stepbook find a `herdr` in its start directory. The lookup of bash does the same since milestone 2, so the fix of both is a change of spec 8.2, for Kamal to decide: a follow-up.

Round 5 found no blocker and no should-fix: the loop converged on 2026-11-19. Accepted findings per round: 1, 2, 2, 2, 0. Two nits are deferred:

- A block name that starts with `-` may make herdr reject its toast, if herdr parses its arguments with clap. One reviewer found clap 4.6.7 in the herdr binary, and others found a parser of its own. Kamal's check 2 below settled it: herdr takes such a body.
- The mutant that replaces `|` with `^` in `Run::hides_input` gives the same value: `.cargo/mutants.toml` excludes it.

The log of the loop, with its Decisions, Follow-ups and Nits deferred, is `~/.cache/stepbook-review/input-alert-review-loop-log.md`. A follow-up for Kamal: an empty or relative entry of the PATH makes stepbook find `herdr`, and `bash`, in its start directory (spec 8.2).

`cargo mutants` after the loop, on the diff of the branch: 30 mutants, 25 caught, 3 unviable, 2 timeouts, 0 missed, in 4 minutes. The 2 timeouts make `Shared::process` answer each read of the PTY, so a test hangs: the tests catch them. The check in tmux on the last commit: a `read -s` block shows the note, and stepbook calls a stand-in `herdr` once, with the expected arguments.

Kamal's checks after the loop, on 2026-11-19, from `~/dev/claude/runbooks/2026-11-19-stepbook-input-alert-checks.md`, with the binary of `main` in a pane of herdr:

1. A block with `sudo -k; sudo -v`, and a block named `-x` at a `read -s` prompt: each showed `waits for input, press i` in yellow, and the toast of herdr as a desktop notification, and the workspace of Ghostty turned urgent. The log of herdr shows each call of stepbook, about a second after the start of its block. With `[ui.toast] delivery = "system"`, the toast of herdr is the desktop notification: herdr then shows no toast in its own UI.
2. herdr 0.9.5 takes a body that starts with `-` after `--body`, and rejects `--body=<text>` with `unknown option`: herdr has a parser of its own. So a block named `-x` gets its toast, and the deferred nit of round 5 needs no change.

## Release 0.2.0

0.2.0 carries the input alert: a block that waits at a password prompt shows a note, and stepbook rings the bell, with a toast of herdr in a pane of herdr. It is a new feature, so the minor version goes up. The order is that of spec 14.4, with the 0.1.1 runbook as a model:

1. The branch `release-0.2.0`: the version, `CHANGELOG.md` and this section. CI passes on it once Kamal pushes it, then Claude merges it into `main`.
2. Kamal publishes the crate from `main`, pushes `main`, and waits for CI.
3. Kamal tags `v0.2.0`, and the release workflow builds the archives.
4. Checks: both archives pass the attestation check, mise installs 0.2.0 and it prints `stepbook 0.2.0`, crates.io has 0.2.0.

Kamal ran the release on 2026-11-19, from `~/dev/claude/runbooks/2026-11-19-stepbook-release-0.2.0.md`. Each block ended with rc=0:

- CI passed on the branch, then `cargo publish` put stepbook 0.2.0 on crates.io: 14 files.
- CI passed on `main` (27bff0e), then the tag `v0.2.0` started the release workflow: both musl builds took under 4 minutes. The release is immutable, and its notes come from `CHANGELOG.md`.
- Both archives pass the attestation check. `mise use -g github:KamalF/stepbook@0.2.0` installed a static, stripped binary that prints `stepbook 0.2.0`, and pins 0.2.0 in Kamal's global mise config. In the block, `command -v stepbook` still named 0.1.1: a block gets the PATH that stepbook had at its start. `mise which stepbook` names 0.2.0.

## Touch mode

On 2026-11-30, Kamal asked for a way to use stepbook on a phone, over SSH from a terminal such as Termux, where the keys of stepbook are slow to type. His choices: an option `--touch`, no app and no change to the extra keys of Termux; a tap selects a block and a double tap runs it; a bar of boxed buttons, 3 rows tall, since a row of the terminal is about 3 mm tall on a phone; and a line editor, which sends a whole line to the program at once (spec 7.5).

The plan, on the branch `touch`:

1. `feat`: `--touch` turns on the mouse reports; a tap selects a block, a double tap runs it, and the wheel scrolls.
2. `feat`: the button bar.
3. `feat`: the line editor.
4. `docs`: the README and the changelog.

Claude's choices, which Kamal can still change: no Reload button, since the watcher reloads the file on its own, and `ctrl-r` stays; the first tap does not scroll, so that the second tap of a double tap lands on the same block; the wheel scrolls by one row, and the selection follows only when its block leaves the view.

The 4 commits are done. Two more choices of Claude came with the code: while a question shows, a tap anywhere but on `Yes` answers no, and the wheel does nothing, since `y` shows the selected block before it runs the block of the question; in the full-screen view of a program on the alternate screen, a turn of the wheel sends `↑` or `↓`, as a terminal does without mouse reporting.

The check in tmux on 2026-11-30, at 50 by 20, with the mouse sequences of the SGR encoding sent as keys: tmux shows the modes 1000 and 1006 on, and no reports of motion. A double tap on a block ran it, and a second tap after 0.6 s did not. A password block showed `waits for input, press i`; `Input`, `Type` and the keys `abc` showed `TYPE  > ***`, and `Send` gave `got 3 chars`. A tap on `Quit` during the pause of the keys after the run did nothing. `Quit` then `Yes` quit, and tmux showed the mouse modes off. 27 turns of the wheel scrolled to the end of a longer runbook, and the selection followed to the last block.

`cargo mutants` on the diff of the branch: 178 mutants, 148 caught, 18 unviable, 12 missed. The misses got tests, or an exclusion with its reason in `.cargo/mutants.toml`: three mutants give the same behavior. A second run on the functions of the misses: 61 mutants, 58 caught, 2 unviable, and 1 more equivalent mutant, now excluded.

### Review loop

`/simplify` ran first, with 4 cleanup agents (977618e). Then 13 rounds, each with a code reviewer and a security reviewer, from 2026-11-30. Accepted blockers and should-fix per round: 5, 3, 3, 3, 3, 3, 2, 1, 1, 3, 1, 1, 0. After round 10, Kamal ruled that an edge case that hardly ever happens is no should-fix: a defect that needs an unlikely coincidence is a nit. Kamal paused the loop during round 13, and it resumed the same day.

What the rounds changed, in short:

- Questions: under a question, `No` takes the places of `Run` and `Quit`, with `Yes` between them, and a tap on `Yes` in the first second does nothing: three taps on `Run` ran a block twice.
- Taps: a tap waits for its frame and goes by the time that it came from the terminal. Guards drop a tap on the bar in the 400 ms after a tap or a swipe that changed the screen, any tap in the second after the first frame, a resize or a reload, a tap on a row whose block changed in the second before, and the second tap of a burst of taps less than 50 ms apart. A dropped tap that would have selected a block says `screen moved: tap again`. The guards and the pauses start when the frame that shows their cause leaves stepbook: on a slow link, the user acts on the frame before.
- The default mode: stepbook turns off at its start the mouse reports that an earlier program left on, and ignores the mouse. A pause of the keys covers the keys that came during it, even when a held frame makes stepbook take them later.
- The line editor, at Kamal's choices: it masks the line whenever the echo is off, raw mode included, for a password behind `ssh -t`; it drops a hidden line when the echo comes back on, on output of its program, or on Enter while output waits, then takes nothing until `Cancel`. A paste of several lines, with a control character, or past 4,095 bytes adds nothing.
- After the loop converged, one nit of round 13 got its fix: the full-screen view made every row of the document count as moved (2f8e87d).

Rejected: an automated test that the mouse reports go on only with `--touch` (spec 14.2: the check in tmux covers the code that touches the terminal). Follow-ups: Termux may not open its keyboard on a tap while stepbook takes the mouse (check 3 below); a paste from the keyboard of the phone may come as keys with `\r` between the lines; `Send` always adds a carriage return, which stays queued at a one-key prompt. Nits deferred: a double tap on a button by habit puts another button under the second tap, which runs nothing; a scrolled sidebar jumps under the finger; the guard of the bar drops a fast tap on `Run` with no notice; a tap that the row guard drops under another notification leaves no sign; if the run ends while the user writes a line, only the pause of 1 s guards the document from the rest of the line; stepbook quits on the press of a tap, so its release can reach the shell (check 6 below).

The full suite, on 16 threads, made `the_output_of_a_process_substitution_ends_before_the_run` fail in each run once the tests of touch mode came, while `main` passed under the same load: its bound became 1 s, the whole wait of the wrapper (dcb398c). It still fails now and then on a loaded host, and passes alone.

The log of the loop is `~/.cache/stepbook-review/touch-review-loop-log.md`.

`cargo mutants` after the loop, on the diff of the branch: 281 mutants, 239 caught, 33 unviable, 9 missed. The misses were bounds and directions that no test checked, and each got a test. A second run on the functions of the misses: 90 mutants, 84 caught, 6 unviable, 0 missed.

### The keyboard of the phone

Kamal ran the first checks on 2026-11-30, from `~/dev/claude/runbooks/2026-11-30-stepbook-touch-check.md`: the double tap ran `hello`, `password` sent 15 characters under the mask, and `name` sent its line. Check 3 failed: Termux opened no keyboard on a tap while stepbook took the mouse. Kamal chose that a tap on `Input`, `Type`, or `Output` on a running block gives the mouse to the terminal until the keyboard shows (branch `touch-keyboard`). In tmux, the mouse reports went off after `Input`, and came back with the first key.

On 2026-12-01, Kamal ran all the checks again with the first commit of `touch-keyboard` (48ed027), and each one passed. The log shows that the double tap ran `hello`, `password` sent 8 characters under the mask, and `name` sent its line. The review loop of the branch then added rules that no check on the phone covers yet: checks 8 and 9 below.

The review loop of the branch: `/simplify` first (44f55a4), then 3 rounds with a code reviewer, on 2026-12-01. Accepted blockers and should-fix per round: 3, 2, 0. The rounds added three rules. While the mouse is lent, `↑` and `↓` act as turns of the wheel, since Termux sends a swipe as arrows without mouse reports. stepbook lends the mouse only while the keyboard is not known to be up, at Kamal's choice. The hint lasts as long as the loan. Follow-up: when the keyboard hides in input mode, nothing lends the mouse again. Nits deferred: another notification during the loan replaces the hint for good; the mouse can stay lent for one more frame after a program leaves the alternate screen. The log of the loop is `~/.cache/stepbook-review/touch-keyboard-review-loop-log.md`.

The check in tmux on 2026-12-01, with `--touch`: the mouse modes 1000 and 1006 were on at the start, off after a tap on `Input`, still off after `↑` and `↓`, and on again after the first letter. The program got `abc` with no arrow, and the modes were off after stepbook quit.

`cargo mutants` on the diff of the branch: 31 mutants, 20 caught, 7 unviable, 1 timeout and 3 missed. Two misses got a test. The third, the switch of the mouse reports, got an exclusion: the check in tmux covers it. A second run on the functions of the misses: 8 mutants, 6 caught, 1 unviable, and 1 timeout, a hang that the tests catch.

On 2026-12-01, Kamal ran checks 3, 8 and 9 on the phone with 58231b8, from `~/dev/claude/runbooks/2026-12-01-stepbook-keyboard-check.md`, and each one passed. The log shows `got:word` after a swipe, with no arrow, and `got:''` after `Send` with the keyboard up. Kamal noted that the question of `Quit` shows `No`, `Yes`, `No`: spec 7.5 puts `No` at the places of `Run` and `Quit` on purpose.

### Kamal's manual checklist of touch mode

On the phone, in Termux, over SSH, with `stepbook --touch <runbook>`:

1. A tap selects a block, a double tap runs it, and a swipe scrolls the view.
2. The buttons are easy to hit at the font size of Termux.
3. While the keyboard is down, after a tap on `Input` or `Type`, the footer says `tap the screen to show the keyboard` until the keyboard shows, and the next tap opens it.
4. `Input`, `Type`, a line typed with the keyboard of the phone, then `Send`, at a `read -p` prompt and at a password prompt.
5. Does a long press still select text in Termux while stepbook takes the mouse?
6. After `Quit` and `Yes`, a tap in the shell no longer sends mouse sequences, and the prompt shows no stray `0;2;7m`: stepbook quits on the press of a tap, and the release could reach the shell.
7. Show or hide the keyboard, or turn the phone, then tap a block within a second: the footer says `screen moved: tap again`, and the next tap selects the block. The guards of the taps do not get in the way of a normal pace.
8. After `Input`, swipe over the output before you tap for the keyboard: the view scrolls, and no arrow reaches the program.
9. With the keyboard up, as after the last prompt, run a block that prompts, then tap `Input`, `Type`, and `Send` on an empty line: each tap acts at once, and no hint shows.

## Release 0.3.0

0.3.0 carries touch mode, with the keyboard of the phone. It is a new feature, so the minor version goes up. The order is that of spec 14.4, with the 0.2.0 runbook as a model:

1. The branch `release-0.3.0`: the version, `CHANGELOG.md` and this section. CI passes on it once Kamal pushes it, then Claude merges it into `main`.
2. Kamal publishes the crate from `main`, pushes `main`, and waits for CI.
3. Kamal tags `v0.3.0`, and the release workflow builds the archives.
4. Checks: both archives pass the attestation check, mise installs 0.3.0 and it prints `stepbook 0.3.0`, crates.io has 0.3.0.

Kamal ran the release on 2026-12-01, from `~/dev/claude/runbooks/2026-12-01-stepbook-release-0.3.0.md`. Each block ended with rc=0:

- CI passed on the branch, then `cargo publish` put stepbook 0.3.0 on crates.io: 14 files. A first run of `publish` came while CI still ran on the branch: the block stopped at its check of CI, and published nothing.
- CI passed on `main` (c36835a), then the tag `v0.3.0` started the release workflow: both musl builds took about 3 minutes. The release is immutable, and its notes come from `CHANGELOG.md`.
- Both archives pass the attestation check. `mise use -g github:KamalF/stepbook@0.3.0` installed a static, stripped binary that prints `stepbook 0.3.0`, and pins 0.3.0 in Kamal's global mise config.

## Shared log

On 2026-12-01, Kamal asked to install stepbook on kamai, and to give its master session a skill for runbooks. The master writes a runbook, Kamal runs it as `kamal`, and the master reads the log to react. stepbook makes the log 0600, and the homes on kamai are 0700, so the master could not read it. Kamal chose an option of stepbook over a launcher that would make the log first. The plan, on the branch `log-group`:

1. `feat`: `--shared-log` gives the log mode 0640, new or not (spec 12.1).
2. The release of 0.4.0: a new option is a new feature, so the minor version goes up. Done.
3. In anai, on the branch `runbooks` of `~/dev/claude/anai-runbooks` (63a4ee6): a role installs stepbook 0.4.0, a directory with a group of `master` and `kamal` holds the runbooks, and the master gets a skill for them.
4. Kamal runs `make check` and `make deploy`.

Step 1 is done (3b3b769, 3d0be5c). The review loop converged in one round, with a code reviewer and a security reviewer: 8 nits, and no blocker or should-fix. Deferred: the error of a log that does not open still advises `--no-log`, which `--shared-log` refuses; the usage line `[--log PATH | --no-log] [--shared-log]` suggests that `--no-log` and `--shared-log` go together; with `--log` into a directory that a group can write, a file of the user renamed to the log gets 0640. `cargo mutants` on the diff: 5 mutants, 2 caught, 3 unviable. The log of the loop is `~/.cache/stepbook-review/log-group-review-loop-log.md`.

Steps 3 and 4 are done. Kamal deployed anai 976245e on kamai on 2026-12-01, from `~/dev/claude/runbooks/2026-12-01-anai-runbooks-deploy.md`: stepbook 0.4.0 is in `/usr/local/bin`, `/srv/anai/runbooks` belongs to `root:anai-runbooks` with mode 3770, and the master has the skill `runbook`. The master session got the group only after a restart of the systemd user manager of `master`: herdr and the sessions inherit its groups, and it had run since Nov 2. anai 71db32e says so in its `docs/runbooks.md`.

## Release 0.4.0

0.4.0 carries `--shared-log`, for the runbooks of the master session on kamai. The order is that of 0.3.0, with its runbook as a model, and the `publish` block runs only after `push-branch` ends.

Kamal ran the release on 2026-12-01, from `~/dev/claude/runbooks/2026-12-01-stepbook-release-0.4.0.md`. Each block ended with rc=0: CI passed on the branch and on `main` (8727426), `cargo publish` put 0.4.0 on crates.io, the release is immutable, both archives pass the attestation check, and mise installed 0.4.0, which it pins in Kamal's global config. The SHA-256 of the archives: `c801a587…6106` for x86_64, `07043311…d2fb` for aarch64. The role `stepbook` of anai pins them.

## Next

v1 is done. What comes next is Kamal's choice: the ideas of spec 17, the follow-ups of milestone 5 (two of them are choices for Kamal), and the open points below.

1. After 2026-12-02, `mise use -g github:KamalF/stepbook@latest`, if Kamal wants mise to follow new releases: the release of 0.4.0 pins 0.4.0 in his global config.
2. The removal of the upmd left outside the mise config, if Kamal wants it: `cargo uninstall upmd`, `mise uninstall github:rezigned/upmd`.

## Open points

- Follow-ups of the review loop of milestone 4: invisible format characters (U+200B, the bidi controls) reach the log, where a human could take a forged line for an END line; a hung network mount can still block the read of a reload on the main thread; an existing log keeps its mode, such as 0644 from the old tee header; a reload shifts the `#<n>` labels, so two open sections can share a name; a block with the old logging header writes raw output into the same log, and one NUL makes `rg` in watch.sh skip the whole file (`rg -a` would fix it; milestone 5 drops the header).

- Follow-ups of the review of the output shade: no test covers the shade of the output under the selected block; `read_until` and `until_full_rows` are two wait loops of the tests, and a `read_until` that polls would make the second a one-line wrapper.
- Follow-ups of the review loop of milestone 3: the input channel of a run holds up to 256 writes, pastes included, while a program reads no input; the full-screen view of an ended block makes the spans of its whole scrollback when it opens, 380 ms with crafted output that changes color on each cell at 180 columns; the answer to DSR 6 ignores origin mode, which vt100 does not expose.
- Follow-ups of the review loop: bash highlighting takes 0.1 to 0.2 s before the first frame on the largest runbook (syntect's onig backend, or highlighting on first view, would be faster: a choice for Kamal). Terminals that apply the bidi algorithm on their own (VTE, Konsole) can still reorder code with right-to-left letters. Ghostty does not.
- `run::tests::a_program_gets_the_position_of_its_cursor_from_the_terminal` failed under load too, once, during milestone 4, and passed alone.
- `run::tests::trap_keeps_its_other_forms` fails now and then in the full suite under load: the bare `trap` of the run also lists `trap -- '' SIGTSTP`, `SIGTTIN` and `SIGTTOU`, so the wrapper ran with them ignored. bash lists a signal so when it was ignored at its start. The test process ignores only SIGPIPE (its SigIgn is 0x1000), and stepbook never touches these signals, so the cause is still open. `main` fails the same way (checked on 2026-11-18), and the test passes alone.
- `the_output_of_a_process_substitution_ends_before_the_run` fails its bound under heavy load (900 ms until 2026-11-30, now 1 s, the whole wait of the wrapper), such as two test suites at once: the reader of the run parses 20,000 lines of output in a debug build, and tee waits on the PTY. It did so before the last changes of milestone 2 too (checked on c7e5ca9, 2026-11-11). A single suite passes. On 2026-11-19, in Claude's sandbox, it failed in most full runs at a load of 4 to 9, on `main` too (4 of 6 runs), and passed alone; CI passed on `main`.
- Claude drives stepbook in tmux from the sandbox with `scripts/tui.sh` and one steps file per check: it starts tmux, sends the keys and captures the pane. The sandbox stops the tmux server when a command ends. Checked on 2026-11-09.
