"""Run or inspect wmedia benchmarks. Select inputs explicitly for every measurement."""
import argparse
from importlib import import_module
from pathlib import Path
import sys
import subprocess

TOOLS = Path(__file__).resolve().parent
# Import one component only. Its local helpers can keep their short module names.
COMPONENTS = {
    "references": ("common", "references"),
    "file": ("file", "playback"),
    "video scale": ("video/scale", "scale"),
    "video enc h264": ("video/enc", "encode"),
    "video dec h264": ("video/dec", "decode"),
    "video dec h265": ("video/dec", "decode"),
    "video dec vp8": ("video/dec", "decode"),
    "video dec vp9": ("video/dec", "decode"),
    "video dec av1": ("video/dec", "decode"),
    "audio enc aac": ("audio/enc", "encode"),
    "audio enc opus": ("audio/enc", "encode"),
    "audio dec aac": ("audio/dec", "decode"),
    "audio dec opus": ("audio/dec", "decode"),
    "mux mp4": ("mux", "mux"),
    "mux fmp4": ("mux", "mux"),
    "mux flv": ("mux", "mux"),
    "mux ts": ("mux", "mux"),
    "demux mp4": ("mux", "demux"),
    "demux fmp4": ("mux", "demux"),
    "demux flv": ("mux", "demux"),
    "demux mkv": ("mux", "demux"),
    "demux ts": ("mux", "demux"),
}


def main(argv):
    commands = {tuple(key.split()): target for key, target in COMPONENTS.items()}
    prefix = ()
    while prefix not in commands:
        choices = sorted({key[len(prefix)] for key in commands if key[:len(prefix)] == prefix})
        if not argv or argv[0] not in choices:
            parser = argparse.ArgumentParser(prog=" ".join(("bench.py", *prefix)), description=__doc__,
                                             epilog="Available components: " + ", ".join(
                                                 " ".join(key) for key in commands if key[:len(prefix)] == prefix))
            parser.add_argument("component", choices=choices)
            parser.parse_args(argv)
        prefix += (argv[0],)
        argv = argv[1:]
    directory, name = commands[prefix]
    sys.path.insert(0, str(TOOLS / directory))
    component = import_module(name)
    prog = " ".join(("bench.py", *prefix))
    import cpu_load
    try:
        # One driver for several formats has to know which.
        if directory != "video/enc":
            component.main(argv, prog, prefix[-1])
        else:
            component.main(argv, prog)
    except (OSError, ValueError, cpu_load.BusyHost, subprocess.CalledProcessError) as error:
        detail = getattr(error, "stderr", "") or ""
        raise SystemExit(f"{error}\n{detail}".rstrip()) from error


if __name__ == "__main__":
    main(sys.argv[1:])
