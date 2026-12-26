"""Wall time, CPU time and peak memory of one child process on every platform."""
from functools import cache
import os
from pathlib import Path
import re
import subprocess
import sys
import time

# CPU seconds of all children so far. Only Unix counts them for us.
children = 0.


def binary(name="wmedia_bench"):
    root = Path(__file__).resolve().parents[4]
    return root / "target/release" / (name + (".exe" if os.name == "nt" else ""))


def values(text):
    """Read the key=value lines that the Rust driver prints."""
    return dict(line.split("=", 1) for line in text.splitlines() if re.match(r"[a-z0-9_]+=", line))


def available_cpus():
    if hasattr(os, "sched_getaffinity"):
        return len(os.sched_getaffinity(0))
    return getattr(os, "process_cpu_count", os.cpu_count)() or 1


def windows_usage(proc):
    """Read CPU seconds and peak working set in MiB before Popen closes the handle."""
    import ctypes as ct
    from ctypes import wintypes as win

    class Counters(ct.Structure):
        _fields_ = [("cb", win.DWORD), ("faults", win.DWORD),
                    ("peak", ct.c_size_t), ("remaining", ct.c_size_t * 7)]

    handle = win.HANDLE(int(proc._handle))
    created, exited, kernel, user = (ct.c_uint64() for _ in range(4))
    if not ct.windll.kernel32.GetProcessTimes(handle, ct.byref(created), ct.byref(exited),
                                             ct.byref(kernel), ct.byref(user)):
        raise ct.WinError()
    mem = Counters()
    mem.cb = ct.sizeof(mem)
    if not ct.windll.psapi.GetProcessMemoryInfo(handle, ct.byref(mem), mem.cb):
        raise ct.WinError()
    return (kernel.value + user.value) / 1e7, mem.peak / 1048576


def timed(cmd, log, *, cwd=None, env=None, watch=None):
    """Return wall seconds, CPU seconds and peak memory in MiB. All output goes to the file `log`.

    `watch` gets the running process and returns when it has ended.
    """
    global children
    start = time.monotonic()
    with subprocess.Popen(list(map(str, cmd)), cwd=cwd, stdout=log, stderr=log, env=env) as proc:
        if watch:
            watch(proc)
        if os.name == "nt":
            proc.wait()
            elapsed = time.monotonic() - start
            cpu, mem = windows_usage(proc)
        else:
            _, status, usage = os.wait4(proc.pid, 0)
            elapsed = time.monotonic() - start
            proc.returncode = os.waitstatus_to_exitcode(status)
            mem = usage.ru_maxrss / (1048576 if sys.platform == "darwin" else 1024)
            cpu = usage.ru_utime + usage.ru_stime
        children += cpu
        if proc.returncode:
            raise subprocess.CalledProcessError(proc.returncode, cmd)
    return elapsed, cpu, mem


@cache
def machine():
    """Name of the processor, which is what the speed depends on."""
    if os.name == "nt":
        import winreg
        path = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, path) as key:
            name = winreg.QueryValueEx(key, "ProcessorNameString")[0]
    elif sys.platform == "darwin":
        name = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], check=True,
                              capture_output=True, text=True).stdout
    else:
        with open("/proc/cpuinfo", encoding="utf-8") as file:
            lines = [line.split(":", 1) for line in file if ":" in line]
        cpu = {key.strip(): value.strip() for key, value in lines}
        name = cpu.get("model name") or " ".join([os.uname().machine, cpu.get("CPU implementer", ""),
                                                   cpu.get("CPU part", "")])
    return " ".join(name.split())
