"""Keep other programs out of timings on macOS, Windows and Linux."""
from collections import deque
import csv
import ctypes
import os
import sys
import time

import process

PREFLIGHT_LIMIT = 0.8
GROUP_LIMIT = 1.0
RUN_LIMIT = 1.5


class BusyHost(RuntimeError):
    """A complete timing group may be retried without looking at its speeds."""


class MacCpu:
    def __init__(self):
        if sys.platform != "darwin":
            raise ValueError("the CPU load log requires macOS host_processor_info")
        import resource
        self.resource = resource
        self.lib = ctypes.CDLL(None)
        self.host = self.lib.mach_host_self()
        self.task = ctypes.c_uint.in_dll(self.lib, "mach_task_self_")
        self.cores = os.cpu_count()
        if not self.cores:
            raise RuntimeError("missing logical CPU count")

    def read(self):
        # host_statistics may return a cached snapshot on subsecond clips.
        # PROCESSOR_CPU_LOAD_INFO supplies user, system, idle and nice ticks
        # for each logical CPU in a Mach-allocated array.
        ticks = ctypes.POINTER(ctypes.c_uint)()
        cores = ctypes.c_uint()
        count = ctypes.c_uint()
        if self.lib.host_processor_info(self.host, 2, ctypes.byref(cores), ctypes.byref(ticks),
                                         ctypes.byref(count)):
            raise RuntimeError("cannot read CPU ticks")
        try:
            if cores.value != self.cores or count.value != 4 * self.cores:
                raise RuntimeError("CPU count changed")
            snapshot = tuple(ticks[:count.value])
        finally:
            size = ctypes.c_uint64(count.value * ctypes.sizeof(ctypes.c_uint))
            if self.lib.mach_vm_deallocate(self.task, ticks, size):
                raise RuntimeError("cannot release CPU ticks")
        usage = self.resource.getrusage(self.resource.RUSAGE_CHILDREN)
        return time.monotonic(), snapshot, usage.ru_utime + usage.ru_stime + time.process_time()

    def background(self, start, end):
        wall = end[0] - start[0]
        ticks = [(b - a) % (1 << 32) for a, b in zip(start[1], end[1])]
        if wall <= 0 or not sum(ticks):
            raise RuntimeError("empty CPU sampling interval")
        busy = self.cores * (1 - sum(ticks[2::4]) / sum(ticks))
        # Exclude this serial driver and its waited-for child. Sampling
        # granularity can make short intervals slightly negative.
        return max(0, busy - (end[2] - start[2]) / wall)


class BusyTime:
    """Cumulative busy and own CPU seconds over a wall-clock interval."""

    def background(self, start, end):
        wall, busy, own = (b - a for a, b in zip(start, end, strict=True))
        if wall <= 0 or busy < 0 or own < 0:
            raise RuntimeError("invalid CPU sampling interval")
        return max(0, (busy - own) / wall)


class LinuxCpu(BusyTime):
    def __init__(self):
        import resource
        self.resource = resource
        self.ticks = os.sysconf("SC_CLK_TCK")
        self.cpus = os.sched_getaffinity(0)
        self.cores = len(self.cpus)

    def busy(self, lines):
        # Count only CPUs on which this job can run. Linux includes guest
        # time in user/nice. Steal is lost VM capacity, not idle time.
        found = set()
        total = 0
        for line in lines:
            if not line.startswith("cpu"):
                break
            label, *fields = line.split()
            if label == "cpu" or int(label[3:]) not in self.cpus:
                continue
            found.add(int(label[3:]))
            user, nice, system, _, _, irq, softirq, steal = map(int, fields[:8])
            total += user + nice + system + irq + softirq + steal
        if found != self.cpus:
            raise RuntimeError("missing CPU counters in /proc/stat")
        return total / self.ticks

    def read(self):
        if os.sched_getaffinity(0) != self.cpus:
            raise RuntimeError("CPU affinity changed during measurement")
        with open("/proc/stat", encoding="ascii") as counters:
            busy = self.busy(counters)
        usage = self.resource.getrusage(self.resource.RUSAGE_CHILDREN)
        return time.monotonic(), busy, usage.ru_utime + usage.ru_stime + time.process_time()


