"""CPU time of a single thread of a child process.

FFmpeg runs a codec in a thread with its name, for example `enc0:0:libopus`.
The time of that thread leaves out reading, converting and writing, which
matter next to a codec that runs hundreds of times faster than real time.
"""
from functools import cache
import os
from pathlib import Path
import sys
import time

import process

STEP = 0.004


class WindowsThreads:
    """Counts cycles. A handle keeps the count after the end of its thread."""

    def __init__(self):
        import ctypes as ct
        from ctypes import wintypes as win

        class Entry(ct.Structure):
            _fields_ = [("size", win.DWORD), ("usage", win.DWORD), ("thread", win.DWORD), ("process", win.DWORD),
                        ("base", win.LONG), ("delta", win.LONG), ("flags", win.DWORD)]
        self.ct, self.win, self.entry = ct, win, Entry
        self.lib = lib = ct.WinDLL("kernel32", use_last_error=True)
        lib.CreateToolhelp32Snapshot.restype = lib.OpenThread.restype = win.HANDLE
        lib.GetCurrentThread.restype = win.HANDLE
        lib.CloseHandle.argtypes = [win.HANDLE]
        lib.Thread32First.argtypes = lib.Thread32Next.argtypes = [win.HANDLE, ct.POINTER(Entry)]
        lib.QueryThreadCycleTime.argtypes = [win.HANDLE, ct.POINTER(ct.c_uint64)]
        lib.GetThreadDescription.argtypes = [win.HANDLE, ct.POINTER(ct.c_void_p)]
        lib.LocalFree.argtypes = [ct.c_void_p]

    def cycles(self, handle):
        count = self.ct.c_uint64()
        if not self.lib.QueryThreadCycleTime(handle, self.ct.byref(count)):
            raise self.ct.WinError(self.ct.get_last_error())
        return count.value

    @cache
    def rate(self):
        """Cycles per second. An interruption can only make one trial slower."""
        own, best = self.lib.GetCurrentThread(), 0
        for _ in range(10):
            start, before = time.perf_counter(), self.cycles(own)
            while time.perf_counter() - start < 0.02:
                pass
            best = max(best, (self.cycles(own) - before) / (time.perf_counter() - start))
        return best

    def ids(self, pid):
        ct = self.ct
        # The list of all threads of the system.
        snapshot = self.lib.CreateToolhelp32Snapshot(4, 0)
        entry = self.entry(size=ct.sizeof(self.entry))
        more = self.lib.Thread32First(snapshot, ct.byref(entry))
        while more:
            if entry.process == pid:
                yield entry.thread
            more = self.lib.Thread32Next(snapshot, ct.byref(entry))
        self.lib.CloseHandle(snapshot)

    def name(self, handle):
        text = self.ct.c_void_p()
        if self.lib.GetThreadDescription(handle, self.ct.byref(text)) < 0:
            return ""
        name = self.ct.wstring_at(text)
        self.lib.LocalFree(text)
        return name

    def watch(self, proc, name):
        """The seconds of the first thread with this name, or nothing."""
        handles, found = {}, None
        try:
            # Listing all threads takes a while and would disturb the codec, so stop when it is there.
            while not found and proc.poll() is None:
                for thread in self.ids(proc.pid):
                    if thread not in handles and (handle := self.lib.OpenThread(0x1840, False, thread)):
                        handles[thread] = handle
                # A thread gets its name after it has started.
                found = next((handle for handle in handles.values() if self.name(handle) == name), None)
                time.sleep(STEP)
            proc.wait()
            return self.cycles(found) / self.rate() if found else 0
        finally:
            for handle in handles.values():
                self.lib.CloseHandle(handle)


class LinuxThreads:
    """Reads the time that the scheduler gave to a thread, up to a few milliseconds before its end."""

    def __init__(self, root=Path("/proc")):
        self.root = root

    def read(self, pid, name):
        """Paths of the threads with this name."""
        for task in (self.root / str(pid) / "task").glob("*"):
            try:
                if (task / "comm").read_text().strip() == name:
                    yield task / "schedstat"
            except OSError:
                continue

    def watch(self, proc, name):
        """The seconds of the first thread with this name, or nothing."""
        path, spent = None, 0
        # Leave the child for the caller, who asks for its memory.
        while os.waitid(os.P_PID, proc.pid, os.WEXITED | os.WNOWAIT | os.WNOHANG) is None:
            path = path or next(self.read(proc.pid, name), None)
            try:
                spent = int(path.read_text().split()[0]) / 1e9 if path else 0
            except (OSError, IndexError):
                pass
            time.sleep(STEP)
        return spent


class MacThreads:
    """Read the named thread's user and system nanoseconds. Leave wait4 to process.timed."""

    def __init__(self):
        import ctypes as ct

        class Info(ct.Structure):
            # proc_threadinfo from sys/proc_info.h
            _fields_ = [("user", ct.c_uint64), ("system", ct.c_uint64),
                        ("state", ct.c_int32 * 8), ("name", ct.c_char * 64)]

        self.info = Info
        self.ct = ct
        self.read = ct.CDLL("/usr/lib/libproc.dylib").proc_pidinfo
        self.read.argtypes = [ct.c_int, ct.c_int, ct.c_uint64, ct.c_void_p, ct.c_int]
        self.read.restype = ct.c_int

    def ids(self, pid):
        threads = (self.ct.c_uint64 * 256)()
        size = self.read(pid, 6, 0, threads, self.ct.sizeof(threads))  # PROC_PIDLISTTHREADS
        return threads[:max(size // 8, 0)]

    def sample(self, pid, tid, name):
        ct = self.ct
        info = self.info()
        if (self.read(pid, 5, tid, ct.byref(info), ct.sizeof(info)) == ct.sizeof(info)  # PROC_PIDTHREADINFO
                and info.name == name):
            return (info.user + info.system) / 1e9
        return None

    def watch(self, proc, name):
        name = name.encode()
        tid, spent = None, 0
        while True:
            if tid is None:
                ids = self.ids(proc.pid)
                if not ids:
                    break
                tid = next((i for i in ids if self.sample(proc.pid, i, name) is not None), None)
            if tid is not None:
                value = self.sample(proc.pid, tid, name)
                if value is None:
                    break
                spent = max(spent, value)
            time.sleep(.001)
        return spent


@cache
def clock():
    if os.name == "nt":
        return WindowsThreads()
    if sys.platform == "linux":
        return LinuxThreads()
    if sys.platform == "darwin":
        return MacThreads()
    raise ValueError("the FFmpeg thread timer requires Windows, Linux or macOS")


def timed(cmd, log, name):
    """Return the CPU seconds of a named thread, then those of the process and its peak memory in MiB."""
    source, spent = clock(), []
    _, cpu, memory = process.timed(cmd, log, watch=lambda proc: spent.append(source.watch(proc, name)))
    if not spent[0]:
        raise ValueError(f"{cmd[0]} has no thread {name}")
    return spent[0], cpu, memory
