"""Fixture builders for both generations of history in the component tests."""
import csv
import hashlib


def native_identity(version, build="native"):
    helper = "/helper=" + "c" * 64 if version.startswith("libopus ") else ""
    return version + "@" + "d" * 64 + helper + "/build=" + hashlib.sha256(build.encode()).hexdigest()


def version(commit="abc", ffmpeg="9"):
    return {"wmedia": commit, "run_id": f"2026-12-25T00:00:00Z-{commit}", "platform": "test-platform",
            "build": "rustc test", "binary_sha256": "a" * 64, "ffmpeg": ffmpeg, "ffmpeg_sha256": "b" * 64}


def archive(table, path, rows):
    """Write a version 1 fixture without sending any old data to the live writer."""
    new = not path.exists()
    with path.open("a", encoding="utf-8", newline="") as file:
        writer = csv.DictWriter(file, fieldnames=table.archive, lineterminator="\n")
        if new:
            writer.writeheader()
        writer.writerows(rows)
