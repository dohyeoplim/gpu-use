#!/usr/bin/env python3
import argparse
import concurrent.futures
import json
import os
import shlex
import subprocess
import sys
import tomllib
from pathlib import Path


def _deep_merge(base: dict, override: dict) -> dict:
    out = dict(base)
    for k, v in override.items():
        if isinstance(v, dict) and isinstance(out.get(k), dict):
            out[k] = _deep_merge(out[k], v)
        else:
            out[k] = v
    return out


def load_config(root: Path) -> dict:
    cfg: dict = {"defaults": {}, "nas": {}, "hosts": {}}
    for fname in ("hosts.toml", "hosts.local.toml"):
        p = root / fname
        if p.exists():
            with p.open("rb") as fh:
                cfg = _deep_merge(cfg, tomllib.load(fh))
    return cfg


def resolve_host(cfg: dict, alias: str | None) -> dict:
    defaults = cfg.get("defaults", {})
    hosts = cfg.get("hosts", {})
    chosen = alias or os.environ.get("GPU_HOST") or defaults.get("default_host", "server1")

    if chosen in hosts:
        raw = dict(hosts[chosen])
        host_alias = chosen
    else:
        raw = {"ssh_host": chosen}
        host_alias = chosen

    env_type = str(raw.get("env_type", defaults.get("env_type", "conda")))
    default_env_name = ".venv" if env_type in ("uv", "venv") else str(defaults.get("env_name", ""))
    merged = {
        "alias": host_alias,
        "enabled": bool(raw.get("enabled", True)),
        "ssh_host": str(raw.get("ssh_host", host_alias)),
        "ssh_port": int(raw["ssh_port"]) if raw.get("ssh_port") else 0,
        "ssh_user": str(raw.get("ssh_user", "")),
        "ssh_key": os.path.expanduser(str(raw.get("ssh_key", ""))) if raw.get("ssh_key") else "",
        "docker_container": str(raw.get("docker_container", "")),
        "docker_workdir": str(raw.get("docker_workdir", "")),
        "gpu_model": str(raw.get("gpu_model", "unknown")),
        "vram_gb": int(raw.get("vram_gb", 0)),
        "gpu_arch": str(raw.get("gpu_arch", "")),
        "shared": bool(raw.get("shared", True)),
        "max_gpus": int(raw.get("max_gpus", os.environ.get("GPU_MAX_PER_USER", 2))),
        "cpu_threads": int(raw.get("cpu_threads", defaults.get("cpu_threads", 4))),
        "ephemeral": bool(raw.get("ephemeral", False)),
        "auto_push_on_done": bool(raw.get("auto_push_on_done", raw.get("ephemeral", False))),
        "env_type": env_type,
        "env_name": str(raw.get("env_name", default_env_name)),
        "remote_root": str(raw.get("remote_root", defaults.get("remote_root", "Development"))),
        "cache_root": str(raw.get("cache_root", defaults.get("cache_root", "~/cache"))),
    }
    return merged


def ssh_base_cmd(h: dict, connect_timeout: int | None = None) -> list[str]:
    cmd = ["ssh"]
    if connect_timeout is not None:
        cmd += ["-o", f"ConnectTimeout={connect_timeout}", "-o", "BatchMode=yes"]
    if h.get("ephemeral"):
        kh = os.environ.get("RUNPOD_KNOWN_HOSTS", "/tmp/runpod_known_hosts")
        cmd += ["-o", "StrictHostKeyChecking=accept-new", "-o", f"UserKnownHostsFile={kh}"]
    if h["ssh_port"]:
        cmd += ["-p", str(h["ssh_port"])]
    if h["ssh_key"]:
        cmd += ["-i", h["ssh_key"]]
    target = f"{h['ssh_user']}@{h['ssh_host']}" if h["ssh_user"] else h["ssh_host"]
    cmd.append(target)
    return cmd


def _wrap_remote_cmd(h: dict, remote_cmd: str) -> str:
    if h["docker_container"]:
        return f"docker exec -i {shlex.quote(h['docker_container'])} bash -lc {shlex.quote(remote_cmd)}"
    return remote_cmd


