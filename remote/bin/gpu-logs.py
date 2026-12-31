#!/usr/bin/env python3
"""Ergonomic remote log browser, cleaner, grepper, and live follower for gpu-use."""

import argparse
import datetime
import os
import re
import shutil
import subprocess
import sys
import time

ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07")
SEP_RE = re.compile(r"^={20,}$")
EXIT_RE = re.compile(r"\[gpu-run\] Finished: .*? \| Exit code: (-?\d+)")
SESS_RE = re.compile(r"^\[gpu-run\] Session\s*:\s*(.+)$", re.MULTILINE)
GPU_RE = re.compile(r"^\[gpu-run\] GPUs\s*:\s*(.+)$", re.MULTILINE)
WORKDIR_RE = re.compile(r"^\[gpu-run\] Workdir\s*:\s*(.+)$", re.MULTILINE)
FNAME_TS_RE = re.compile(r"^(.+)_(\d{8}-\d{6})\.log$")
TQDM_BAR_RE = re.compile(
    r"^(?P<bar>(?:(?P<label>[^|\r\n]*?):\s*)?\s*\d{1,3}%\|[^|\r\n]*\|\s*\d+(?:\.\d+)?[kMGT]?/\d+(?:\.\d+)?[kMGT]?\s*\[[^\]\r\n]*\])(?P<rest>.*)$"
)


def clean_line(raw: str, keep_ansi: bool = False) -> str:
    """Collapse carriage-return (tqdm) overwrites to the latest non-empty frame."""
    line = raw.rstrip("\n")
    if "\r" in line:
        parts = [p for p in line.split("\r") if p.strip()]
        line = parts[-1] if parts else ""
    if not keep_ansi:
        line = ANSI_RE.sub("", line)
    return line


def parse_tqdm(line: str):
    """If line starts with a tqdm bar, return (label_key, bar_text, trailing_text); else None."""
    m = TQDM_BAR_RE.match(line)
    if not m:
        return None
    label = (m.group("label") or "__anon__").strip()
    bar = m.group("bar").strip()
    rest = m.group("rest").strip()
    return label, bar, rest


def collapse_lines(raw_lines, raw: bool = False):
    """Clean \\r frames and collapse consecutive tqdm lines sharing the same label into 1 line."""
    if raw:
        return [l.rstrip("\n") for l in raw_lines]

    out = []  # list of (tqdm_label_or_None, text)
    for raw_l in raw_lines:
        c = clean_line(raw_l)
        parsed = parse_tqdm(c)
        if parsed is None:
            out.append((None, c))
            continue
        label, bar, rest = parsed
        if out and out[-1][0] == label:
            out[-1] = (label, bar)
        else:
            out.append((label, bar))
        if rest:
            out.append((None, rest))
    return [text for _, text in out]


def human_size(n: int) -> str:
    for unit in ("B", "K", "M", "G"):
        if n < 1024 or unit == "G":
            return f"{n:.0f}{unit}" if unit == "B" else f"{n:.1f}{unit}"
        n /= 1024.0
    return f"{n:.1f}G"


