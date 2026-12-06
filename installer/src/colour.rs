//! Whether to colour what is written, decided once and the same way
//! everywhere in meadowup: the lines it says as it works ([`crate::ui`]) and
//! the TUI's window ([`crate::tui`]).
//!
//! The rule is the one `meadow`'s REPL follows, in the same order:
//!
//! 1. `NO_COLOR`, set to anything but nothing or `0`, turns colour off,
//!    whatever else is set.
//! 2. `CLICOLOR_FORCE`, set likewise, turns it on, even into a pipe.
//! 3. Otherwise colour is wanted only on a terminal, and not where `TERM`
//!    is `dumb`, which draws escapes as text, nor where `CLICOLOR` is `0`.
//!
//! On Windows, a console that cannot be told to read escapes -- one from
//! before Windows 10 -- gets none: the REPL's `yansi` turns the console's
//! escape processing on in the same way, and stays plain where it cannot.

use std::ffi::OsString;
use std::io::IsTerminal;
use std::sync::OnceLock;

/// A `NO_COLOR`-style flag: present, not empty, and not `0`.
fn flag(value: Option<OsString>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

/// Whether colour is wanted on a stream, `terminal` saying whether it is a
/// terminal, with `var` reading the environment.
pub fn wanted(var: &dyn Fn(&str) -> Option<OsString>, terminal: bool) -> bool {
    if flag(var("NO_COLOR")) {
        return false;
    }
    if flag(var("CLICOLOR_FORCE")) {
        return true;
    }
    terminal && !dumb(var) && var("CLICOLOR").is_none_or(|v| v != "0")
}

/// Whether `TERM` says the terminal cannot draw: `dumb`, as Emacs' shell
/// and some editors' terminals set it.
pub fn dumb(var: &dyn Fn(&str) -> Option<OsString>) -> bool {
    var("TERM").is_some_and(|t| t == "dumb")
}

/// Whether a window can be drawn: input and output are both a terminal, and
/// it is not a dumb one.
pub fn drawable(var: &dyn Fn(&str) -> Option<OsString>, stdin: bool, stdout: bool) -> bool {
    stdin && stdout && !dumb(var)
}

fn env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// Whether to colour what is written to stderr, where meadowup says what it
/// is doing.
pub fn stderr() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| wanted(&env, std::io::stderr().is_terminal()) && escapes())
}

/// Whether to colour the TUI, drawn on stdout. The window is drawn through
/// crossterm, which speaks to an old Windows console itself.
pub fn window() -> bool {
    wanted(&env, std::io::stdout().is_terminal())
}

/// Whether the console reads escapes: always but on Windows, where its
/// escape processing is turned on if it is not, and an old console that
/// will not have it is answered `false`.
#[cfg(windows)]
fn escapes() -> bool {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE,
        SetConsoleMode,
    };
    unsafe {
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        let mut mode = 0u32;
        if GetConsoleMode(handle, &mut mode) == 0 {
            // Not a console: a terminal that is a pipe, as MSYS' is, reads
            // escapes itself.
            return true;
        }
        mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
            || SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(not(windows))]
fn escapes() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An environment of `vars` alone.
    fn with<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn a_terminal_is_coloured_and_anything_else_is_not() {
        assert!(wanted(&with(&[]), true));
        assert!(!wanted(&with(&[]), false));
        assert!(wanted(&with(&[("TERM", "xterm-256color")]), true));
    }

    #[test]
    fn no_color_turns_colour_off_whatever_else_is_set() {
        assert!(!wanted(&with(&[("NO_COLOR", "1")]), true));
        assert!(!wanted(&with(&[("NO_COLOR", "yes")]), true));
        assert!(!wanted(
            &with(&[("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")]),
            true
        ));
        // Set to nothing, or to `0`, it is not set, as the REPL reads it.
        assert!(wanted(&with(&[("NO_COLOR", "")]), true));
        assert!(wanted(&with(&[("NO_COLOR", "0")]), true));
    }

    #[test]
    fn a_dumb_terminal_is_not_coloured_nor_drawn_in() {
        assert!(!wanted(&with(&[("TERM", "dumb")]), true));
        assert!(!drawable(&with(&[("TERM", "dumb")]), true, true));
        assert!(drawable(&with(&[("TERM", "xterm")]), true, true));
    }

    #[test]
    fn output_that_is_not_a_terminal_is_not_drawn_in() {
        assert!(!drawable(&with(&[]), true, false));
        assert!(!drawable(&with(&[]), false, true));
        assert!(drawable(&with(&[]), true, true));
    }

    #[test]
    fn clicolor_force_colours_a_pipe_and_clicolor_0_a_terminal_not() {
        assert!(wanted(&with(&[("CLICOLOR_FORCE", "1")]), false));
        assert!(!wanted(&with(&[("CLICOLOR_FORCE", "0")]), false));
        assert!(!wanted(&with(&[("CLICOLOR", "0")]), true));
        assert!(wanted(&with(&[("CLICOLOR", "1")]), true));
    }
}