class WindowsCpu(BusyTime):
    def __init__(self):
        self.cores = os.cpu_count()

    def read(self):
        # The kernel time includes the idle time.
        idle, kernel, user = (ctypes.c_uint64() for _ in range(3))
        if not ctypes.windll.kernel32.GetSystemTimes(ctypes.byref(idle), ctypes.byref(kernel), ctypes.byref(user)):
            raise ctypes.WinError()
        busy = (kernel.value + user.value - idle.value) / 1e7
        return time.monotonic(), busy, process.children + time.process_time()


def host():
    """Reads how many cores other programs use."""
    if sys.platform == "linux":
        return LinuxCpu()
    return WindowsCpu() if os.name == "nt" else MacCpu()


def idle(cpu, limit, retry):
    """A desktop may have frequent short bursts. Look for a full quiet second between them."""
    if isinstance(cpu, MacCpu):
        if retry:
            time.sleep(10)
        samples = deque([cpu.read()], maxlen=11)
        for sample in range(1, 6001):
            time.sleep(.1)
            samples.append(cpu.read())
            if len(samples) == 11 and cpu.background(samples[0], samples[-1]) <= limit:
                return
            if sample % 600 == 0:
                print(f"Waiting for a quiet second (at most {limit:.2f} other cores)", file=sys.stderr, flush=True)
    else:
        for _ in range(600):
            start = cpu.read()
            # A build has short breaks. After a disturbed run, wait for its end.
            time.sleep(10 if retry else 1)
            if cpu.background(start, cpu.read()) <= limit:
                return
    raise BusyHost("other programs keep the processor busy, so no speed is reliable")


def alone(cpu, run):
    """The result of `run` while other programs are quiet. Repeats it without looking at the result."""
    # The limits are for eight cores.
    scale = cpu.cores / 8
    for attempt in range(10):
        idle(cpu, PREFLIGHT_LIMIT * scale, attempt > 0)
        start = cpu.read()
        result = run()
        used = cpu.background(start, cpu.read())
        if used <= GROUP_LIMIT * scale:
            return result
        print(f"Other programs used {used:.1f} cores, so this run counts for nothing", file=sys.stderr, flush=True)
    raise BusyHost("other programs disturbed ten runs in a row")


class LoadGuard:
    """Apply predeclared CPU limits without selecting on benchmark outcomes."""

    def __init__(self, path):
        self.cpu = host()
        self.path = path
        with path.open("x") as file:
            csv.writer(file, lineterminator="\n").writerow(
                ["mode", "clip", "point", "attempt", "idle_checks", "before_cores",
                 "background_cores", "peak_run_cores", "accepted"])

    def run(self, key, measurements):
        for attempt in range(1, 6):
            for check in range(1, 121):
                start = self.cpu.read()
                time.sleep(1)
                before = self.cpu.background(start, self.cpu.read())
                if before <= PREFLIGHT_LIMIT:
                    break
            else:
                raise BusyHost(f"host busy for 120 s before {key}")
            start = prev = self.cpu.read()
            rows = []
            peak = 0
            for row in measurements():
                end = self.cpu.read()
                peak = max(peak, self.cpu.background(prev, end))
                prev = end
                rows.append(row)
            mean = self.cpu.background(start, prev)
            accepted = mean <= GROUP_LIMIT and peak <= RUN_LIMIT
            with self.path.open("a") as file:
                csv.writer(file, lineterminator="\n").writerow(
                    [*key, attempt, check, round(before, 4), round(mean, 4),
                     round(peak, 4), int(accepted)])
            if accepted:
                return rows
            print(f"Discarding busy timing group {key} attempt {attempt}", file=sys.stderr)
        raise BusyHost(f"five busy timing groups for {key}")
