use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::HostProfile;

pub fn run_cmd_with_timeout(
    program: &str,
    args: &[String],
    limit: Duration,
) -> Result<(bool, Vec<u8>, Vec<u8>), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_t = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = out_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let err_t = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut p) = err_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = out_t.join().unwrap_or_default();
                let stderr = err_t.join().unwrap_or_default();
                return Ok((status.success(), stdout, stderr));
            }
            Ok(None) => {
                if start.elapsed() >= limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("timeout".to_string());
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    }
}

pub fn run_ssh(
    host: &HostProfile,
    remote_cmd: &str,
    timeout_sec: u64,
    channel: &str,
) -> Result<String, String> {
    let mut args = host.ssh_args(Some(timeout_sec), channel);
    args.push(host.wrap_remote_cmd(remote_cmd, false));
    let (ok, stdout, stderr) =
        run_cmd_with_timeout("ssh", &args, Duration::from_secs(timeout_sec + 5))?;
    if ok {
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    } else {
        let err_s = String::from_utf8_lossy(&stderr);
        let msg = err_s
            .lines()
            .last()
            .unwrap_or("ssh failed")
            .trim()
            .to_string();
        Err(msg)
    }
}