def live_tmux_sessions():
    """Return dict of {session_name: gpu_str} for tmux sessions with live panes."""
    if not shutil.which("tmux"):
        return {}
    res = subprocess.run(
        ["tmux", "list-panes", "-a", "-F", "#{session_name}\t#{pane_dead}"],
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        return {}
    live = set()
    for line in res.stdout.splitlines():
        if "\t" not in line:
            continue
        sess, dead = line.split("\t", 1)
        if dead.strip() == "0":
            live.add(sess)
    out = {}
    for sess in sorted(live):
        env_res = subprocess.run(
            ["tmux", "show-environment", "-t", sess, "CUDA_VISIBLE_DEVICES"],
            capture_output=True,
            text=True,
        )
        g = ""
        if env_res.returncode == 0 and "=" in env_res.stdout:
            g = env_res.stdout.strip().split("=", 1)[1]
        out[sess] = g or "locked"
    return out


def parse_log_meta(path: str, live_sessions: dict, claimed_live: set):
    st = os.stat(path)
    fname = os.path.basename(path)
    size = st.st_size
    mtime = st.st_mtime

    head_text = ""
    tail_text = ""
    try:
        with open(path, "rb") as f:
            head_text = f.read(2048).decode("utf-8", errors="replace")
            if size > 16384:
                f.seek(size - 16384)
            else:
                f.seek(0)
            tail_text = f.read().decode("utf-8", errors="replace")
    except OSError:
        pass

    m_sess = SESS_RE.search(head_text)
    if m_sess:
        session = m_sess.group(1).strip()
    else:
        m_fn = FNAME_TS_RE.match(fname)
        session = m_fn.group(1) if m_fn else fname

    m_gpu = GPU_RE.search(head_text)
    gpu = m_gpu.group(1).strip() if m_gpu else "-"
    if gpu == "none":
        gpu = "cpu"

    m_wd = WORKDIR_RE.search(head_text)
    workdir = m_wd.group(1).strip().rstrip("/") if m_wd else ""
    home_dir = os.path.expanduser("~").rstrip("/")
    if not workdir or workdir in ("/", "~", home_dir, "/root"):
        project = ""
    else:
        project = os.path.basename(workdir)

    exit_code = None
    m_exit = None
    for m_exit in EXIT_RE.finditer(tail_text):
        pass
    if m_exit:
        exit_code = int(m_exit.group(1))

    is_running = False
    if exit_code is None and session in live_sessions and session not in claimed_live:
        is_running = True
        claimed_live.add(session)
        if gpu == "-" and live_sessions[session] != "locked":
            gpu = live_sessions[session]

    if is_running:
        state = "RUN"
    elif exit_code == 0:
        state = "OK"
    elif exit_code is not None:
        state = f"ERR({exit_code})"
    else:
        state = "STOP"

    # Extract last meaningful cleaned line from tail
    last_line = ""
    for raw in reversed(tail_text.splitlines()):
        c = clean_line(raw).strip()
        if not c or SEP_RE.match(c) or c.startswith("[gpu-run] "):
            continue
        last_line = c
        break

    return {
        "path": path,
        "fname": fname,
        "session": session,
        "project": project,
        "gpu": gpu,
        "state": state,
        "running": is_running,
        "exit_code": exit_code,
        "size": size,
        "mtime": mtime,
        "last_line": last_line,
    }


def collect_logs(log_dir: str):
    live = live_tmux_sessions()
    if not os.path.isdir(log_dir):
        return [], live

    files = []
    for name in os.listdir(log_dir):
        if not name.endswith(".log"):
            continue
        full = os.path.join(log_dir, name)
        if os.path.isfile(full):
            try:
                files.append((os.path.getmtime(full), full))
            except OSError:
                pass
    # Sort newest first before claiming live sessions so only the newest log per session is RUN
    files.sort(key=lambda x: x[0], reverse=True)

    claimed_live = set()
    entries = [parse_log_meta(p, live, claimed_live) for _, p in files]
    # Put running jobs at the very top (newest first), then finished jobs (newest first)
    entries.sort(key=lambda e: (0 if e["running"] else 1, -e["mtime"]))
    return entries, live


def colorize(text: str, code: str, use_color: bool) -> str:
    if not use_color:
        return text
    return f"\x1b[{code}m{text}\x1b[0m"


def format_state(state: str, use_color: bool) -> str:
    padded = f"{state:<8}"
    if state == "RUN":
        return colorize(padded, "1;32", use_color)
    if state == "OK":
        return colorize(padded, "36", use_color)
    if state.startswith("ERR"):
        return colorize(padded, "1;31", use_color)
    return colorize(padded, "33", use_color)


def print_list(entries, live, limit: int, use_color: bool, compact_tsv: bool = False, picker: bool = False, tui_picker: bool = False):
    shown = entries[:limit] if limit > 0 else entries
    if tui_picker:
        for idx, e in enumerate(shown, 1):
            ts = datetime.datetime.fromtimestamp(e["mtime"]).strftime("%m-%d %H:%M")
            st_s = format_state(e["state"], use_color)
            display = f"{idx:>2}  {st_s} {e['gpu']:<4} {ts:<11} {human_size(e['size']):>6}  {e['session']}"
            print(f"{e['fname']}\t{e['session']}\t{e.get('project', '')}\t{display}")
        return
    if picker:
        for idx, e in enumerate(shown, 1):
            ts = datetime.datetime.fromtimestamp(e["mtime"]).strftime("%m-%d %H:%M")
            st_s = format_state(e["state"], use_color)
            display = f"{idx:>2}  {st_s} {e['gpu']:<4} {ts:<11} {human_size(e['size']):>6}  {e['session']}"
            print(f"{e['fname']}\t{e['session']}\t{display}")
        return
    if compact_tsv:
        for idx, e in enumerate(shown, 1):
            ts = datetime.datetime.fromtimestamp(e["mtime"]).strftime("%m-%d %H:%M")
            preview = e["last_line"][:90]
            print(f"{idx}\t{e['state']}\t{e['gpu']}\t{ts}\t{e['session']}\t{e['fname']}\t{preview}")
        return

    if not shown:
        print("No logs found in ~/logs.")
    else:
        term_w = shutil.get_terminal_size((120, 24)).columns
        header = f"{'#':>2}  {'STATE':<8} {'GPU':<4} {'TIME':<11} {'SIZE':>6}  {'SESSION':<20} LAST LINE"
        print(header)
        print("-" * min(term_w, 120))
        prefix_len = 2 + 2 + 8 + 1 + 4 + 1 + 11 + 1 + 6 + 2 + 20 + 1
        max_preview = max(24, term_w - prefix_len)

        for idx, e in enumerate(shown, 1):
            ts = datetime.datetime.fromtimestamp(e["mtime"]).strftime("%m-%d %H:%M")
            sess = e["session"][:20]
            preview = e["last_line"]
            if len(preview) > max_preview:
                preview = preview[: max_preview - 1] + "…"
            st_s = format_state(e["state"], use_color)
            print(f"{idx:>2}  {st_s} {e['gpu']:<4} {ts:<11} {human_size(e['size']):>6}  {sess:<20} {preview}")

        if len(entries) > len(shown):
            print(f"... ({len(entries) - len(shown)} older logs hidden; use --all to show all)")

    logged_live = {e["session"] for e in entries if e["running"]}
    extra_live = {k: v for k, v in live.items() if k not in logged_live}
    if extra_live:
        items = ", ".join(f"{k}(GPU={v})" for k, v in sorted(extra_live.items()))
        print(f"\nOther live tmux sessions: {items}")

    print("\nQuick tips: gpu-logs -i (interactive) | gpu-logs 1 | gpu-logs 1 -f | gpu-logs -a | gpu-logs <kw> -g <grep>")


def resolve_target(target: str, entries):
    if not entries:
        return None
    if target.isdigit():
        idx = int(target)
        if 1 <= idx <= len(entries):
            return entries[idx - 1]
        return None
    if target in ("latest", "last"):
        return entries[0]

    # Exact filename or exact session name
    for e in entries:
        if e["fname"] == target or e["session"] == target:
            return e
    # Prefix match (case-insensitive)
    tl = target.lower()
    for e in entries:
        if e["session"].lower().startswith(tl) or e["fname"].lower().startswith(tl):
            return e
    # Substring match (case-insensitive)
    for e in entries:
        if tl in e["session"].lower() or tl in e["fname"].lower():
            return e
    return None


def read_tail_lines(path: str, n: int, raw: bool = False):
    """Efficiently read and collapse enough tail lines from a potentially large file."""
    with open(path, "rb") as f:
        f.seek(0, os.SEEK_END)
        file_size = f.tell()
        if file_size == 0:
            return []
        chunk_size = 65536
        pos = file_size
        buf = b""
        while pos > 0:
            read_sz = min(chunk_size, pos)
            pos -= read_sz
            f.seek(pos)
            buf = f.read(read_sz) + buf
            text = buf.decode("utf-8", errors="replace")
            raw_lines = text.splitlines()
            # Drop potentially partial leading line unless at BOF
            if pos > 0 and raw_lines:
                raw_lines = raw_lines[1:]
            collapsed = collapse_lines(raw_lines, raw=raw)
            if len(collapsed) >= n or len(buf) >= 8 * 1024 * 1024:
                return collapsed[-n:]
    text = buf.decode("utf-8", errors="replace")
    return collapse_lines(text.splitlines(), raw=raw)[-n:]


def grep_file(path: str, pattern: str, n: int, raw: bool = False):
    rx = re.compile(pattern, re.IGNORECASE)
    with open(path, "r", encoding="utf-8", errors="replace") as f:
        lines = collapse_lines(f, raw=raw)
    matches = [l for l in lines if rx.search(l)]
    return matches[-n:] if n > 0 else matches


def show_entry(entry, lines: int, raw: bool, grep_pat: str | None, use_color: bool):
    title = f"=== [{entry['state']}] {entry['session']} (GPU={entry['gpu']}) — {entry['fname']} ==="
    print(colorize(title, "1;34", use_color))
    if grep_pat:
        out = grep_file(entry["path"], grep_pat, lines, raw=raw)
        if not out:
            print(f"(no lines matching /{grep_pat}/i)")
        else:
            for l in out:
                print(l)
    else:
        for l in read_tail_lines(entry["path"], lines, raw=raw):
            print(l)


def follow_entries(entries_to_follow, lines: int, raw: bool, grep_pat: str | None, use_color: bool):
    rx = re.compile(grep_pat, re.IGNORECASE) if grep_pat else None
    multi = len(entries_to_follow) > 1
    in_place_tty = sys.stdout.isatty() and not raw
    colors = ["32", "36", "33", "35"]

    # Print initial tail and capture current EOF offsets
    states = []
    for i, e in enumerate(entries_to_follow):
        show_entry(e, lines, raw=raw, grep_pat=grep_pat, use_color=use_color)
        try:
            offset = os.path.getsize(e["path"])
        except OSError:
            offset = 0
        states.append({
            "entry": e,
            "offset": offset,
            "buf": "",
            "color": colors[i % len(colors)],
        })

    print(colorize("--- following live output (Ctrl-C to stop) ---", "2", use_color), flush=True)

    on_prog = False
    last_prog_key = None

    def emit_normal(prefix: str, text: str):
        nonlocal on_prog, last_prog_key
        if rx and not rx.search(text):
            return
        if on_prog:
            sys.stdout.write("\n")
            on_prog = False
            last_prog_key = None
        print(f"{prefix}{text}", flush=True)

    def emit_prog(sess: str, prefix: str, label: str, bar: str):
        nonlocal on_prog, last_prog_key
        if rx and not rx.search(bar):
            return
        key = (sess, label)
        if in_place_tty:
            cols = shutil.get_terminal_size((120, 24)).columns
            plain_prefix = ANSI_RE.sub("", prefix)
            max_bar = max(20, cols - len(plain_prefix) - 1)
            shown_bar = bar if len(bar) <= max_bar else bar[: max_bar - 1] + "…"
            if on_prog and key != last_prog_key:
                sys.stdout.write("\n")
            sys.stdout.write(f"\r\x1b[2K{prefix}{shown_bar}")
            sys.stdout.flush()
            on_prog = True
            last_prog_key = key
        else:
            print(f"{prefix}{bar}", flush=True)

    def emit_cleaned(sess: str, prefix: str, c: str):
        parsed = parse_tqdm(c)
        if parsed is None:
            emit_normal(prefix, c)
            return
        label, bar, rest = parsed
        emit_prog(sess, prefix, label, bar)
        if rest:
            emit_normal(prefix, rest)

    try:
        while True:
            had_output = False
            for st in states:
                path = st["entry"]["path"]
                sess = st["entry"]["session"]
                try:
                    sz = os.path.getsize(path)
                except OSError:
                    continue
                if sz < st["offset"]:
                    st["offset"] = 0
                if sz == st["offset"]:
                    continue
                with open(path, "rb") as f:
                    f.seek(st["offset"])
                    chunk = f.read(sz - st["offset"])
                    st["offset"] = f.tell()
                if not chunk:
                    continue
                had_output = True
                text = st["buf"] + chunk.decode("utf-8", errors="replace")
                prefix = (
                    colorize(f"[{sess}] ", st["color"], use_color)
                    if multi
                    else ""
                )
                if raw:
                    if multi:
                        for part in text.splitlines(keepends=True):
                            sys.stdout.write(prefix + part)
                    else:
                        sys.stdout.write(text)
                    st["buf"] = ""
                    sys.stdout.flush()
                    continue

                parts = text.split("\n")
                complete = parts[:-1]
                rem = parts[-1]
                for ln in complete:
                    c = clean_line(ln)
                    emit_cleaned(sess, prefix, c)
                if "\r" in rem:
                    c = clean_line(rem)
                    if c:
                        emit_cleaned(sess, prefix, c)
                    st["buf"] = ""
                else:
                    st["buf"] = rem

            if not had_output:
                time.sleep(0.25)
    except KeyboardInterrupt:
        if on_prog:
            sys.stdout.write("\n")
            sys.stdout.flush()
        else:
            print()


def main():
    parser = argparse.ArgumentParser(description="Inspect and follow remote gpu-use logs")
    parser.add_argument("target", nargs="?", default=None)
    parser.add_argument("-n", "--lines", type=int, default=40)
    parser.add_argument("-f", "--follow", action="store_true")
    parser.add_argument("-a", "--active", action="store_true")
    parser.add_argument("-g", "--grep", default=None)
    parser.add_argument("--all", action="store_true", dest="show_all")
    parser.add_argument("--raw", action="store_true")
    parser.add_argument("--tsv", action="store_true", help="Machine-readable list for picker")
    parser.add_argument("--picker", action="store_true", help="fzf-ready tab-delimited colored list")
    parser.add_argument("--tui-picker", action="store_true", help="tab-delimited list with project column")
    parser.add_argument("--project", default=None, help="Filter logs by project directory name")
    parser.add_argument("--resolve-session", action="store_true", help="Print tmux session name for target")
    parser.add_argument("--color", action="store_true", help="Force ANSI colors")
    args = parser.parse_args()

    use_color = args.color or sys.stdout.isatty()
    log_dir = os.path.expanduser("~/logs")
    entries, live = collect_logs(log_dir)
    if args.project:
        entries = [e for e in entries if e.get("project") == args.project]

    if args.resolve_session:
        if not args.target:
            running = [e for e in entries if e["running"]]
            e = running[0] if running else (entries[0] if entries else None)
        else:
            e = resolve_target(args.target, entries)
        if not e:
            sys.stderr.write(f"[gpu-logs] No log matching '{args.target}'\n")
            sys.exit(1)
        print(e["session"])
        return

    if args.tui_picker:
        print_list(entries, live, limit=0 if args.show_all else 40, use_color=use_color, tui_picker=True)
        return

    if args.picker:
        print_list(entries, live, limit=0 if args.show_all else 30, use_color=use_color, picker=True)
        return

    if args.tsv:
        print_list(entries, live, limit=0 if args.show_all else 20, use_color=False, compact_tsv=True)
        return

    # Mode 1: Active jobs (-a) OR follow without target (-f)
    if args.active or (args.follow and not args.target):
        running = [e for e in entries if e["running"]]
        targets = running if running else entries[:1]
        if not targets:
            print("No logs found in ~/logs.")
            return
        if not running and args.active:
            print("(no currently running jobs; showing most recent log)\n")
        if args.follow:
            follow_entries(targets, lines=args.lines, raw=args.raw, grep_pat=args.grep, use_color=use_color)
        else:
            per_job_lines = args.lines if args.lines != 40 else 20
            for idx, e in enumerate(targets):
                if idx > 0:
                    print()
                show_entry(e, lines=per_job_lines, raw=args.raw, grep_pat=args.grep, use_color=use_color)
        return

    # Mode 2: Overview list (no target)
    if not args.target:
        print_list(entries, live, limit=0 if args.show_all else 15, use_color=use_color)
        return

    # Mode 3: Specific target (index, exact, prefix, or substring)
    entry = resolve_target(args.target, entries)
    if not entry:
        sys.stderr.write(f"[gpu-logs] No log matching '{args.target}' in ~/logs\n")
        sys.exit(1)

    if args.follow:
        follow_entries([entry], lines=args.lines, raw=args.raw, grep_pat=args.grep, use_color=use_color)
    else:
        show_entry(entry, lines=args.lines, raw=args.raw, grep_pat=args.grep, use_color=use_color)


if __name__ == "__main__":
    main()
