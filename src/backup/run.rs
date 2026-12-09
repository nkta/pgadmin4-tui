//! Exécution asynchrone (pg_dump, pg_restore, pg_dumpall).

use super::*;

// ---------- Exécution asynchrone ----------

#[derive(Debug, Clone)]
pub(super) struct LogLine {
    pub(super) text: String,
    pub(super) is_err: bool,
}

#[derive(Debug, Clone)]
pub(super) struct RunSummary {
    pub(super) success: bool,
    pub(super) cancelled: bool,
    pub(super) exit_code: Option<i32>,
    pub(super) spawn_error: Option<String>,
    pub(super) duration: Duration,
    pub(super) file_size: Option<FileSizeInfo>,
    pub(super) errors: Vec<String>,
}

pub(super) enum ProcEvent {
    Line(LogLine),
    Done(RunSummary),
}

pub(super) fn spawn_process(
    rt: &Runtime,
    spec: CommandSpec,
    resolved_path: PathBuf,
) -> (Receiver<ProcEvent>, oneshot::Sender<()>) {
    let (tx, rx) = channel();
    let (cancel_tx, mut cancel_rx) = oneshot::channel();

    rt.spawn(async move {
        let started = Instant::now();
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("Impossible de lancer {} : {e}", spec.program.display());
                let _ = tx.send(ProcEvent::Line(LogLine { text: msg.clone(), is_err: true }));
                let _ = tx.send(ProcEvent::Done(RunSummary {
                    success: false,
                    cancelled: false,
                    exit_code: None,
                    spawn_error: Some(msg.clone()),
                    duration: started.elapsed(),
                    file_size: measure_path_size(&resolved_path),
                    errors: vec![msg],
                }));
                return;
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let tx_out = tx.clone();
        let out_task = tokio::spawn(async move {
            let mut collected_err = Vec::new();
            let mut tail = Vec::new();
            if let Some(stream) = stdout {
                read_stream_lines(stream, false, &tx_out, &mut collected_err, &mut tail).await;
            }
            (collected_err, tail)
        });

        let tx_err = tx.clone();
        let err_task = tokio::spawn(async move {
            let mut collected_err = Vec::new();
            let mut tail = Vec::new();
            if let Some(stream) = stderr {
                read_stream_lines(stream, true, &tx_err, &mut collected_err, &mut tail).await;
            }
            (collected_err, tail)
        });

        let (wait_res, cancelled) = tokio::select! {
            res = child.wait() => (res, false),
            _ = &mut cancel_rx => {
                let _ = child.kill().await;
                let res = child.wait().await;
                (res, true)
            }
        };

        let (out_errs, out_tail) = if cancelled {
            out_task.abort();
            (Vec::new(), Vec::new())
        } else {
            out_task.await.unwrap_or_default()
        };
        let (err_errs, err_tail) = if cancelled {
            err_task.abort();
            (Vec::new(), Vec::new())
        } else {
            err_task.await.unwrap_or_default()
        };

        let duration = started.elapsed();
        let file_size = measure_path_size(&resolved_path);

        let (success, exit_code, spawn_error) = match wait_res {
            Ok(status) => (!cancelled && status.success(), status.code(), None),
            Err(e) => (false, None, Some(format!("Erreur d'attente du processus : {e}"))),
        };

        let mut errors = Vec::new();
        errors.extend(err_errs);
        errors.extend(out_errs);
        if let Some(se) = &spawn_error {
            errors.push(se.clone());
        }
        if !success && !cancelled && errors.is_empty() {
            let fallback = if !err_tail.is_empty() { err_tail } else { out_tail };
            errors.extend(fallback);
        }
        if errors.len() > MAX_SUMMARY_ERRORS {
            let start = errors.len() - MAX_SUMMARY_ERRORS;
            errors.drain(..start);
        }

        let _ = tx.send(ProcEvent::Done(RunSummary {
            success,
            cancelled,
            exit_code,
            spawn_error,
            duration,
            file_size,
            errors,
        }));
    });

    (rx, cancel_tx)
}

pub(super) async fn read_stream_lines<R: tokio::io::AsyncRead + Unpin>(
    stream: R,
    is_err: bool,
    tx: &std::sync::mpsc::Sender<ProcEvent>,
    collected_err: &mut Vec<String>,
    tail: &mut Vec<String>,
) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => break,
            Ok(_) => {
                while matches!(buf.last(), Some(b'\n' | b'\r')) {
                    buf.pop();
                }
                let text = String::from_utf8_lossy(&buf).into_owned();
                if is_error_line(&text) {
                    collected_err.push(text.clone());
                    if collected_err.len() > MAX_SUMMARY_ERRORS {
                        collected_err.remove(0);
                    }
                }
                if !text.trim().is_empty() {
                    tail.push(text.clone());
                    if tail.len() > 5 {
                        tail.remove(0);
                    }
                }
                let _ = tx.send(ProcEvent::Line(LogLine { text, is_err }));
            }
            Err(_) => break,
        }
    }
}
