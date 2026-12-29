# gpu-use

CLI wrappers for running ML jobs on remote Linux GPU machines over SSH.

Edit code locally, push changes with `rsync`, and run jobs inside GPU-pinned `tmux` sessions without colliding with other users on shared servers. Works over plain SSH with Python 3.11+ on your local machine and `nvidia-smi` + `tmux` on the remote host (no sudo or background agent required).

## How it works

Remote hosts are declared in `hosts.toml` (with private overrides in gitignored `hosts.local.toml`). Each host can have its own GPU limit, VRAM size, Python environment (`conda`, `uv`, or `venv`), cache directory, or Docker container.

Running `gpu-setup` on a remote machine sets `CUDA_VISIBLE_DEVICES=""` in normal login shells so an accidental `python train.py` never lands on GPU 0. Whenever you run `gpu-run` or `gpu-shell`, `gpu-guard.py` checks both live `nvidia-smi` processes and active `tmux` sessions before assigning free GPUs.

## Requirements

- Local: macOS or Linux, `bash`, `ssh`, `rsync`, Python 3.11+ (`fzf` optional for `gpu-logs -i`, `rclone` optional for `gpu-nas`)
- Remote: Linux with `nvidia-smi`, `tmux`, `python3`, and SSH access

## Install

```bash
git clone <repo-url> gpu-use
cd gpu-use
./scripts/install-local-links.sh
```

This symlinks the commands into `~/.local/bin`. Add `~/.local/bin` to your `PATH` if it is not already there.

## Configuration

Create a private config file (`chmod 600`, gitignored):

```bash
gpu-host init-local
```

Example `hosts.local.toml`:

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

[hosts.desktop]
enabled = true
ssh_host = "desktop"
gpu_model = "rtx5070"
vram_gb = 12
shared = false
max_gpus = 1
cpu_threads = 8
env_type = "uv"
env_name = ".venv"
remote_root = "Development"
cache_root = "~/.cache/gpu-use"

[hosts.docker]
enabled = true
ssh_host = "docker-host"
docker_container = "ml-dev"
docker_workdir = "/workspace"
gpu_model = "rtx-pro-6000"
vram_gb = 96
shared = false
max_gpus = 4
cpu_threads = 8
env_type = "uv"
env_name = ".venv"
remote_root = "workspace"
cache_root = "/workspace/.cache"
```

For short-lived cloud instances whose IP and port change each time, you can update a profile directly from the shell:

```bash
gpu-host set cloud --ssh-host 1.2.3.4 --ssh-port 22022 --ssh-user root \
  --gpu-model h100-80g --vram-gb 80 --max-gpus 1 --env-type uv --ephemeral --enable
```

## Usage

Provision a host once (installs `uv`, `rclone`, `gpu-guard.py`, and Miniforge only when `env_type = "conda"`):

```bash
gpu-setup --host server1
```

Check GPU usage on the default host or across every enabled host:

```bash
gpu-status
gpu-status --all
```

Sync the current directory and launch a job on a free GPU:

```bash
gpu-run --sync . -n 1 -s eval-v1 -- python eval.py
```

Let `gpu-run` pick an online host with enough free GPUs and VRAM:

```bash
gpu-run --host auto --min-vram 24 --sync . -n 1 -s eval-v2 -- python eval.py
```

Inspect logs or attach to a session:

```bash
gpu-logs                  # recent and running jobs on default host
gpu-logs --all-hosts      # active jobs across all enabled hosts
gpu-logs 1 -f             # follow job #1 (cleans up tqdm output)
gpu-logs -i               # interactive fzf picker with live preview
gpu-logs 1 -t             # attach to tmux session
```

## Commands

| Command | Purpose |
| --- | --- |
| `gpu-host` | Manage host profiles (`list`, `show`, `set`, `init-local`, `nas`) |
| `gpu-setup` | Set up remote directories, GPU guard, caches, `uv`, `rclone`, and optional Miniforge |
| `gpu-status` | Show GPU memory, utilization, owners, tmux claims, and disk space (`--all` checks all hosts) |
| `gpu-sync` | Push/pull code with `rsync` while protecting `data/`, `outputs/`, `checkpoints/`, `.venv/`, and weights |
| `gpu-run` | Sync code and start a job in a GPU-pinned `tmux` session (`--host auto`, `--min-vram`, `--push-on-done`, `--dry-run`) |
| `gpu-logs` | View, grep, follow, or attach to job logs (`-a`, `-f`, `-g`, `-i`, `-t`, `--all-hosts`) |
| `gpu-shell` | Open an interactive GPU-pinned `tmux` shell |
| `gpu-tunnel` | Forward a remote port (TensorBoard, Jupyter, vLLM) to `127.0.0.1` |
| `gpu-nas` | Sync datasets and outputs with an SFTP NAS via `rclone` and read `runs.jsonl` |

## NAS Sync and Run Log

`gpu-nas` uses `rclone` over SFTP so it works on shared servers and containers without root mounts. Configure credentials once on your local machine, then copy the obscured config to remote hosts:

```bash
gpu-nas setup --host local --password
gpu-nas setup --host server1
```

Transfer files (relative remote paths resolve under `~/<remote_root>/<current_dir_name>/`):

```bash
gpu-nas ls
gpu-nas push outputs/exp1 runs/my-project/exp1 --host server1
gpu-nas pull datasets/bench.tar.zst data/ --host desktop
```

Pass `--push-on-done <src>:<nas_subpath>` to `gpu-run` to upload outputs automatically when a job exits with code 0:

```bash
gpu-run --host cloud --sync . -n 1 -s run1 \
  --push-on-done outputs/run1:runs/my-project/run1 -- python train.py
```

Each `gpu-run` appends a JSONL entry (timestamp, host, session, GPUs, git SHA, command, exit code) to `~/logs/runs.jsonl` and syncs it to `<nas_root>/ledger/runs_<host>.jsonl`:

```bash
gpu-nas runs -n 20
```

## Isolation defaults

- Packages stay inside each host's configured `conda`, `uv` (`.venv`), or `venv` environment rather than system Python.
- `HF_HOME`, `TORCH_HOME`, `PIP_CACHE_DIR`, `UV_CACHE_DIR`, `TRITON_CACHE_DIR`, `WANDB_CACHE_DIR`, and `TMPDIR` point under `cache_root`.
- `OMP_NUM_THREADS`, `MKL_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, and `NUMEXPR_NUM_THREADS` are capped by `cpu_threads`, and `TOKENIZERS_PARALLELISM` is set to `false`.
- `gpu-sync` excludes and protects `.git/`, `.venv/`, `data/`, `datasets/`, `outputs/`, `checkpoints/`, `runs/`, `wandb/`, `logs/`, and weight/archive files.

## License

MIT
