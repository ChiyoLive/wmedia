"""Optional macOS load check around whole alternating H.264 timing groups."""
import csv
import ctypes
import os
import sys
import time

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


class LoadGuard:
    """Apply predeclared CPU limits without selecting on benchmark outcomes."""

    def __init__(self, path):
        self.cpu = MacCpu()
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
