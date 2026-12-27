//! `delta tui filter`, which `Δ` in a finder's command line stands for.

use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use crate::{Res, error::Error};

/// Print the lines of `input`, as a finder in `dir` would read them, that `terms` keep, in the
/// order a finder lists them; whether any is kept.
pub(crate) fn run(
    exact: bool,
    terms: &[String],
    mut input: impl Read,
    mut output: impl Write,
    dir: &Path,
) -> Res<bool> {
    let mut bytes = vec![];
    input
        .read_to_end(&mut bytes)
        .map_err(Error::ReadPipedInput)?;
    let kept = super::list::kept(
        &String::from_utf8_lossy(&bytes),
        &terms.join(" "),
        exact,
        dir,
    );
    for line in &kept {
        match writeln!(output, "{line}") {
            Ok(()) => {}
            // What reads the output, as `head` does, has stopped reading it.
            Err(error) if error.kind() == ErrorKind::BrokenPipe => break,
            Err(error) => return Err(Error::Term(error)),
        }
    }
    Ok(!kept.is_empty())
}
