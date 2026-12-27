//! `delta tui filter`, which `Δ` in a finder's command line stands for.

use std::io::{Read, Write};
use std::path::Path;

use crate::Res;

/// Print the lines of `input`, as a finder in `dir` would read them, that `terms` keep, in the
/// order a finder lists them; whether any is kept.
pub(crate) fn run(
    _exact: bool,
    _terms: &[String],
    _input: impl Read,
    _output: impl Write,
    _dir: &Path,
) -> Res<bool> {
    todo!()
}