def probe_host(h: dict, timeout: int = 3) -> dict:
    cmd_body = (
        f"if [ -x \"$HOME/bin/gpu-guard.py\" ] || [ -f \"$HOME/bin/gpu-guard.py\" ]; then "
        f"GPU_MAX_PER_USER={h['max_gpus']} python3 \"$HOME/bin/gpu-guard.py\" status --json; "
        f"else "
        f"nvidia-smi --query-gpu=index,name,memory.used,memory.total,utilization.gpu --format=csv,noheader,nounits; "
        f"fi"
    )
    cmd = ssh_base_cmd(h, connect_timeout=timeout) + [_wrap_remote_cmd(h, cmd_body)]
    try:
        res = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout + 4)
    except subprocess.TimeoutExpired:
        return {"alias": h["alias"], "profile": h, "state": "OFFLINE", "error": "timeout"}
    if res.returncode != 0:
        err = (res.stderr or res.stdout).strip().splitlines()
        msg = err[-1] if err else f"rc={res.returncode}"
        return {"alias": h["alias"], "profile": h, "state": "OFFLINE", "error": msg}

    out_txt = res.stdout.strip()
    if out_txt.startswith("{"):
        data = json.loads(out_txt)
        vram_mb = max((int(g.get("mem_total", 0)) for g in data.get("gpus", [])), default=0)
        vram_gb = h["vram_gb"] or round(vram_mb / 1024)
        my_used = len(data.get("my_total_gpus", []))
        max_g = int(data.get("max_gpus", h["max_gpus"]))
        idle = data.get("idle_gpus", [])
        my_tmux = set(data.get("my_tmux_gpus", []))
        free_for_me = [i for i in idle if i not in my_tmux]
        return {
            "alias": h["alias"],
            "profile": h,
            "state": "ONLINE",
            "provisioned": True,
            "gpu_count": len(data.get("gpus", [])),
            "gpu_name": data["gpus"][0]["name"] if data.get("gpus") else h["gpu_model"],
            "vram_gb": vram_gb,
            "idle_gpus": idle,
            "free_for_me": free_for_me,
            "my_used": my_used,
            "max_gpus": max_g,
            "remaining_quota": max(0, max_g - my_used),
            "live_tmux": sum(1 for s in data.get("tmux_sessions", []) if s.get("live")),
            "disk_free_gb": data.get("home_disk", {}).get("free_gb", 0.0),
        }

    gpus = []
    for line in out_txt.splitlines():
        parts = [p.strip() for p in line.split(",")]
        if len(parts) >= 5 and parts[0].isdigit():
            mem_used = int(float(parts[2]))
            mem_tot = int(float(parts[3]))
            gpus.append({"idx": int(parts[0]), "name": parts[1], "used": mem_used, "tot": mem_tot})
    idle = [g["idx"] for g in gpus if g["used"] < 200]
    vram_gb = h["vram_gb"] or (round(gpus[0]["tot"] / 1024) if gpus else 0)
    return {
        "alias": h["alias"],
        "profile": h,
        "state": "UNSETUP",
        "provisioned": False,
        "gpu_count": len(gpus),
        "gpu_name": gpus[0]["name"] if gpus else h["gpu_model"],
        "vram_gb": vram_gb,
        "idle_gpus": idle,
        "free_for_me": idle,
        "my_used": 0,
        "max_gpus": h["max_gpus"],
        "remaining_quota": h["max_gpus"],
        "live_tmux": 0,
        "disk_free_gb": 0.0,
    }


