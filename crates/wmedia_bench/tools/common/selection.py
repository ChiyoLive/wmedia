"""Choose inputs before touching the cache. Measurement never prepares or downloads media."""
from pathlib import Path
from types import SimpleNamespace

import corpus
from corpus_manifest import DEFAULT, load, only
import streams


DEVELOPMENT = ("regression", "dev")


def add(parser, *, raw=False, encoded=False):
    """Raw encoders select clips. Packet consumers select streams. NVENC accepts either."""
    parser.add_argument("--input", action="append", metavar="ID", help="one locked input, repeatable")
    parser.add_argument("--root", type=Path, default=corpus.cache_root(), help="prepared corpus cache")
    if raw:
        parser.add_argument("--manifest", type=Path, default=DEFAULT, help="clip recipe with a matching .lock.csv")
        parser.add_argument("--split", choices=DEVELOPMENT, action="append", help="clip split, repeatable")
    if encoded:
        parser.add_argument("--set", choices=streams.SETS, help="set of encoded streams")


def require(args):
    """An empty command never starts a sweep. Reports need no input files."""
    if not (args.input or getattr(args, "split", None) or getattr(args, "set", None)
            or getattr(args, "file", None) or getattr(args, "action", None) == "report"):
        raise ValueError("choose at least one --input or an explicit dataset group")
    if args.input and len(args.input) != len(set(args.input)):
        raise ValueError("duplicate --input")
    splits = getattr(args, "split", None) or []
    if len(splits) != len(set(splits)):
        raise ValueError("duplicate --split")
    if splits and getattr(args, "set", None):
        raise ValueError("select raw clips with --split or encoded streams with --set")


def pinned(manifest, media):
    locked = load(manifest.with_suffix(".lock.csv"), locked=True)
    corpus.check_pair(load(manifest), locked)
    return only(locked, media)


def clips(media, manifest, splits, names=None):
    """Use recipe order even when the caller requests inputs in another order."""
    if not splits and not names:
        raise ValueError("provide --input or --split")
    if not set(splits or ()) <= set(DEVELOPMENT):
        raise ValueError("only development and regression inputs are open")
    selected = {name: row for name, row in pinned(manifest, media).items()
                if row["split"] in (splits or DEVELOPMENT) and (not names or name in names)}
    if missing := set(names or ()) - selected.keys():
        raise ValueError(f"unknown {media} inputs or outside selected split: {', '.join(sorted(missing))}")
    if not selected:
        raise ValueError(f"no matching {media} inputs")
    return selected


def encoded(args, *, codec="h264", names=None, locked=None):
    """Decode and mux use the same sets as streams.py."""
    require(args)
    filters = SimpleNamespace(stream=args.input if names is None else names, set=args.set, codec=codec)
    return streams.select(streams.pinned() if locked is None else locked, filters)


def checked_path(row, root, media):
    """Check actual bytes before any trial. Hashing never enters a timed interval."""
    if media == "stream":
        path = streams.stream_path(row, root)
        name = row["stream_id"]
        prepare = f"streams.py sync --stream {name}"
    else:
        path = (corpus.clip_path if media == "video" else corpus.audio_path)(row, root)
        name = row["clip_id"]
        prepare = f"corpus.py sync --media {media} --clip {name}"
    if not path.is_file():
        raise ValueError(f"{name} is missing. Run tools/common/{prepare} --root {root}")
    if media == "stream":
        corpus.digest(path, row["stream_sha256"])
        if row["codec"] in streams.SOUND:
            corpus.digest(streams.output_path(row, root), row["output_sha256"])
    elif media == "video":
        corpus.pixels(row, path)
    else:
        corpus.sound(row, path)
    return path


def stream_filter(args, *, codec="h264"):
    """Reports can also name archived streams that have left the current lock."""
    return encoded(args, codec=codec) if args.set else args.input


def checked_streams(args, *, codec="h264"):
    rows = encoded(args, codec=codec)
    for row in rows.values():
        checked_path(row, args.root, "stream")
    return rows
