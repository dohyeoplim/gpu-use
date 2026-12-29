#!/usr/bin/env python3
"""GPU status inspector and safety guard for shared GPU servers.

Enforces:
- Hard cap on GPUs per user (default: 2, via GPU_MAX_PER_USER or --max-gpus)
- Never allocate a GPU with active processes or >= 200 MiB VRAM used
- Counts both live GPU compute processes and live tmux session claims owned by current user
"""

import argparse
import getpass
import json
import os
import pwd
import shutil
import subprocess
import sys

IDLE_MEM_THRESHOLD_MIB = 200


def run_cmd(cmd):
    return subprocess.run(cmd, capture_output=True, text=True)


def get_pid_owner(pid: int) -> str:
    try:
        uid = os.stat(f"/proc/{pid}").st_uid
        return pwd.getpwuid(uid).pw_name
    except Exception:
        res = run_cmd(["ps", "-o", "user=", "-p", str(pid)])
        if res.returncode == 0 and res.stdout.strip():
            return res.stdout.strip()
        return "other"


def query_gpus():
    res = run_cmd([
        "nvidia-smi",
        "--query-gpu=index,uuid,name,memory.used,memory.total,utilization.gpu",
        "--format=csv,noheader,nounits",
    ])
    if res.returncode != 0:
        sys.stderr.write(f"[gpu-guard] nvidia-smi failed: {res.stderr.strip()}\n")
        sys.exit(2)

    gpus = {}
    uuid_to_idx = {}
    for line in res.stdout.splitlines():
        line = line.strip()
        if not line:
            continue
        parts = [p.strip() for p in line.split(",")]
        if len(parts) < 6:
            continue
        idx = int(parts[0])
        uuid = parts[1]
        gpus[idx] = {
            "index": idx,
            "uuid": uuid,
            "name": parts[2],
            "mem_used": int(float(parts[3])) if parts[3].replace(".", "", 1).isdigit() else 0,
            "mem_total": int(float(parts[4])) if parts[4].replace(".", "", 1).isdigit() else 0,
            "util": int(float(parts[5])) if parts[5].replace(".", "", 1).isdigit() else 0,
            "procs": [],
        }
        uuid_to_idx[uuid] = idx

    apps = run_cmd([
        "nvidia-smi",
        "--query-compute-apps=gpu_uuid,pid,process_name,used_memory",
        "--format=csv,noheader,nounits",
    ])
    if apps.returncode == 0:
        for line in apps.stdout.splitlines():
            line = line.strip()
            if not line or "No running processes" in line:
                continue
            parts = [p.strip() for p in line.split(",")]
            if len(parts) < 4:
                continue
            uuid, pid_s, pname, mem_s = parts[0], parts[1], parts[2], parts[3]
            idx = uuid_to_idx.get(uuid)
            if idx is None:
                continue
            try:
                pid = int(pid_s)
            except ValueError:
                continue
            owner = get_pid_owner(pid)
            mem = int(float(mem_s)) if mem_s.replace(".", "", 1).isdigit() else 0
            gpus[idx]["procs"].append({
                "pid": pid,
                "user": owner,
                "name": os.path.basename(pname),
                "mem": mem,
            })

    for g in gpus.values():
        g["idle"] = (len(g["procs"]) == 0) and (g["mem_used"] < IDLE_MEM_THRESHOLD_MIB)

    return gpus


def query_my_tmux_sessions():
    """Return list of user's tmux sessions with live status and bound CUDA_VISIBLE_DEVICES."""
    if not shutil.which("tmux"):
        return []
    panes = run_cmd(["tmux", "list-panes", "-a", "-F", "#{session_name}\t#{pane_dead}"])
    if panes.returncode != 0:
        return []

    session_live = {}
    for line in panes.stdout.splitlines():
        if "\t" not in line:
            continue
        sess, dead = line.split("\t", 1)
        is_live = (dead.strip() == "0")
        session_live[sess] = session_live.get(sess, False) or is_live

    sessions = []
    for sess, is_live in sorted(session_live.items()):
        env_res = run_cmd(["tmux", "show-environment", "-t", sess, "CUDA_VISIBLE_DEVICES"])
        cuda_val = ""
        if env_res.returncode == 0 and "=" in env_res.stdout:
            cuda_val = env_res.stdout.strip().split("=", 1)[1]
        gpu_ids = []
        for tok in cuda_val.split(","):
            tok = tok.strip()
            if tok.isdigit():
                gpu_ids.append(int(tok))
        sessions.append({
            "name": sess,
            "live": is_live,
            "cuda_visible_devices": cuda_val,
            "gpu_ids": sorted(set(gpu_ids)),
        })
    return sessions