def cmd_resolve(cfg: dict, args: argparse.Namespace) -> None:
    h = resolve_host(cfg, args.host)
    if args.json:
        print(json.dumps(h, indent=2))
        return

    ssh_opts = []
    if h["ssh_port"]:
        ssh_opts += ["-p", str(h["ssh_port"])]
    if h["ssh_key"]:
        ssh_opts += ["-i", h["ssh_key"]]
    target = f"{h['ssh_user']}@{h['ssh_host']}" if h["ssh_user"] else h["ssh_host"]
    rsync_ssh = " ".join(["ssh"] + [shlex.quote(x) for x in ssh_opts])

    exports = {
        "GPU_HOST_ALIAS": h["alias"],
        "GPU_HOST": target,
        "GPU_SSH_HOST": h["ssh_host"],
        "GPU_SSH_PORT": str(h["ssh_port"]) if h["ssh_port"] else "",
        "GPU_SSH_USER": h["ssh_user"],
        "GPU_SSH_KEY": h["ssh_key"],
        "GPU_RSYNC_SSH": rsync_ssh,
        "GPU_DOCKER_CONTAINER": h["docker_container"],
        "GPU_DOCKER_WORKDIR": h["docker_workdir"],
        "GPU_MAX_PER_USER": str(h["max_gpus"]),
        "GPU_CPU_THREADS": str(h["cpu_threads"]),
        "GPU_REMOTE_ROOT": h["remote_root"],
        "GPU_CACHE_ROOT": h["cache_root"],
        "GPU_ENV_TYPE": h["env_type"],
        "GPU_ENV_NAME": h["env_name"],
        "GPU_VRAM_GB": str(h["vram_gb"]),
        "GPU_SHARED": "1" if h["shared"] else "0",
        "GPU_EPHEMERAL": "1" if h["ephemeral"] else "0",
        "GPU_AUTO_PUSH_ON_DONE": "1" if h["auto_push_on_done"] else "0",
    }
    for k, v in exports.items():
        print(f"export {k}={shlex.quote(v)}")


def cmd_list(cfg: dict, _args: argparse.Namespace) -> None:
    hosts = cfg.get("hosts", {})
    default_h = cfg.get("defaults", {}).get("default_host", "server1")
    print(f"{'ALIAS':<16} {'EN':<3} {'SSH_TARGET':<20} {'GPU':<12} {'VRAM':>5} {'CAP':>3} {'ENV':<15} {'FLAGS'}")
    print("-" * 92)
    for alias in hosts:
        h = resolve_host(cfg, alias)
        mark = "*" if alias == default_h else " "
        en = "yes" if h["enabled"] else "no"
        tgt = f"{h['ssh_user']}@{h['ssh_host']}" if h["ssh_user"] else h["ssh_host"]
        if h["ssh_port"]:
            tgt += f":{h['ssh_port']}"
        flags = []
        if h["shared"]:
            flags.append("shared")
        if h["ephemeral"]:
            flags.append("ephemeral")
        if h["docker_container"]:
            flags.append(f"docker:{h['docker_container']}")
        env_s = f"{h['env_type']}:{h['env_name']}" if h["env_name"] else h["env_type"]
        print(
            f"{mark}{alias:<15} {en:<3} {tgt[:20]:<20} {h['gpu_model'][:12]:<12} "
            f"{h['vram_gb']:>4}G {h['max_gpus']:>3} {env_s[:15]:<15} {','.join(flags) or '-'}"
        )


def cmd_status_all(cfg: dict, args: argparse.Namespace) -> None:
    hosts = [resolve_host(cfg, a) for a in cfg.get("hosts", {})]
    if not args.include_disabled:
        hosts = [h for h in hosts if h["enabled"]]
    if not hosts:
        print("No enabled hosts configured in hosts.toml / hosts.local.toml.")
        return

    with concurrent.futures.ThreadPoolExecutor(max_workers=min(8, len(hosts))) as pool:
        results = list(pool.map(lambda h: probe_host(h, timeout=args.timeout), hosts))

    if args.json:
        print(json.dumps(results, indent=2))
        return

    print(f"{'ALIAS':<15} {'STATE':<8} {'MODEL':<20} {'VRAM':>5} {'IDLE':<10} {'QUOTA':<7} {'TMUX':>4} {'DISK':>8}")
    print("-" * 86)
    for r in results:
        if r["state"] == "OFFLINE":
            print(f"{r['alias']:<15} {'OFFLINE':<8} {'-':<20} {'-':>5} {'-':<10} {'-':<7} {'-':>4}  {r.get('error', '')[:24]}")
            continue
        idle_s = ",".join(map(str, r["free_for_me"])) if r["free_for_me"] else "none"
        quota_s = f"{r['my_used']}/{r['max_gpus']}"
        disk_s = f"{r['disk_free_gb']:.0f}G" if r["disk_free_gb"] else "-"
        g_name = r["gpu_name"].replace("NVIDIA GeForce ", "").replace("NVIDIA ", "")
        print(
            f"{r['alias']:<15} {r['state']:<8} {g_name[:20]:<20} {r['vram_gb']:>4}G "
            f"{idle_s[:10]:<10} {quota_s:<7} {r['live_tmux']:>4} {disk_s:>8}"
        )


