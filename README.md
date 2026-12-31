# gpu-use

Multi-host CLI wrappers and a lightweight TUI for running and monitoring ML jobs across Linux GPU servers, cloud GPUs, and a NAS.

## Install

```bash
git clone <repo-url> gpu-use
cd gpu-use
(cd tui && cargo build --release)
./scripts/install-local-links.sh
```

Links all commands into `~/.local/bin`.

- **Local**: `bash`, `ssh`, `rsync`, Python 3.11+ (optional: `rclone`, `runpodctl`, `cargo`, `fzf`)
- **Remote**: `nvidia-smi`, `tmux`, `python3`
- **NAS** (optional): SFTP-accessible host (configured via `gpu-nas setup`)

## Configuration

Generate a private `hosts.local.toml` (`chmod 600`, gitignored) from the default template and fill in your SSH hosts and NAS settings:

```bash
gpu-host init-local
```

```toml
[defaults]
default_host = "server1"

[nas]
enabled = true
protocol = "sftp"
rclone_remote = "nas"
host = "nas.example.com"
port = 2222
user = "research"
remote_root = "research"

[hosts.server1]
enabled = true
ssh_host = "server1"
gpu_model = "rtx3090"
vram_gb = 24
shared = true
max_gpus = 2
cpu_threads = 4
env_type = "conda"
env_name = "ml"
remote_root = "Development"
cache_root = "~/cache"
```

Optional `.gpu-use.env` in a project root sets per-project defaults:

```bash
GPU_NAS_ROOT="Research/OtherLab"
GPU_ENV_NAME="spatial"
GPU_RUNPOD_EXTRA_PKGS="pyarrow"
```

## Usage

```bash
gpu-setup --host server1
gpu-status --all
gpu-tui
```

Run a single command or a sequential queue file on any host:

```bash
gpu-run --sync . -n 1 -s eval-v1 -- python eval.py
gpu-run --host auto --min-vram 24 --sync . -n 1 -s eval-v2 -- python eval.py
gpu-run --host runpod -s suite --max-min 180 --nas-backup exp1 --queue jobs.txt
```

### Cloud GPUs (`gpu-cloud`)

Providers live under `scripts/providers/` (`runpod`, `vast`, `k8s`):

```bash
gpu-cloud stock
gpu-cloud --name job1 up --gpu "NVIDIA RTX PRO 6000 Blackwell Server Edition" --yes
gpu-cloud --name job2 up --gpu "NVIDIA A100-SXM4-80GB" --yes

gpu-run --host runpod-job1 -s job1 --max-min 180 --nas-backup exp/job1 -- python train.py
gpu-run --host runpod-job2 -s job2 --max-min 180 --nas-backup exp/job2 -- python train.py

gpu-cloud status
gpu-cloud down --all
```

Each cloud job runs with an internal timeout, verifies `--nas-backup` via `rclone check`, and deletes the instance on success or stops it on failure.

### TUI (`gpu-tui`)

![tui](https://github.com/user-attachments/assets/940eb73c-69b1-4fc5-9ea6-d0878e5ad13f)

Real-time multi-host GPU gauges, temperatures, cloud rates/balances, job list, and streaming logs. Adapts to narrow split panes and supports light/dark themes (`m`), mouse scrolling, log filtering (`/`), GPU expand (`e`), and key help (`?`).

## Commands

| Command | Purpose |
| --- | --- |
| `gpu-tui` | Live multi-host GPU and log monitor |
| `gpu-run` | Run jobs or `--queue` files on servers and cloud instances |
| `gpu-cloud` | Manage ephemeral cloud GPUs (`stock`, `up`, `status`, `pull`, `finish`, `down`) |
| `gpu-status` | Check GPU memory, utilization, claims, and disk space |
| `gpu-logs` | View, grep, follow, or attach to job logs |
| `gpu-sync` | Sync code via `rsync` while protecting datasets and outputs |
| `gpu-nas` | Transfer datasets/outputs with a NAS via `rclone` |
| `gpu-host` | Manage host profiles in `hosts.local.toml` |
| `gpu-setup` | Bootstrap remote directories, GPU guard, caches, and tools |
| `gpu-shell` | Open a GPU-pinned interactive `tmux` shell |
| `gpu-tunnel` | Forward a remote port to `127.0.0.1` |

## License

MIT
