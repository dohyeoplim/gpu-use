# gpu-use

CLI wrappers and a lightweight Rust TUI for running and monitoring ML jobs across persistent Linux GPU servers, ephemeral Runpod cloud GPUs, and an SFTP NAS.

Sync local code with `rsync`, run single commands or resumable queues inside GPU-pinned `tmux` sessions, archive verified outputs to NAS, and monitor all hosts live with `gpu-tui`.

## How it works

Hosts are configured in `hosts.toml`, with private settings in gitignored `hosts.local.toml`. Each entry defines the host's GPU cap, VRAM, Python environment (`conda`, `uv`, or `venv`), cache directory, and optional Docker container or ephemeral Runpod flag.

- **Persistent servers**: `gpu-setup` sets `CUDA_VISIBLE_DEVICES=""` in default login shells so an accidental `python train.py` cannot touch GPU 0. `gpu-guard.py` checks both `nvidia-smi` processes and active `tmux` sessions to avoid occupied GPUs and enforce `max_gpus`.
- **Ephemeral Runpod pods**: `gpu-runpod` manages one or more concurrent cloud pods (`--name <slot>`), validates US/CA stock and HuggingFace download speed, and runs pod-autonomous cleanup (verifying NAS backup via `rclone check` and self-deleting on success, or self-stopping on failure/timeout even if your Mac sleeps).
- **Unified launcher**: `gpu-run` works across both persistent hosts and ephemeral Runpod slots, and supports `--queue <file>` for resumable multi-step sequential runs.

## Requirements

- Local: macOS or Linux, `bash`, `ssh`, `rsync`, Python 3.11+ (`rclone` for NAS, `runpodctl` for Runpod, `cargo` optional for building `gpu-tui`, `fzf` optional for `gpu-logs -i`)
- Remote: Linux with `nvidia-smi`, `tmux`, `python3`, and SSH access

## Install

```bash
git clone <repo-url> gpu-use
cd gpu-use
(cd tui && cargo build --release)   # optional: builds gpu-tui (~850 KB)
./scripts/install-local-links.sh
```

This symlinks all `gpu-*` commands (and `gpu-tui` if built) into `~/.local/bin`. Add `~/.local/bin` to your `PATH` if needed.

## Configuration

Create a local config file (`chmod 600`, gitignored):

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
```

Optional project-local `.gpu-use.env` in any project root avoids repeating flags:

```bash
GPU_NAS_ROOT="Research/OtherLab"
GPU_ENV_NAME="spatial"
GPU_RUNPOD_EXTRA_PKGS="pyarrow"
```

## Usage

Set up a persistent remote host once:

```bash
gpu-setup --host server1
```

Check GPU status across all enabled hosts or open the live Rust TUI monitor:

```bash
gpu-status --all
gpu-tui              # live multi-host GPU gauges, jobs, and streaming logs
```

Run a job on a persistent server, auto-selected host, or Runpod pod using `gpu-run`:

```bash
gpu-run --sync . -n 1 -s eval-v1 -- python eval.py
gpu-run --host auto --min-vram 24 --sync . -n 1 -s eval-v2 -- python eval.py
gpu-run --host runpod -s suite --max-min 180 --nas-backup exp1 --queue jobs.txt
```

### Cloud / Cluster GPU Workflow (`gpu-cloud`)

`gpu-cloud` dispatches to pluggable providers under `scripts/providers/` (`runpod` default, `k8s` included; `gpu-runpod` remains a backward-compatible alias):

```bash
gpu-cloud --provider runpod stock
gpu-cloud --name qwen3 up --gpu "NVIDIA RTX PRO 6000 Blackwell Server Edition" --yes
gpu-cloud --name a100  up --gpu "NVIDIA A100-SXM4-80GB" --yes

gpu-run --host runpod-qwen3 -s qwen3 --max-min 180 --nas-backup exp/qwen3 -- python train.py
gpu-run --host runpod-a100  -s a100  --max-min 180 --nas-backup exp/a100  -- python train.py

