---
name: gpu-use
description: >-
  Use this skill when running, syncing, monitoring, setting up, or archiving ML jobs
  across remote GPU hosts (shared servers, desktops, multi-GPU hosts, Docker containers,
  and ephemeral Runpod cloud GPUs) and an SFTP NAS via the global gpu-* CLI tools.
---

# gpu-use

Global CLI wrappers in `~/.local/bin`: `gpu-host`, `gpu-nas`, `gpu-setup`, `gpu-status`, `gpu-sync`, `gpu-run`, `gpu-logs`, `gpu-tui`, `gpu-shell`, `gpu-tunnel`, `gpu-cloud` (pluggable `--provider runpod|vast|k8s`, with `gpu-runpod` as a backward-compatible alias).

## Rules

1. Always run `gpu-status` (or `gpu-status --all`) before launching jobs on persistent hosts. On shared hosts, never exceed `max_gpus` across live compute processes and active `tmux` sessions, and never use a GPU occupied by another user or with `>= 200 MiB` VRAM used.
2. Use `gpu-run` as the unified job launcher across both persistent hosts (`--host kaist`, `--host auto`) and ephemeral Runpod pods (`--host runpod`, `--host runpod-<slot>`). `gpu-run` automatically routes `ephemeral = true` hosts to `gpu-runpod run` and supports `--queue <file>` for resumable multi-step sequential runs with `[i/N]` progress reporting.
3. On persistent/shared hosts, use isolated virtual environments only (`conda`, `uv` `.venv`, or `venv`), never install packages into system Python, and keep caches (`HF_HOME`, `TORCH_HOME`, `PIP_CACHE_DIR`, `UV_CACHE_DIR`, `TRITON_CACHE_DIR`, `TMPDIR`) under `cache_root`. On ephemeral Runpod containers, `gpu-runpod up` intentionally installs non-torch dependencies into container Python (pinned to preinstalled `torch`) and caches models/packages on local NVMe (`/tmp`).
4. Respect shared CPU and RAM limits: keep OpenMP/BLAS thread caps at the host profile default (`4` on shared servers), keep `TOKENIZERS_PARALLELISM=false`, keep DataLoader `num_workers` to `2-4` per GPU, and never pass `os.cpu_count()` to unbounded worker pools.
5. Edit code locally on Mac and sync with `gpu-sync`, `gpu-run --sync`, or `gpu-runpod sync`. Keep datasets and checkpoints on remote disks and archive completed outputs to the NAS with `gpu-nas`, `--push-on-done`, or `--nas-backup`. Project-local `.gpu-use.env` can set `GPU_NAS_ROOT`, `GPU_ENV_NAME`, and `GPU_RUNPOD_EXTRA_PKGS` to avoid repeating flags.
6. Keep host configs in standard TOML (`hosts.toml` + gitignored `hosts.local.toml`) and persistent-host run logs in JSONL (`runs.jsonl`, written by `gpu-run`).
7. For ephemeral Runpod GPUs, always use `gpu-runpod` (direct `runpodctl` + SSH) instead of repeated Runpod MCP calls. Never provision a billable pod without running `gpu-runpod stock`, stating exact live hourly cost, and getting explicit user confirmation (`--yes`). Keep large regeneratable caches in `/tmp` (local NVMe), never archive them to NAS, and pass `--nas-backup <subpath>` on final jobs so the pod autonomously verifies NAS archival, archives logs, and self-deletes even if the Mac sleeps or disconnects.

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

### 2. Sync and Run (Persistent Hosts)

```bash
gpu-run --sync . -n 1 -e <env> -s <session> -- <command...>
gpu-run --host auto --min-vram 24 --sync . -n 1 -s <session> -- <command...>
gpu-run --host <alias> --sync . -n 1 -s <session> \
  --push-on-done outputs/exp:runs/project/exp -- <command...>
```

- `--host auto --min-vram <GB>` checks enabled hosts in parallel and selects an online host with enough free GPUs, quota, and VRAM.
- `--sync .` also sets remote workdir (`-c`) to `~/<remote_root>/<project>`; omitting both `--sync` and `-c` runs in remote `$HOME`.
- `--push-on-done <src>:<nas_dst>` uploads `<src>` (relative to remote workdir) to `<nas.remote_root>/<nas_dst>` only when the job exits `0`.
- `--env-type <conda|uv|venv>` and `-e <env>` default to the host profile; `--dry-run` checks the GPU guard without starting `tmux`.

### 3. Logs and Interactive Sessions

```bash
gpu-logs                                  # non-interactive overview on default host
gpu-logs --host <alias> [target] [-n 40]  # non-interactive logs on a specific host
gpu-logs --all-hosts                      # active/running jobs across all enabled hosts
gpu-logs <index|keyword> [-g <regex>]     # inspect or grep a specific log
gpu-logs ui                               # human interactive fzf picker across all enabled hosts (newest first)
gpu-shell --host <alias> -n 1 -s dev      # interactive GPU shell
gpu-tunnel --host <alias> 6006
```

- Avoid `gpu-logs ui`, `-i`, `-f`, and `-t` in non-interactive agent tool calls (they attach a TTY or block). Use `gpu-logs --host <alias>`, `gpu-logs --all-hosts`, or `gpu-runpod logs <session> [lines]` instead.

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

