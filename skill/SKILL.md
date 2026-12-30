---
name: gpu-use
description: >-
  Use this skill when running, syncing, monitoring, setting up, or archiving ML jobs
  across remote GPU hosts (shared servers, desktops, multi-GPU hosts, Docker containers,
  and cloud GPUs) and an SFTP NAS via the global gpu-* CLI tools.
---

# gpu-use

Global CLI wrappers in `~/.local/bin`: `gpu-host`, `gpu-nas`, `gpu-setup`, `gpu-status`, `gpu-sync`, `gpu-run`, `gpu-logs`, `gpu-shell`, `gpu-tunnel`, and `gpu-runpod`.

## Rules

1. Always run `gpu-status` (or `gpu-status --all`) before launching jobs. On shared hosts, never exceed `max_gpus` across live compute processes and active `tmux` sessions, and never use a GPU occupied by another user or with `>= 200 MiB` VRAM used.
2. Always run GPU jobs through `gpu-run` or `gpu-shell`, not raw `ssh`. Default login shells set `CUDA_VISIBLE_DEVICES=""`.
3. Use isolated virtual environments only (`conda`, `uv` `.venv`, or `venv`). Never install packages into system Python, and keep caches (`HF_HOME`, `TORCH_HOME`, `PIP_CACHE_DIR`, `UV_CACHE_DIR`, `TRITON_CACHE_DIR`, `TMPDIR`) under `cache_root`.
4. Respect shared CPU and RAM limits: keep OpenMP/BLAS thread caps at the host profile default (`4` on shared servers), keep `TOKENIZERS_PARALLELISM=false`, keep DataLoader `num_workers` to `2-4` per GPU, and never pass `os.cpu_count()` to unbounded worker pools.
5. Edit code locally on Mac and sync with `gpu-sync` or `gpu-run --sync`. Keep datasets and checkpoints on remote disks and archive outputs to the NAS with `gpu-nas` or `--push-on-done`.
6. Keep host configs in standard TOML (`hosts.toml` + gitignored `hosts.local.toml`) and run logs in JSONL (`runs.jsonl`).
7. For ephemeral Runpod GPUs, use `gpu-runpod` (direct `runpodctl` + SSH) instead of repeated Runpod MCP calls. Never provision a billable pod without running `gpu-runpod stock`, stating exact hourly cost, and getting explicit user confirmation (`--yes`). Keep large regeneratable caches on local NVMe (`/tmp`), never archive them to NAS, and always pass `--nas-backup <subpath>` so the detached local watchdog verifies NAS archival, preserves logs, and deletes the pod even if the agent session disconnects.

## Commands

### 1. Host Profiles and Status

```bash
gpu-host list
gpu-host show <alias>
gpu-host init-local
gpu-host set <alias> --ssh-host <ip> --ssh-port <port> --vram-gb <gb> --max-gpus <n> --env-type uv --enable

gpu-status
gpu-status --host <alias>
gpu-status --all
```

### 2. Sync and Run

```bash
gpu-run --sync . -n 1 -e <env> -s <session> -- <command...>
gpu-run --host auto --min-vram 24 --sync . -n 1 -s <session> -- <command...>
gpu-run --host <alias> --sync . -n 1 -s <session> \
  --push-on-done outputs/exp:runs/project/exp -- <command...>
```

- `--host auto --min-vram <GB>` checks enabled hosts in parallel and selects an online host with enough free GPUs, quota, and VRAM.
- `--env-type <conda|uv|venv>` and `-e <env>` default to the host profile.
- `--dry-run` checks the GPU guard and prints the plan without starting `tmux`.

### 3. Logs and Interactive Sessions

```bash
gpu-logs
gpu-logs --all-hosts
gpu-logs <index|keyword> [-f] [-g <regex>] [-t]
gpu-logs -i
gpu-shell --host <alias> -n 1 -s dev
gpu-tunnel --host <alias> 6006
```

### 4. Setup and NAS Sync (`rclone` SFTP)

```bash
gpu-setup --host <alias>
gpu-setup --host <alias> --skip-install

gpu-nas setup --host local --password
gpu-nas setup --host <alias>
gpu-nas ls [subpath]
gpu-nas push outputs/dir runs/proj/dir --host <alias>
gpu-nas pull datasets/archive.tar.zst data/ --host <alias>
gpu-nas runs -n 20
```

Relative remote paths in `gpu-nas push/pull` resolve under `~/<remote_root>/<current_dir_name>/`; pass `-p <name>` to override or `--raw-path` for home-relative paths.

### 5. Ephemeral Cloud GPU (`gpu-runpod`)

```bash
gpu-runpod stock                                  # live balance + US/CA GPU stock and $/hr
gpu-runpod up [--dc "US-NC-2,US-NC-3"] [--setup-hook scripts/fetch.sh] --yes
gpu-runpod run --nas-backup exp1 [--max-min 180] <session> -- <command...>
gpu-logs ui                                       # unified kaist + runpod browser (newest first)
gpu-runpod pull exp1 [local_dir]                  # pull outputs and archive to NAS
gpu-runpod finish exp1                            # pull, archive to NAS, and delete pod
gpu-runpod down                                   # delete active pod and disable runpod host
```

- Defaults to `NVIDIA RTX PRO 6000 Blackwell Server Edition` (96 GB, `$2.69/hr` Secure), US/CA region (`--country-code US`), `--min-cuda-version 12.8`, 100 GB local NVMe disk, and a 25 MB/s IPv4 HuggingFace speed gate (auto-deletes slow hosts; never deploy to `EUR-IS-*`).
- Automatically detects the current project (`basename $PWD`), syncs code to `/root/Development/<project>`, installs non-torch dependencies from `pyproject.toml`/`requirements.txt` with pinned container `torch`, forwards `~/.cache/huggingface/token` and only the `[nas]` section of `~/.config/rclone/rclone.conf`, and installs remote `gpu-logs`/`gpu-status` helpers.
- `gpu-runpod run --nas-backup <subpath>` runs `rclone copy` + `rclone check --size-only` to NAS, archives logs to `outputs/logs/runpod/` and NAS `<project>/logs/runpod/`, and spawns a detached local Mac watchdog that deletes the pod on verified backup or stops it on failure, OOM, or `--max-min` deadline.