def get_my_claimed_gpus(gpus, sessions, me):
    proc_gpus = set()
    for idx, g in gpus.items():
        if any(p["user"] == me for p in g["procs"]):
            proc_gpus.add(idx)

    tmux_gpus = set()
    for s in sessions:
        if s["live"]:
            for gid in s["gpu_ids"]:
                if gid in gpus:
                    tmux_gpus.add(gid)

    return proc_gpus, tmux_gpus, (proc_gpus | tmux_gpus)


def cmd_status(args):
    me = getpass.getuser()
    max_gpus = args.max_gpus
    gpus = query_gpus()
    sessions = query_my_tmux_sessions()
    proc_gpus, tmux_gpus, my_total = get_my_claimed_gpus(gpus, sessions, me)

    idle_ids = sorted(idx for idx, g in gpus.items() if g["idle"])
    free_for_me = sorted(idx for idx in idle_ids if idx not in tmux_gpus)

    disk = shutil.disk_usage(os.path.expanduser("~"))
    disk_info = {
        "total_gb": round(disk.total / (1024**3), 1),
        "used_gb": round(disk.used / (1024**3), 1),
        "free_gb": round(disk.free / (1024**3), 1),
        "pct": round(disk.used / disk.total * 100, 1) if disk.total else 0.0,
    }

    if args.json:
        print(json.dumps({
            "host": os.uname().nodename,
            "user": me,
            "max_gpus": max_gpus,
            "gpus": [gpus[i] for i in sorted(gpus)],
            "idle_gpus": idle_ids,
            "my_proc_gpus": sorted(proc_gpus),
            "my_tmux_gpus": sorted(tmux_gpus),
            "my_total_gpus": sorted(my_total),
            "tmux_sessions": sessions,
            "home_disk": disk_info,
        }, indent=2))
        return

    print(f"=== Host: {os.uname().nodename} | User: {me} | Limit: {len(my_total)}/{max_gpus} GPUs ===")
    print(f"{'IDX':>3}  {'MODEL':<24} {'VRAM (MiB)':>15} {'UTIL':>5}  {'STATE':<6}  OWNERS / PROCESSES")
    print("-" * 86)
    for idx in sorted(gpus):
        g = gpus[idx]
        state = "IDLE" if g["idle"] else "BUSY"
        if g["procs"]:
            owners = ", ".join(f"{p['user']}({p['pid']}:{p['mem']}MiB)" for p in g["procs"])
        elif not g["idle"]:
            owners = f"unknown({g['mem_used']}MiB)"
        else:
            owners = "-"
        if idx in tmux_gpus and idx not in proc_gpus:
            owners = f"{owners} [claimed by my tmux]" if owners != "-" else "[claimed by my tmux]"
        vram = f"{g['mem_used']}/{g['mem_total']}"
        print(f"{idx:>3}  {g['name'][:24]:<24} {vram:>15} {g['util']:>4}%  {state:<6}  {owners}")

    print("-" * 86)
    print(f"Idle GPUs          : {','.join(map(str, idle_ids)) if idle_ids else 'none'}")
    print(f"Recommended (free) : {','.join(map(str, reversed(free_for_me))) if free_for_me else 'none'} (high-index first)")
    print(f"My GPU usage       : {len(my_total)}/{max_gpus} (procs={sorted(proc_gpus)}, live_tmux={sorted(tmux_gpus)})")
    print(f"Home disk (~)      : {disk_info['free_gb']} GiB free / {disk_info['total_gb']} GiB ({disk_info['pct']}% used)")
    if sessions:
        print("My tmux sessions   :")
        for s in sessions:
            status = "live" if s["live"] else "exited"
            gstr = s["cuda_visible_devices"] if s["cuda_visible_devices"] else "locked"
            print(f"  - {s['name']:<24} [{status}] GPU={gstr}")
    else:
        print("My tmux sessions   : none")


