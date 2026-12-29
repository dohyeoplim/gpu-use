---
name: gpu-use
description: >-
  Use this skill when running, syncing, monitoring, provisioning, or archiving ML workloads
  across remote GPU hosts (shared servers, standalone desktops, multi-GPU hosts,
  Docker containers, and cloud GPUs) and an SFTP NAS via the global gpu-* CLI tools.
---

# Multi-Host GPU and NAS Control Plane (`gpu-use`)

Global CLI wrappers in `~/.local/bin` are `gpu-host`, `gpu-nas`, `gpu-setup`, `gpu-status`, `gpu-sync`, `gpu-run`, `gpu-logs`, `gpu-shell`, and `gpu-tunnel`.

## Non-Negotiable Rules

1. **Respect per-host GPU quotas and never touch occupied GPUs** Always run `gpu-status` (or `gpu-status --all`) before launching jobs. On shared hosts, never exceed `max_gpus` (across live compute processes and active `tmux` sessions) and never target a GPU used by another user or with `>= 200 MiB` VRAM used.
2. **Always run through `gpu-run` or `gpu-shell`** Never launch raw GPU workloads directly over `ssh` without the guard. Default login shells intentionally lock `CUDA_VISIBLE_DEVICES=""`.
3. **Keep every machine spotless via isolated virtual environments** Never install packages into global system Python (`pip install --user` or system `pip`). Always isolate dependencies inside the host profile's `env_type` (`conda`, `uv` `.venv`, or `venv`) and keep all caches (`HF_HOME`, `TORCH_HOME`, `PIP_CACHE_DIR`, `UV_CACHE_DIR`, `TRITON_CACHE_DIR`, `TMPDIR`) under `cache_root`.
4. **Respect shared CPU and RAM limits** Keep thread caps (`OMP_NUM_THREADS`, `MKL_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `NUMEXPR_NUM_THREADS`) at profile defaults (`4` on shared servers), keep `TOKENIZERS_PARALLELISM=false`, keep DataLoader `num_workers` to `2` to `4` per GPU, and never pass `os.cpu_count()` to unbounded worker pools.
5. **Local Mac is the code SoT; NAS is the artifact/data SoT** Edit code only on Mac and sync with `gpu-sync` or `gpu-run --sync`. Keep datasets, checkpoints, and outputs protected on remote NVMe and archive durable artifacts to the NAS via `gpu-nas` or `--push-on-done`.
6. **Standard formats only** Host profiles and NAS settings live in standard TOML (`hosts.toml` + gitignored `hosts.local.toml`) and execution ledgers live in standard JSONL (`runs.jsonl`).

## Core Commands

### 1. Host Profiles and Fleet Status

```bash
gpu-host list                         # Show configured host profiles and runtime specs
gpu-host show <alias>                 # Print resolved JSON profile
gpu-host init-local                   # Create gitignored hosts.local.toml (chmod 600)
gpu-host set <alias> --ssh-host <ip> --ssh-port <port> --vram-gb <gb> --max-gpus <n> --env-type uv --enable

gpu-status                            # Inspect default host
gpu-status --host <alias>             # Inspect a specific host
gpu-status --all                      # Inspect all enabled hosts in parallel
```

### 2. Sync and Launch

```bash
gpu-run --sync . -n 1 -e <env> -s <session> -- <command...>
gpu-run --host auto --min-vram 24 --sync . -n 1 -s <session> -- <command...>
gpu-run --host <alias> --sync . -n 1 -s <session> \
  --push-on-done outputs/exp:runs/project/exp -- <command...>
```

- `--host auto --min-vram <GB>` probes all enabled hosts in parallel and picks an online provisioned host with enough free GPUs, quota, and VRAM.
- `--env-type <conda|uv|venv>` and `-e <env>` default to the host profile in `hosts.toml` / `hosts.local.toml`.
- `--dry-run` validates the GPU guard and prints the exact execution plan without starting `tmux`.

### 3. Monitor and Debug

```bash
gpu-logs                              # Numbered overview on default host
gpu-logs --all-hosts                  # Active running jobs across all enabled hosts
gpu-logs <index|keyword> [-f] [-g <regex>] [-t]
gpu-logs -i                           # Interactive fzf picker
gpu-shell --host <alias> -n 1 -s dev
gpu-tunnel --host <alias> 6006
```

### 4. Provisioning and NAS SoT (`rclone` SFTP)

```bash
gpu-setup --host <alias>              # Provision isolated dirs, uv, rclone (and conda if env_type=conda)
gpu-setup --host <alias> --skip-install

gpu-nas setup --host local --password # Configure local rclone SFTP remote once
gpu-nas setup --host <alias>          # Propagate obscured config + user-space rclone to remote
gpu-nas ls [subpath]
gpu-nas push outputs/dir runs/proj/dir --host <alias>
gpu-nas pull datasets/archive.tar.zst data/ --host <alias>
gpu-nas runs -n 20                    # Merged JSONL ledger across all hosts
```

Relative remote paths in `gpu-nas push/pull` automatically resolve under the current project directory (`~/<remote_root>/<project>/`); pass `-p <name>` to override or `--raw-path` for home-relative paths.