- NAS subpaths always resolve under `<nas.remote_root>/` (no automatic project prefix). To use a different NAS base folder for a specific project (outside the default `hosts.local.toml` `[nas].remote_root`), set `GPU_NAS_ROOT="Research/OtherLab"` in a project-local `.gpu-use.env` file, export `GPU_NAS_ROOT`, or pass `--nas-root <path>` to `gpu-nas` / `gpu-runpod`.
- Host-side relative `<src>`/`<dst>` paths resolve under local `$PWD` for `--host local` (default), or `~/<host.remote_root>/<project>/` (or `<docker_workdir>/<project>/`) for `--host <alias>` (override with `-p <name>` or `--raw-path`).

### 5. Ephemeral Cloud / Cluster GPU (`gpu-cloud`)

```bash
gpu-cloud [--provider runpod|k8s] stock                   # live balance/capacity & GPU stock
gpu-cloud [--provider runpod|k8s] status                  # active pods + auto-prune deleted slots
gpu-cloud [--provider runpod] [--name <slot>] up [--gpu "<gpu_id>"] [--dc "US-NC-2,US-NC-3"] [--disk 100] [--vol 30] \
  [--min-mbps 25] [--extra-pkgs "pkg1 pkg2"] [--setup-hook scripts/fetch.sh] --yes
gpu-cloud [--provider runpod] [--name <slot>] sync        # push code allowlist to target pod slot
gpu-cloud [--provider runpod] [--name <slot>] run [--no-auto-stop] [--local-watchdog] [--max-min 180] [--nas-backup <subpath>] <session> -- <command...>
gpu-cloud [--provider runpod] [--name <slot>] logs <session> [lines]
gpu-cloud [--provider runpod] [--name <slot>] pull <subpath> [local_dir] [--no-nas]
gpu-cloud [--provider runpod] [--name <slot>] finish <subpath>
gpu-cloud [--provider runpod|k8s] [--name <slot>] down [--all]
```

- `gpu-runpod` is a backward-compatible alias for `gpu-cloud --provider runpod`. Set `GPU_CLOUD_PROVIDER` in `.gpu-use.env` to change the default provider per project.

- **Defaults & flags**: `gpu-runpod up` defaults to `NVIDIA RTX PRO 6000 Blackwell Server Edition` (96 GB; check live `$/hr` via `gpu-runpod stock`), template `runpod-torch-v280`, internal CUDA floor `12.8`, 100 GB container NVMe (`--disk`), 30 GB `/workspace` volume (`--vol`), US region by default (pass `--dc "CA-..."` for Canada; never deploy to `EUR-IS-*`), and a 25 MB/s IPv4 HuggingFace speed gate. Omitting `--yes` runs a dry-run.
- **Failure recovery on `up`**: Exit code `42` means the pod failed the speed gate and was auto-deleted (safe to retry with another `--dc`). Any other non-zero exit leaves a live billing pod that must be deleted with `gpu-runpod down` before retrying.
- **Sync allowlist & dependencies**: `gpu-runpod up` and `sync` detect `<project>` from `basename $PWD` and sync only `pyproject.toml`, `uv.lock`, `requirements.txt`, `src`, `tests`, and `configs` to `/root/Development/<project>` (setting `PYTHONPATH` to `src` and project root). Dependencies are installed from `[project].dependencies` in `pyproject.toml` (or `requirements.txt` if no `pyproject.toml`) plus `--extra-pkgs "<space-separated specs>"` (container `torch`/`torchvision`/`torchaudio` pinned). `--setup-hook <local_script.sh>` streams a local Mac script over SSH into `/root/Development/<project>` with `.runpod_env` sourced.
- **Paths & NAS backup**: On the pod, `outputs` is symlinked to `/workspace/outputs` (30 GB volume). Jobs should write persistent artifacts to `outputs/<subpath>` and large regeneratable caches to `/tmp` (100 GB NVMe). Pass `--nas-backup <subpath>` (relative to `outputs/`, without a leading `outputs/` prefix) to run `rclone copy` + `rclone check --size-only` to `<nas.remote_root>/<project>/outputs/<subpath>` (only the `[nas]` section of `~/.config/rclone/rclone.conf` is forwarded).
- **Multi-pod parallel runs & pod-autonomous cleanup**: Pass `--name <slot>` (e.g. `--name qwen3`, `--name internvl`) to run multiple concurrent Runpod pods in parallel at identical total dollar cost and 1/N wall-clock time. Each named slot stores its own state in `~/.cache/gpu-use/runpod_<slot>.env` and registers `runpod-<slot>` in `gpu-host` (visible in `gpu-tui`, `gpu-logs --all-hosts`, and `gpu-status --all`). Cleanup runs autonomously inside each pod (no local Mac daemon needed, works even if the Mac sleeps): the job runs under `timeout <max_min>m`, archives logs to NAS, verifies `--nas-backup <subpath>` with `rclone check --size-only`, and **self-deletes** on verified success or **self-stops** on failure/OOM/timeout so GPU billing drops to `$0/hr` while preserving `/workspace`. `gpu-runpod status` automatically prunes stale local slot files and disables deleted hosts. Give each concurrent pod a distinct `--nas-backup <subpath>` (e.g. `exp/qwen3`, `exp/internvl`) so parallel `rclone check` runs never contend. Pass `--no-auto-stop` for intermediate jobs on the same pod slot, or `--local-watchdog` if you explicitly want an additional local Mac watchdog.
