//! `meadow-fmt`: Meadow's formatter on its own, for a machine that wants it
//! without the rest of the toolchain, as `meadowup install meadow-fmt` puts
//! it there.
//!
//! It is `meadow fmt` and nothing else: the same arguments, parsed by the
//! same [`meadow_fmt::cli::Args`] and run by the same [`meadow_fmt::cli::run`].
//! It links the formatter and the lexer it checks its work with, and none of
//! the compiler past that.

use clap::Parser;

/// Format Meadow sources in place, as `meadow fmt` does.
///
/// With `--check`, nothing is written: the files that would change are
/// listed, and the exit status is 1 if there is one.
#[derive(Parser, Debug)]
#[command(name = "meadow-fmt", version)]
struct Cli {
    #[command(flatten)]
    args: meadow_fmt::cli::Args,
}

/// The stack the formatter runs on, as `meadow`'s whole command does (its
/// `cli::STACK`): the printer recurses through a file's brackets, and a main
/// thread's stack is 1 MB on Windows. Address space reserved, and committed
/// only as deep as a file needs.
const STACK: usize = 256 << 20;

fn main() {
    let cli = Cli::parse();
    let run = std::thread::Builder::new()
        .name("meadow-fmt".into())
        .stack_size(STACK)
        .spawn(move || meadow_fmt::cli::run(cli.args))
        .expect("the formatter's thread starts");
    // A panic has said what it was already; the exit status is Rust's own.
    std::process::exit(run.join().unwrap_or(101));
}
