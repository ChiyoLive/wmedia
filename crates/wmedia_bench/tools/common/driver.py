"""Shared command options and the lifecycle of a measurement."""
from pathlib import Path

import process
import records
import selection


def options(parser, *, quality=False, raw=False, encoded=False, whole=False):
    actions = ["check", "speed", "report"]
    if quality:
        actions.insert(2, "quality")
    parser.add_argument("action", choices=actions)
    if whole:
        import files
        files.filters(parser)
        parser.add_argument("--manifest", type=Path, default=files.DEFAULT, help="complete-file recipe")
    else:
        selection.add(parser, raw=raw, encoded=encoded)
    parser.add_argument("--bin", type=Path, default=process.binary(), help="release build of wmedia_bench")
    parser.add_argument("--rounds", type=int, default=3, help="speed trials per side")
    parser.add_argument("--save", action="store_true", help="append the measurements to history")
    parser.add_argument("--results", type=Path, action="append",
                        help="override the history CSV, repeat for independent report files")
    parser.add_argument("--machine", help="report a different CPU by name")


def run(parser, archive, action, argv=None):
    args = parser.parse_args(argv)
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    if args.save and args.action not in ("quality", "speed"):
        parser.error("--save applies only to speed and quality")
    if args.machine and args.action != "report":
        parser.error("--machine applies only to report")
    args.root = args.root.expanduser()
    args.bin = args.bin.expanduser().resolve()
    if not args.results:
        args.results = records.history(archive, args.action)
    elif len(args.results) == 1:
        args.results = args.results[0].expanduser()
    elif args.action == "report":
        args.results = tuple(path.expanduser() for path in args.results)
    else:
        parser.error("only a report can take more than one --results file")
    selection.require(args)
    if not action(args):
        raise SystemExit(1)
