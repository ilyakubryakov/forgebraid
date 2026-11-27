use std::thread;

use tokio::sync::oneshot;

pub async fn run<T, F>(operation: &'static str, work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (send, receive) = oneshot::channel();
    // The window can exit while a synchronous core call is still running.
    thread::Builder::new()
        .name(format!("forgebraid-{operation}"))
        .spawn(move || {
            let _ = send.send(work());
        })
        .map_err(|error| format!("Could not start {operation}: {error}"))?;
    receive
        .await
        .map_err(|_| format!("{operation} worker stopped unexpectedly."))
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_running_worker_does_not_delay_process_exit() {
        const CHILD: &str = "FORGEBRAID_TEST_DETACHED_WORKER";
        if std::env::var_os(CHILD).is_some() {
            let (started, running) = oneshot::channel();
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .build()
                .unwrap();
            runtime.block_on(async {
                tokio::spawn(run("test", move || {
                    started.send(()).unwrap();
                    thread::sleep(Duration::from_secs(30));
                }));
                running.await.unwrap();
            });
            drop(runtime);
            return;
        }

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "worker::tests::a_running_worker_does_not_delay_process_exit",
            ])
            .env(CHILD, "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("Process stayed alive with a scan worker running");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
