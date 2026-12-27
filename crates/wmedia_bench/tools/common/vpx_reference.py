"""Check and time the private libvpx executable, using the same IVF as the software decoder."""
import hashlib
import math
import subprocess
import tempfile

import process
import records
import references


def prepare(args):
    path, build, manifest = references.resolve("libvpx")
    version = records.versions(args, ffmpeg=args.reference == "both")
    version["libvpx"] = records.output(path, "version").strip()
    if version["libvpx"] != "libvpx v" + references.PINS["libvpx"].version:
        raise ValueError(f"wrong runtime version: {version['libvpx']}")
    args.control = path
    args.identity = f"{version['libvpx']}@{manifest['sha256']}/build={build}"
    return version


def command(args, row, path, threads, action):
    return [args.control, action, row["codec"], path, str(threads)]


def check(args, row, path, threads):
    """Before timing, hash the displayed pictures of every reference, with this worker count."""
    commands = {"libvpx": command(args, row, path, threads, "check")}
    if args.reference == "both":
        commands["ffmpeg"] = ["ffmpeg", "-v", "error", "-xerror", "-nostdin", "-threads", str(threads),
                              "-c:v", row["codec"], "-i", path, "-fps_mode", "passthrough", "-noautoscale",
                              "-threads:v", "1", "-c:v", "rawvideo", "-f", "rawvideo", "-"]
    for name, cmd in commands.items():
        with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
            with subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=log) as proc:
                digest = hashlib.file_digest(proc.stdout, "sha256").hexdigest()
            if proc.returncode or digest != row["output_sha256"]:
                log.seek(0)
                raise ValueError(f"{row['stream_id']}: wrong pictures from {name} with {threads} threads "
                                 f"({digest}): {log.read()[-500:]}")


def measure(args, row, path, threads):
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        try:
            _, cpu, memory = process.timed(command(args, row, path, threads, "run"), log)
        except subprocess.CalledProcessError as error:
            log.seek(0)
            raise ValueError(f"libvpx failed: {log.read()[-500:]}") from error
        log.seek(0)
        result = process.values(log.read())
    seconds = float(result.get("seconds", 0))
    if result.get("frames") != row["frames"] or not math.isfinite(seconds) or seconds <= 0:
        raise ValueError(f"{row['stream_id']}: invalid picture count or timing from libvpx")
    frames = int(row["frames"])
    return {"fps": frames / seconds, "cpu": cpu * 1000 / frames, "memory": memory}