def cmd_select(args):
    me = getpass.getuser()
    max_gpus = args.max_gpus
    gpus = query_gpus()
    sessions = query_my_tmux_sessions()
    proc_gpus, tmux_gpus, my_total = get_my_claimed_gpus(gpus, sessions, me)

    if args.gpus is not None:
        raw = [x.strip() for x in args.gpus.split(",") if x.strip() != ""]
        if not raw:
            print("")
            return
        selected = []
        for tok in raw:
            if not tok.isdigit():
                sys.stderr.write(f"[gpu-guard] Invalid GPU index: '{tok}'\n")
                sys.exit(1)
            gid = int(tok)
            if gid not in gpus:
                sys.stderr.write(f"[gpu-guard] GPU {gid} does not exist (valid: {sorted(gpus)})\n")
                sys.exit(1)
            if gid not in selected:
                selected.append(gid)

        if len(selected) > max_gpus:
            sys.stderr.write(
                f"[gpu-guard] DENIED: requested {len(selected)} GPUs ({selected}), "
                f"exceeds per-user limit ({max_gpus}).\n"
            )
            sys.exit(1)

        for gid in selected:
            g = gpus[gid]
            other_procs = [p for p in g["procs"] if p["user"] != me]
            if other_procs:
                who = ", ".join(sorted({p["user"] for p in other_procs}))
                sys.stderr.write(
                    f"[gpu-guard] DENIED: GPU {gid} is occupied by another user ({who}). "
                    f"Never touch occupied GPUs!\n"
                )
                sys.exit(1)
            if not g["idle"]:
                if args.allow_reuse and g["procs"] and all(p["user"] == me for p in g["procs"]):
                    continue
                sys.stderr.write(
                    f"[gpu-guard] DENIED: GPU {gid} is not idle (VRAM {g['mem_used']} MiB, "
                    f"procs={len(g['procs'])}). Pass --allow-reuse only for your own GPU.\n"
                )
                sys.exit(1)

        combined = my_total | set(selected)
        if len(combined) > max_gpus:
            sys.stderr.write(
                f"[gpu-guard] DENIED: you already hold GPUs {sorted(my_total)}; "
                f"adding {selected} would total {len(combined)} > limit ({max_gpus}).\n"
                f"Tip: stop/kill an old tmux session first or reuse your own GPU.\n"
            )
            sys.exit(1)

        print(",".join(map(str, selected)))
        return

    count = args.count
    if count < 0:
        sys.stderr.write(f"[gpu-guard] Invalid --count: {count}\n")
        sys.exit(1)
    if count == 0:
        print("")
        return
    if count > max_gpus:
        sys.stderr.write(
            f"[gpu-guard] DENIED: requested {count} GPUs, exceeds per-user limit ({max_gpus}).\n"
        )
        sys.exit(1)

    remaining_quota = max_gpus - len(my_total)
    if count > remaining_quota:
        sys.stderr.write(
            f"[gpu-guard] DENIED: you already hold {len(my_total)} GPU(s) {sorted(my_total)} "
            f"(procs={sorted(proc_gpus)}, live_tmux={sorted(tmux_gpus)}). "
            f"Remaining quota: {remaining_quota}, requested: {count}.\n"
        )
        sys.exit(1)

    # Prefer highest idle GPU indices first to avoid colliding with default-GPU-0 users
    candidates = sorted(
        (idx for idx, g in gpus.items() if g["idle"] and idx not in my_total),
        reverse=True,
    )
    if len(candidates) < count:
        sys.stderr.write(
            f"[gpu-guard] DENIED: only {len(candidates)} idle GPU(s) available ({candidates}), "
            f"requested {count}.\n"
        )
        sys.exit(1)

    chosen = sorted(candidates[:count])
    print(",".join(map(str, chosen)))


def main():
    default_max = int(os.environ.get("GPU_MAX_PER_USER", "2"))
    parser = argparse.ArgumentParser(description="Shared GPU server inspector & guard")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_stat = sub.add_parser("status", help="Show GPU, tmux, and disk status")
    p_stat.add_argument("--json", action="store_true")
    p_stat.add_argument("--max-gpus", type=int, default=default_max)
    p_stat.set_defaults(func=cmd_status)

    p_sel = sub.add_parser("select", help="Validate and select safe GPU IDs")
    grp = p_sel.add_mutually_exclusive_group()
    grp.add_argument("-n", "--count", type=int, default=1)
    grp.add_argument("-g", "--gpus", type=str, default=None)
    p_sel.add_argument("--max-gpus", type=int, default=default_max)
    p_sel.add_argument("--allow-reuse", action="store_true")
    p_sel.set_defaults(func=cmd_select)

    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
