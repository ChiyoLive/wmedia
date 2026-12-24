"""Whole-ladder quality decisions. Keep the strict BD-rate results intact."""
from decimal import Decimal
from math import isfinite

METRICS = ("psnr", "ssim", "vmaf")
PASSES = ("PASS_BD_RATE", "PASS_POINTWISE")


def invalid_metrics(rows):
    """Return the metrics that cannot be fitted, regardless of target order."""
    samples = sorted(rows, key=lambda r: float(r["kbps"]))
    return {name for name in METRICS if any(
        float(a["kbps"]) >= float(b["kbps"]) or float(a[name]) >= float(b[name])
        for a, b in zip(samples, samples[1:]))}


def disjoint(sides, name):
    ranges = [[float(r[name]) for r in rows] for rows in sides.values()]
    return max(map(min, ranges)) >= min(map(max, ranges))


def check_samples(points, sides):
    """Reject partial or inconsistent evidence before any alternate comparison."""
    for side, rows in sides.items():
        if len(rows) != len(points) or {int(r["point"]) for r in rows} != points:
            return f"incomplete {side} ladder"
        streams = {}
        for r in rows:
            sample = tuple(float(r[k]) for k in ("kbps", *METRICS))
            if not all(map(isfinite, sample)) or sample[0] <= 0 or not -1 <= sample[2] <= 1:
                return f"invalid {side} measurement"
            if not r["sha256"] or streams.setdefault(r["sha256"], sample) != sample:
                return f"inconsistent {side} stream"
    return ""


def matches(sides):
    """Match each control target to the lowest-rate qualifying output, if any."""
    candidates = sorted(sides["wmedia"], key=lambda r: (float(r["kbps"]), int(r["point"])))
    for ref in sorted(sides["reference"], key=lambda r: int(r["point"])):
        for row in candidates:
            if (10 * Decimal(str(row["kbps"])) <= 11 * Decimal(str(ref["kbps"]))
                    and all(float(row[m]) >= float(ref[m]) for m in METRICS)):
                yield int(ref["point"]), int(row["point"])
                break
        else:
            yield int(ref["point"]), None


def extension(mode, nominal, sides):
    """Plan one paired extension on a complete original ladder."""
    error = check_samples(set(nominal), sides)
    if error:
        raise ValueError(error)
    if invalid_metrics(sides["wmedia"]):
        return None
    invalid = invalid_metrics(sides["reference"])
    if any(m not in invalid and disjoint(sides, m) for m in METRICS):
        return max(nominal) + 5 if mode == "recording" else min(nominal) // 2
    if invalid:
        # Adding points cannot undo a reversal or duplicate. Seek coverage
        # only when a reference point still lacks a measured match.
        if all(p is not None for _, p in matches(sides)):
            return None
        return min(nominal) - 5 if mode == "recording" else max(nominal) * 2
    return None


def decide(mode, values, nominal, points, sides):
    """Return the quality status and any reference-to-candidate evidence."""
    if check_samples(points, sides):
        return "FAIL_CORRECTNESS", []
    if invalid_metrics(sides["wmedia"]):
        return "FAIL_QUALITY", []
    if values is None or any(v != "n/a" and not isfinite(float(v)) for v in values):
        return "UNRESOLVED", []
    if any(v != "n/a" and float(v) > 10 for v in values):
        return "FAIL_QUALITY", []
    missing = {k for k, v in zip(METRICS, values, strict=True) if v == "n/a"}
    invalid = invalid_metrics(sides["reference"])
    # A missing metric must be explained by the actual sample geometry.
    if missing != (invalid | {k for k in METRICS if disjoint(sides, k)}):
        return "UNRESOLVED", []
    if not missing:
        return "PASS_BD_RATE", []
    # An arbitrary supplemental point must not turn a valid nominal
    # comparison into a fallback. Check the plan from the originals.
    original = {side: [r for r in rows if int(r["point"]) in nominal]
                for side, rows in sides.items()}
    extra = extension(mode, nominal, original)
    planned = set(nominal)
    if extra is not None:
        planned.add(extra)
    evidence = list(matches(sides))
    if points != planned or any(p is None for _, p in evidence):
        return "UNRESOLVED", evidence
    return "PASS_POINTWISE", evidence
