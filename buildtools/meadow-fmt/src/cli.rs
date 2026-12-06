//! The command line of `meadow fmt`, and of the `meadow-fmt` binary, which is
//! the same command on its own.
//!
//! Both parse [`Args`] and hand it to [`run`]: `meadow` as the arguments of
//! its `fmt` subcommand, `meadow-fmt` as the whole of its own. So the two
//! take the same flags, write the same files and say the same things, and
//! a change to one is a change to both.

use crate::files;
use std::path::PathBuf;

// What `meadow fmt` and `meadow-fmt` are told. Not a doc comment: clap would
// take one for the command's description, which is each command's own.
#[derive(clap::Args, Debug, Clone)]
pub struct Args {
    /// Files or directories to format. Defaults to the current directory.
    pub paths: Vec<PathBuf>,
    /// List the files that would change and exit 1, without writing.
    #[arg(long)]
    pub check: bool,
    /// Write the result to stdout instead of back to the file.
    #[arg(long)]
    pub stdout: bool,
    /// How many characters a line may be: what fits is put on one line,
    /// and what does not is cut at its outermost joint. A string or a
    /// comment is never cut. `0` only indents: no token leaves its line.
    /// 100 unless it is given, as rustfmt has it.
    #[arg(long, value_name = "COLUMNS", default_value_t = crate::WIDTH)]
    pub width: usize,
}

/// Formats what `args` name, and returns the status to exit with: 0, or 1
/// for an error, which has been printed, or under `--check` for a file that
/// is not formatted.
pub fn run(args: Args) -> i32 {
    let Args {
        paths,
        check,
        stdout,
        width,
    } = args;
    let paths = if paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        paths
    };
    match files::run(&files::Options {
        paths,
        check,
        stdout,
        width: (width > 0).then_some(width),
    }) {
        // `--check` is for CI: a file that needs formatting is a failure.
        Ok(changed) if check && changed > 0 => 1,
        Ok(_) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}