def cmd_pick_auto(cfg: dict, args: argparse.Namespace) -> None:
    hosts = [resolve_host(cfg, a) for a in cfg.get("hosts", {})]
    hosts = [h for h in hosts if h["enabled"]]
    if args.min_vram > 0:
        hosts = [h for h in hosts if h["vram_gb"] == 0 or h["vram_gb"] >= args.min_vram]
    if not hosts:
        sys.stderr.write(f"[gpu-use] No enabled hosts satisfy --min-vram {args.min_vram}.\n")
        sys.exit(1)

    with concurrent.futures.ThreadPoolExecutor(max_workers=min(8, len(hosts))) as pool:
        results = list(pool.map(lambda h: probe_host(h, timeout=args.timeout), hosts))

    eligible = []
    for r in results:
        if r["state"] != "ONLINE":
            continue
        if args.min_vram > 0 and r["vram_gb"] < args.min_vram:
            continue
        if args.count == 0:
            eligible.append(r)
            continue
        if len(r["free_for_me"]) >= args.count and r["remaining_quota"] >= args.count:
            eligible.append(r)

    if not eligible:
        sys.stderr.write(
            f"[gpu-use] No online provisioned host has {args.count} free GPU(s) with VRAM >= {args.min_vram}G.\n"
        )
        sys.exit(1)

    # Prefer persistent non-ephemeral hosts, then tightest VRAM fit, then most remaining quota.
    eligible.sort(
        key=lambda r: (
            1 if r["profile"]["ephemeral"] else 0,
            r["vram_gb"],
            -r["remaining_quota"],
            -len(r["free_for_me"]),
        )
    )
    print(eligible[0]["alias"])


def _toml_val(val: object) -> str:
    if isinstance(val, bool):
        return "true" if val else "false"
    if isinstance(val, int):
        return str(val)
    return json.dumps(str(val))


def _write_local_toml(path: Path, data: dict) -> None:
    lines: list[str] = ["# Managed by gpu-host (private local overrides, gitignored, chmod 600).", ""]
    for top_key in ("defaults", "nas"):
        sec = data.get(top_key)
        if isinstance(sec, dict) and sec:
            lines.append(f"[{top_key}]")
            for k, v in sec.items():
                lines.append(f"{k} = {_toml_val(v)}")
            lines.append("")
    hosts = data.get("hosts", {})
    if isinstance(hosts, dict):
        for alias, h_sec in hosts.items():
            if not isinstance(h_sec, dict):
                continue
            key_fmt = alias if alias.replace("_", "").replace("-", "").isalnum() else json.dumps(alias)
            lines.append(f"[hosts.{key_fmt}]")
            for k, v in h_sec.items():
                lines.append(f"{k} = {_toml_val(v)}")
            lines.append("")
    path.write_text("\n".join(lines).rstrip() + "\n", encoding="utf-8")
    os.chmod(path, 0o600)