gpu-cloud status
gpu-cloud down --all
gpu-cloud --provider k8s stock
```

Each pod runs autonomously with an internal `timeout <max_min>m`, archives logs to NAS, verifies `--nas-backup` with `rclone check --size-only`, and self-deletes on verified success (or self-stops on failure/OOM/timeout so GPU billing drops to `$0/hr`).

### Rust TUI (`gpu-tui`)

Designed for both wide terminals and narrow side-by-side `tmux` panes alongside an AI agent:

- Responsive layout (vertical stack under 110 cols, 2-column split at 110+ cols)
- Aligned utilization + VRAM gauges, color-coded temperatures, per-machine hourly rates (`$2.69/h`), and provider balances in `Machines` (`e` expands/collapses multi-GPU hosts)
- Job progress badges (`1/5`, `64%`) on `Jobs` rows and pinned live `tqdm`/step progress in the log header
- Light/dark theme toggle (`m`, persisted), mouse wheel log scrolling from any focus, centered help overlay (`?`), job-completion bell alerts, and Korean 2-bulsik shortcut mapping (`ㅓ/ㅏ`, `ㄷ`, `ㄹ`, `ㅡ`, `ㄱ`, `ㅎ`, `ㅂ`)

## Commands

| Command | Purpose |
| --- | --- |
| `gpu-tui` | Lightweight Rust TUI for live multi-host GPUs, Runpod billing, jobs, and streaming logs |
| `gpu-run` | Unified launcher for persistent hosts and Runpod pods (`--host auto`, `--queue`, `--push-on-done`, `--nas-backup`) |
| `gpu-cloud` | Vendor-agnostic ephemeral cloud/cluster GPU manager (`--provider runpod\|k8s`, multi-pod `--name <slot>`) |
| `gpu-runpod` | Backward-compatible alias for `gpu-cloud --provider runpod` |
| `gpu-status` | Show GPU memory, utilization, owners, tmux claims, and disk space (`--all` checks all hosts) |
| `gpu-logs` | View, grep, follow, or attach to job logs (`-a`, `-f`, `-g`, `-i`, `-t`, `--all-hosts`) |
| `gpu-sync` | Push/pull code with `rsync` while protecting `data/`, `outputs/`, `checkpoints/`, `.venv/`, and weights |
| `gpu-nas` | Sync datasets and outputs with an SFTP NAS via `rclone` and inspect `runs.jsonl` |
| `gpu-host` | Manage host profiles (`list`, `show`, `set`, `init-local`, `nas`) |
| `gpu-setup` | Set up persistent remote directories, GPU guard, caches, `uv`, `rclone`, and optional Miniforge |
| `gpu-shell` | Open an interactive `tmux` shell bound to free GPUs |
| `gpu-tunnel` | Forward a remote port (TensorBoard, Jupyter, vLLM) to `127.0.0.1` |

## NAS Sync and Run Log

`gpu-nas` uses `rclone` over SFTP so it works on shared servers and containers without root mounts:

```bash
gpu-nas setup --host local --password
gpu-nas setup --host server1
gpu-nas ls
gpu-nas push outputs/exp1 runs/my-project/exp1 --host server1
gpu-nas pull datasets/bench.tar.zst data/ --host desktop
gpu-nas runs -n 20
```

## Defaults

- Dependencies run inside each host's configured `conda`, `uv` (`.venv`), or `venv` environment instead of system Python.
- `HF_HOME`, `TORCH_HOME`, `PIP_CACHE_DIR`, `UV_CACHE_DIR`, `TRITON_CACHE_DIR`, `WANDB_CACHE_DIR`, and `TMPDIR` are placed under `cache_root` (or `/tmp` local NVMe on Runpod).
- `OMP_NUM_THREADS`, `MKL_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, and `NUMEXPR_NUM_THREADS` are capped by `cpu_threads`, and `TOKENIZERS_PARALLELISM` is set to `false`.
- `gpu-sync` excludes and protects `.git/`, `.venv/`, `data/`, `datasets/`, `outputs/`, `checkpoints/`, `runs/`, `wandb/`, `logs/`, and weight/archive files.

## License

MIT
