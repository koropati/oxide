"""Measure the Oxide editor: time to first frame, idle memory, idle CPU.

Usage: python scripts/measure_ui.py <oxide-binary> [file] [--idle SECONDS] [--runs N]
Needs `psutil`. Works on Linux, macOS and Windows.

RSS counts shared libraries (GPU drivers can be ~100 MiB of it); USS is memory
unique to the process, i.e. what closing it would actually free. USS is skipped
on macOS: it needs task_for_pid, which can block on a Developer Tools
authorization prompt when not root.
"""
import argparse
import queue
import subprocess
import sys
import threading
import time

import psutil

MIB = 1024 * 1024


def first_line(stream, timeout):
    q = queue.Queue()
    threading.Thread(target=lambda: q.put(stream.readline()), daemon=True).start()
    try:
        return q.get(timeout=timeout).strip()
    except queue.Empty:
        return None


def measure(binary, file, idle):
    args = [binary, "--measure"] + ([file] if file else [])
    proc = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    try:
        line = first_line(proc.stdout, timeout=60)
        if not line or not line.startswith("first-frame-ms "):
            return {"error": f"no first frame (got {line!r}, exit={proc.poll()})"}
        time.sleep(idle)
        p = psutil.Process(proc.pid)
        p.cpu_percent(None)
        cpu = p.cpu_percent(interval=10)
        rss = p.memory_info().rss
        uss = None if sys.platform == "darwin" else p.memory_full_info().uss / MIB
        return {
            "first_frame_ms": int(line.split()[1]),
            "rss_mib": rss / MIB,
            "uss_mib": uss,
            "idle_cpu_pct": cpu,
        }
    finally:
        proc.kill()
        proc.wait(10)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("binary")
    ap.add_argument("file", nargs="?")
    ap.add_argument("--idle", type=float, default=30)
    ap.add_argument("--runs", type=int, default=3)
    a = ap.parse_args()
    print("| run | first frame (ms) | RSS (MiB) | USS (MiB) | idle CPU (%) |")
    print("|---|---|---|---|---|")
    ok = True
    for run in range(1, a.runs + 1):
        r = measure(a.binary, a.file, a.idle)
        if "error" in r:
            ok = False
            print(f"| {run} | {r['error']} | | | |")
        else:
            uss = "n/a" if r["uss_mib"] is None else f"{r['uss_mib']:.0f}"
            print(f"| {run} | {r['first_frame_ms']} | {r['rss_mib']:.0f} | {uss} | {r['idle_cpu_pct']:.2f} |", flush=True)
    raise SystemExit(0 if ok else 1)


if __name__ == "__main__":
    main()
