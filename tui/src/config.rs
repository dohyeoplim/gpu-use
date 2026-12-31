use std::collections::BTreeMap;
use std::env;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct HostProfile {
    pub alias: String,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub ssh_user: String,
    pub ssh_key: String,
    pub docker_container: String,
    pub max_gpus: usize,
    pub ephemeral: bool,
}

impl HostProfile {
    pub fn ssh_target(&self) -> String {
        if self.ssh_user.is_empty() {
            self.ssh_host.clone()
        } else {
            format!("{}@{}", self.ssh_user, self.ssh_host)
        }
    }

    pub fn ssh_args(&self, timeout_sec: Option<u64>, channel: &str) -> Vec<String> {
        let mut args = Vec::new();
        let mux_dir = mux_socket_dir();
        let mux_path = mux_dir.join(format!("{channel}_%C"));
        args.push("-o".to_string());
        args.push("ControlMaster=auto".to_string());
        args.push("-o".to_string());
        args.push("ControlPersist=90".to_string());
        args.push("-o".to_string());
        args.push(format!("ControlPath={}", mux_path.display()));
        args.push("-o".to_string());
        args.push("ServerAliveInterval=5".to_string());
        args.push("-o".to_string());
        args.push("ServerAliveCountMax=2".to_string());
        if let Some(t) = timeout_sec {
            args.push("-o".to_string());
            args.push(format!("ConnectTimeout={t}"));
            args.push("-o".to_string());
            args.push("BatchMode=yes".to_string());
        }
        if self.ephemeral {
            let kh = env::var("RUNPOD_KNOWN_HOSTS")
                .unwrap_or_else(|_| "/tmp/runpod_known_hosts".to_string());
            args.push("-o".to_string());
            args.push("StrictHostKeyChecking=accept-new".to_string());
            args.push("-o".to_string());
            args.push(format!("UserKnownHostsFile={kh}"));
        }
        if self.ssh_port > 0 {
            args.push("-p".to_string());
            args.push(self.ssh_port.to_string());
        }
        if !self.ssh_key.is_empty() {
            args.push("-i".to_string());
            args.push(expand_tilde(&self.ssh_key));
        }
        args.push(self.ssh_target());
        args
    }

    pub fn wrap_remote_cmd(&self, cmd: &str, interactive: bool) -> String {
        if self.docker_container.is_empty() {
            cmd.to_string()
        } else {
            let flag = if interactive { "-it" } else { "-i" };
            format!(
                "docker exec {} {} bash -lc {}",
                flag,
                shell_quote(&self.docker_container),
                shell_quote(cmd)
            )
        }
    }
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

pub fn mux_socket_dir() -> PathBuf {
    // Keep socket path short (< 104 bytes macOS sun_path limit after %C 40-char hash expansion).
    let dir = PathBuf::from(format!("/tmp/gtui_{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    dir
}

fn expand_tilde(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = env::var("HOME") {
            return format!("{home}/{rest}");
        }
    }
    path.to_string()
}

pub fn resolve_gpu_use_root() -> PathBuf {
    if let Ok(root) = env::var("GPU_USE_ROOT") {
        let p = PathBuf::from(root);
        if p.join("hosts.toml").exists() || p.join("hosts.local.toml").exists() {
            return p;
        }
    }
    if let Ok(exe) = env::current_exe() {
        let real = fs::canonicalize(&exe).unwrap_or(exe);
        for ancestor in real.ancestors() {
            if ancestor.join("hosts.toml").exists() || ancestor.join("hosts.local.toml").exists() {
                return ancestor.to_path_buf();
            }
        }
    }
    if let Ok(cwd) = env::current_dir() {
        if cwd.join("hosts.toml").exists() || cwd.join("hosts.local.toml").exists() {
            return cwd;
        }
    }
    PathBuf::from(".")
}

fn merge_tables(base: &mut toml::Table, overlay: toml::Table) {
    for (k, v) in overlay {
        match (base.get_mut(&k), v) {
            (Some(toml::Value::Table(bt)), toml::Value::Table(ot)) => merge_tables(bt, ot),
            (_, v) => {
                base.insert(k, v);
            }
        }
    }
}

pub fn load_enabled_hosts(root: &Path) -> Vec<HostProfile> {
    let mut merged = toml::Table::new();
    for fname in ["hosts.toml", "hosts.local.toml"] {
        let p = root.join(fname);
        if let Ok(txt) = fs::read_to_string(&p) {
            if let Ok(val) = txt.parse::<toml::Table>() {
                merge_tables(&mut merged, val);
            }
        }
    }

    let mut out = Vec::new();
    let Some(toml::Value::Table(hosts_tbl)) = merged.get("hosts") else {
        return out;
    };

    let mut ordered: BTreeMap<String, &toml::Table> = BTreeMap::new();
    for (alias, val) in hosts_tbl {
        if let toml::Value::Table(t) = val {
            ordered.insert(alias.clone(), t);
        }
    }

    for (alias, t) in ordered {
        let enabled = t.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        if !enabled {
            continue;
        }
        let ssh_host = t
            .get("ssh_host")
            .and_then(|v| v.as_str())
            .unwrap_or(&alias)
            .to_string();
        let ssh_port = t
            .get("ssh_port")
            .and_then(|v| v.as_integer())
            .and_then(|v| u16::try_from(v).ok())
            .unwrap_or(0);
        let ssh_user = t
            .get("ssh_user")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let ssh_key = t
            .get("ssh_key")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let docker_container = t
            .get("docker_container")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let max_gpus = t
            .get("max_gpus")
            .and_then(|v| v.as_integer())
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(2);
        let ephemeral = t
            .get("ephemeral")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        out.push(HostProfile {
            alias,
            ssh_host,
            ssh_port,
            ssh_user,
            ssh_key,
            docker_container,
            max_gpus,
            ephemeral,
        });
    }
    out
}
