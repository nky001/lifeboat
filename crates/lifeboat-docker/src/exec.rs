//! `docker exec` with streamed input and output.

use std::path::Path;

use bollard::container::LogOutput;
use bollard::exec::{CreateExecOptions, StartExecOptions, StartExecResults};
use futures_util::StreamExt;
use lifeboat_core::runtime::{ExecInput, ExecOutput, ExecRequest, RuntimeError, RuntimeResult};
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::DockerRuntime;
use crate::error::failed;

const OPERATION: &str = "exec";

fn io(error: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::Io {
        operation: OPERATION,
        message: error.to_string(),
    }
}

/// Creates a new file readable only by the current user. Refuses to overwrite,
/// so a planted file or symlink is never written through.
async fn create_private(path: &Path) -> RuntimeResult<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path).await.map_err(io)
}

fn append_bounded(buffer: &mut Vec<u8>, chunk: &[u8], limit: usize, truncated: &mut bool) {
    let room = limit.saturating_sub(buffer.len());
    if chunk.len() > room {
        *truncated = true;
    }
    buffer.extend_from_slice(&chunk[..chunk.len().min(room)]);
}

fn end_at_line_break(buffer: &mut Vec<u8>) {
    let end = buffer
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    buffer.truncate(end);
}

async fn feed(input: ExecInput, mut sink: impl AsyncWrite + Unpin) -> std::io::Result<()> {
    match input {
        ExecInput::None => {}
        ExecInput::Bytes(bytes) => sink.write_all(&bytes).await?,
        ExecInput::File(path) => {
            let mut file = tokio::fs::File::open(path).await?;
            tokio::io::copy(&mut file, &mut sink).await?;
        }
    }
    sink.flush().await?;
    sink.shutdown().await
}

impl DockerRuntime {
    pub(crate) async fn run_exec(
        &self,
        container: &str,
        request: ExecRequest,
    ) -> RuntimeResult<ExecOutput> {
        let timeout = request.timeout;
        tokio::time::timeout(timeout, self.drive_exec(container, request))
            .await
            .map_err(|_| RuntimeError::Failed {
                operation: OPERATION,
                message: format!("command did not finish within {}s", timeout.as_secs()),
            })?
    }

    async fn drive_exec(&self, container: &str, request: ExecRequest) -> RuntimeResult<ExecOutput> {
        let has_input = !matches!(request.stdin, ExecInput::None);
        let created = self
            .docker
            .create_exec(
                container,
                CreateExecOptions {
                    cmd: Some(request.command),
                    env: (!request.env.is_empty()).then_some(request.env),
                    user: request.user,
                    attach_stdin: Some(has_input),
                    attach_stdout: Some(true),
                    attach_stderr: Some(true),
                    ..Default::default()
                },
            )
            .await
            .map_err(failed(OPERATION))?;
        let started = self
            .docker
            .start_exec(
                &created.id,
                Some(StartExecOptions {
                    output_capacity: Some(64 * 1024),
                    ..Default::default()
                }),
            )
            .await
            .map_err(failed(OPERATION))?;
        let StartExecResults::Attached { mut output, input } = started else {
            return Err(RuntimeError::Failed {
                operation: OPERATION,
                message: "engine detached unexpectedly".into(),
            });
        };

        let mut file = match &request.stdout_file {
            Some(path) => Some(create_private(path).await?),
            None => None,
        };

        let mut result = ExecOutput::default();
        let limit = request.capture_limit;
        let stdin = request.stdin;
        // Input and output progress together; doing one after the other deadlocks
        // once either pipe buffer fills.
        let write = async {
            if has_input {
                feed(stdin, input).await
            } else {
                drop(input);
                Ok(())
            }
        };
        let read = async {
            while let Some(frame) = output.next().await {
                match frame.map_err(failed(OPERATION))? {
                    LogOutput::StdOut { message } | LogOutput::Console { message } => {
                        match file.as_mut() {
                            Some(file) => file.write_all(&message).await.map_err(io)?,
                            None => append_bounded(
                                &mut result.stdout,
                                &message,
                                limit,
                                &mut result.truncated,
                            ),
                        }
                    }
                    LogOutput::StdErr { message } => {
                        append_bounded(&mut result.stderr, &message, limit, &mut result.truncated)
                    }
                    LogOutput::StdIn { .. } => {}
                }
            }
            if let Some(file) = file.as_mut() {
                file.flush().await.map_err(io)?;
                file.sync_all().await.map_err(io)?;
            }
            Ok::<(), RuntimeError>(())
        };
        let (written, read) = tokio::join!(write, read);
        read?;
        if result.truncated {
            // As for logs: a cut line could expose part of a secret.
            end_at_line_break(&mut result.stderr);
        }
        result.exit_code = self.exec_exit_code(&created.id).await?;
        // A command may exit without draining its input; that only matters when
        // the command also claims success.
        if let Err(error) = written
            && result.exit_code == 0
        {
            return Err(io(format!("could not send all input: {error}")));
        }
        Ok(result)
    }

    async fn exec_exit_code(&self, exec_id: &str) -> RuntimeResult<i64> {
        // The output stream can close a moment before the exit code is recorded.
        for _ in 0..50 {
            let inspect = self
                .docker
                .inspect_exec(exec_id)
                .await
                .map_err(failed(OPERATION))?;
            if inspect.running != Some(true)
                && let Some(code) = inspect.exit_code
            {
                return Ok(code);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Err(RuntimeError::Failed {
            operation: OPERATION,
            message: "the engine never reported an exit code".into(),
        })
    }
}
