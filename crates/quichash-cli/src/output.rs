//! Terminal output that cannot panic.
//!
//! Rust ignores `SIGPIPE`, so writing to a closed pipe (`quichash … | head`)
//! returns an error, and `println!` turns that error into a panic. These
//! helpers end the process quietly instead, as a Unix filter killed by
//! `SIGPIPE` would, and report any other write failure as an error.

use std::fmt;
use std::io::{self, Write};

/// Write formatted text to standard output, or exit if that is impossible.
pub fn stdout(arguments: fmt::Arguments<'_>) {
    let mut handle = io::stdout().lock();
    if let Err(error) = handle.write_fmt(arguments).and_then(|()| handle.flush()) {
        drop(handle);
        exit_after_output_error(&error);
    }
}

/// Write formatted text to standard error, ignoring failures: there is no
/// better place left to report them.
pub fn stderr(arguments: fmt::Arguments<'_>) {
    let _ = io::stderr().lock().write_fmt(arguments);
}

/// End the process after standard output failed.
pub fn exit_after_output_error(error: &io::Error) -> ! {
    if error.kind() == io::ErrorKind::BrokenPipe {
        // The reader has gone away; nothing more can be shown to it.
        std::process::exit(0);
    }
    stderr(format_args!(
        "Error: cannot write to standard output: {error}\n"
    ));
    std::process::exit(1);
}

/// `print!` replacement backed by [`stdout`].
macro_rules! out {
    ($($argument:tt)*) => {
        $crate::output::stdout(format_args!($($argument)*))
    };
}

/// `println!` replacement backed by [`stdout`].
macro_rules! outln {
    () => {
        $crate::output::stdout(format_args!("\n"))
    };
    ($($argument:tt)*) => {
        $crate::output::stdout(format_args!("{}\n", format_args!($($argument)*)))
    };
}

/// `eprintln!` replacement backed by [`stderr`].
macro_rules! errln {
    ($($argument:tt)*) => {
        $crate::output::stderr(format_args!("{}\n", format_args!($($argument)*)))
    };
}
