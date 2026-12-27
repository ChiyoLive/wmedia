"""Paced packet observation, separate from unpaced process throughput (macOS/Linux)."""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import subprocess
import tempfile
import threading
import time

import corpus
import live_delay
import report
import tracks


def paced(case, cwd, ready):
    """Feed at source cadence. Charge backpressure to the original presentation deadline."""
    source, w, h, fps, n = case.src
    cmd, env = case.command()
    cmd[cmd.index(str(source))] = "/dev/stdin"
    if case.engine == "x264":
        cmd[-1:] = ["--verbose", "--demuxer", "raw", "-"]
    env["WMEDIA_PACKET_EVENTS"] = "1"
    events = []
    log = []
    size = w * h * 3 // 2
    period = float(1 / fps)
    with source.open("rb") as src, subprocess.Popen(cmd, env=env, cwd=cwd, stdin=subprocess.PIPE,
                                                     stderr=subprocess.PIPE, stdout=subprocess.DEVNULL) as proc:
        def read():
            for line in proc.stderr:
                now = time.monotonic()
                event = (live_delay.EVENT.match(line) if case.engine == "x264" else
                         re.match(rb"^packet (\d+)$", line))
                if event:
                    events.append((int(event[1]), now))
                else:
                    log.append(line)

        observer = threading.Thread(target=read)
        observer.start()
        try:
            ready.wait()
            start = time.monotonic()
            for i in range(n):
                raw = src.read(size)
                if len(raw) != size:
                    raise ValueError("truncated input")
                wait = start + i * period - time.monotonic()
                if wait > 0:
                    time.sleep(wait)
                proc.stdin.write(raw)
                proc.stdin.flush()
            proc.stdin.close()
            proc.wait(timeout=60)
        finally:
            if proc.poll() is None:
                proc.kill()
            observer.join()
    if proc.returncode or [i for i, _ in events] != list(range(n)):
        raise ValueError(f"{case.key} returned {len(events)} events for {n} frames: {b''.join(log)[-300:]!r}")
    path = cwd / "stream.264"
    tracks.check_idrs(path.read_bytes(), n, case.keyint, periodic=False)
    if case.mode == "live" and case.engine == "x264":
        pts = live_delay.presentation_order(path, n)
    elif case.mode == "live" and case.engine == "wmedia":
        pts = [int(r["pts"]) for r in report.rows(cwd / "latency.csv")]
    else:
        pts = list(range(n))
    if sorted(pts) != list(range(n)):
        raise ValueError("invalid packet order")
    return [stamp - start - index * period for index, (_, stamp) in zip(pts, events, strict=True)], corpus.digest(path)


def summarize(delays, fps):
    values = sorted(d for stream in delays for d in stream)
    if not values or values[0] < 0:
        raise ValueError("packet before scheduled input")
    return dict(p50=1000 * values[(len(values) - 1) // 2],
                p99=1000 * values[(len(values) * 99 - 1) // 100],
                late=sum(d * fps > 1 for d in values), samples=len(values),
                worst_late=max(sum(d * fps > 1 for d in stream) / len(stream) for stream in delays))


def measure(case, checked):
    if os.name != "posix":
        raise ValueError("the paced probe requires /dev/stdin")
    ready = threading.Barrier(case.streams, timeout=60)
    with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor(max_workers=case.streams) as pool:
        dirs = [Path(tmp) / str(i) for i in range(case.streams)]
        for d in dirs:
            d.mkdir()
        results = list(pool.map(lambda cwd: paced(case, cwd, ready), dirs))
    if case.engine != "x264" and any(digest != checked["sha256"] for _, digest in results):
        raise ValueError("paced output differs from quality run")
    return summarize([times for times, _ in results], float(case.source.fps))
