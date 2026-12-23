use crate::CancelToken;
use std::{ffi::OsString, io, path::PathBuf, process::ExitStatus, time::Duration};

pub struct CommandSpec {
    pub program: PathBuf,
    pub directory: PathBuf,
    pub arguments: Vec<OsString>,
    pub stdin: Option<Vec<u8>>,
    pub environment: Vec<(OsString, OsString)>,
    pub strip_environment_prefix: &'static str,
    pub timeout: Duration,
    pub output_limit: usize,
    pub diagnostic_limit: usize,
    /// Frames NUL-terminated stdout while the pipe is drained.
    pub nul_output: bool,
}

pub struct CommandOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub record_ends: Option<Vec<usize>>,
}

impl CommandOutput {
    pub fn nul_records(&self) -> Option<impl Iterator<Item = &[u8]>> {
        let ends = self.record_ends.as_ref()?;
        if ends.last().map_or(0, |end| end + 1) != self.stdout.len() {
            return None;
        }
        let mut start = 0;
        Some(ends.iter().map(move |&end| {
            let record = &self.stdout[start..end];
            start = end + 1;
            record
        }))
    }
}

#[derive(Debug)]
pub enum ProcessError {
    Spawn(io::Error),
    Io(io::Error),
    Cancelled,
    Timeout,
    OutputLimit,
}

impl From<io::Error> for ProcessError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub trait ProcessExecutor: Send + Sync {
    fn run(&self, spec: &CommandSpec, cancel: &CancelToken) -> Result<CommandOutput, ProcessError>;

    fn run_with_diagnostics(
        &self,
        spec: &CommandSpec,
        cancel: &CancelToken,
        _observe: &mut (dyn FnMut(&[u8]) + Send),
    ) -> Result<CommandOutput, ProcessError> {
        self.run(spec, cancel)
    }

    /// Hands stdout over as it arrives instead of collecting it: `output_limit` does not apply,
    /// and `timeout` is how long the command may stay silent. Ends the command when `receive`
    /// returns false.
    fn run_streaming(
        &self,
        spec: &CommandSpec,
        cancel: &CancelToken,
        receive: &mut (dyn FnMut(&[u8]) -> bool + Send),
    ) -> Result<CommandOutput, ProcessError> {
        let output = self.run(spec, cancel)?;
        receive(&output.stdout);
        Ok(output)
    }

    fn run_with_input_gate(
        &self,
        _spec: &CommandSpec,
        _cancel: &CancelToken,
        _gate: InputGate<'_>,
    ) -> Result<CommandOutput, ProcessError> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Interactive command input is unavailable.",
        )
        .into())
    }
}

/// Write the final input only after stdout begins with the expected acknowledgment.
pub struct InputGate<'a> {
    pub acknowledgment: &'a [u8],
    pub finish: &'a mut (dyn FnMut() -> &'static [u8] + Send),
}