def cmd_set_host(root: Path, args: argparse.Namespace) -> None:
    local_path = root / "hosts.local.toml"
    local_data: dict = {}
    if local_path.exists():
        with local_path.open("rb") as fh:
            local_data = tomllib.load(fh)
    hosts = local_data.setdefault("hosts", {})
    sec = dict(hosts.get(args.alias, {}))

    updates = {
        "ssh_host": args.ssh_host,
        "ssh_port": args.ssh_port,
        "ssh_user": args.ssh_user,
        "ssh_key": args.ssh_key,
        "gpu_model": args.gpu_model,
        "vram_gb": args.vram_gb,
        "gpu_arch": args.gpu_arch,
        "max_gpus": args.max_gpus,
        "cpu_threads": args.cpu_threads,
        "env_type": args.env_type,
        "env_name": args.env_name,
        "remote_root": args.remote_root,
        "cache_root": args.cache_root,
        "docker_container": args.docker_container,
        "docker_workdir": args.docker_workdir,
    }
    for k, v in updates.items():
        if v is not None:
            sec[k] = v
    if args.enable:
        sec["enabled"] = True
    elif args.disable:
        sec["enabled"] = False
    if args.shared:
        sec["shared"] = True
    elif args.dedicated:
        sec["shared"] = False
    if args.ephemeral:
        sec["ephemeral"] = True
        sec["auto_push_on_done"] = True
    elif args.persistent:
        sec["ephemeral"] = False

    if "ssh_host" not in sec:
        sec["ssh_host"] = args.alias
    if "enabled" not in sec:
        sec["enabled"] = True

    hosts[args.alias] = sec
    _write_local_toml(local_path, local_data)
    print(f"[gpu-host] Updated [hosts.{args.alias}] in {local_path} (chmod 600).")


def cmd_nas(cfg: dict, _args: argparse.Namespace) -> None:
    nas = dict(cfg.get("nas", {}))
    if nas.get("key_file"):
        nas["key_file"] = os.path.expanduser(str(nas["key_file"]))
    env_root = os.environ.get("GPU_NAS_ROOT", "").strip().strip("/")
    if env_root:
        nas["remote_root"] = env_root
    print(json.dumps(nas, indent=2))


def main() -> None:
    root = Path(os.environ.get("GPU_USE_ROOT", Path(__file__).resolve().parent.parent))
    cfg = load_config(root)

    parser = argparse.ArgumentParser(description="gpu-use host registry and scheduler")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_res = sub.add_parser("resolve")
    p_res.add_argument("host", nargs="?", default=None)
    p_res.add_argument("--json", action="store_true")
    p_res.set_defaults(func=cmd_resolve)

    p_list = sub.add_parser("list")
    p_list.set_defaults(func=cmd_list)

    p_st = sub.add_parser("status-all")
    p_st.add_argument("--json", action="store_true")
    p_st.add_argument("--include-disabled", action="store_true")
    p_st.add_argument("--timeout", type=int, default=3)
    p_st.set_defaults(func=cmd_status_all)

    p_pick = sub.add_parser("pick-auto")
    p_pick.add_argument("--count", type=int, default=1)
    p_pick.add_argument("--min-vram", type=int, default=0)
    p_pick.add_argument("--timeout", type=int, default=3)
    p_pick.set_defaults(func=cmd_pick_auto)

    p_nas = sub.add_parser("nas")
    p_nas.set_defaults(func=cmd_nas)

    p_set = sub.add_parser("set-host")
    p_set.add_argument("alias")
    p_set.add_argument("--ssh-host", default=None)
    p_set.add_argument("--ssh-port", type=int, default=None)
    p_set.add_argument("--ssh-user", default=None)
    p_set.add_argument("--ssh-key", default=None)
    p_set.add_argument("--gpu-model", default=None)
    p_set.add_argument("--vram-gb", type=int, default=None)
    p_set.add_argument("--gpu-arch", default=None)
    p_set.add_argument("--max-gpus", type=int, default=None)
    p_set.add_argument("--cpu-threads", type=int, default=None)
    p_set.add_argument("--env-type", choices=("conda", "uv", "venv"), default=None)
    p_set.add_argument("--env-name", default=None)
    p_set.add_argument("--remote-root", default=None)
    p_set.add_argument("--cache-root", default=None)
    p_set.add_argument("--docker-container", default=None)
    p_set.add_argument("--docker-workdir", default=None)
    p_set.add_argument("--enable", action="store_true")
    p_set.add_argument("--disable", action="store_true")
    p_set.add_argument("--shared", action="store_true")
    p_set.add_argument("--dedicated", action="store_true")
    p_set.add_argument("--ephemeral", action="store_true")
    p_set.add_argument("--persistent", action="store_true")

    args = parser.parse_args()
    if args.cmd == "set-host":
        cmd_set_host(root, args)
    else:
        args.func(cfg, args)


if __name__ == "__main__":
    main()
