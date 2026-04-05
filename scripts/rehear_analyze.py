#!/usr/bin/env python3
import argparse
import json
import math
import statistics
import sys


def has_any_backend() -> bool:
    return try_import_beat_this(False) is not None or try_import_beatnet(False) is not None


def try_import_beat_this(construct: bool, use_dbn: bool = True):
    try:
        from beat_this.inference import File2Beats  # type: ignore
    except Exception:
        return None
    if not construct:
        return True
    dbn = False
    if use_dbn:
        try:
            import madmom  # noqa: F401
            dbn = True
        except Exception:
            pass
    return File2Beats(checkpoint_path="final0", device="cpu", dbn=dbn)


def analyze_with_beat_this(audio_path: str, use_dbn: bool = True):
    file2beats = try_import_beat_this(True, use_dbn=use_dbn)
    if file2beats is None:
        return None
    beats, downbeats = file2beats(audio_path)
    beats = [float(x) for x in beats]
    downbeats = [float(x) for x in downbeats]
    return {
        "backend": "beat-this",
        "bpm": bpm_from_beats(beats),
        "beat_times": beats,
        "downbeat_times": downbeats,
    }


def try_import_beatnet(construct: bool):
    try:
        from BeatNet.BeatNet import BeatNet  # type: ignore
    except Exception:
        return None
    if not construct:
        return True

    constructors = [
        lambda: BeatNet(1, mode="offline", inference_model="DBN", plot=[]),
        lambda: BeatNet(1, mode="offline", inference_model="PF", plot=[]),
        lambda: BeatNet(1),
        lambda: BeatNet(),
    ]
    for ctor in constructors:
        try:
            return ctor()
        except Exception:
            continue
    return None


def analyze_with_beatnet(audio_path: str):
    beatnet = try_import_beatnet(True)
    if beatnet is None:
        return None
    result = beatnet.process(audio_path)
    beats = []
    downbeats = []
    for row in normalize_rows(result):
        if not row:
            continue
        time = float(row[0])
        beats.append(time)
        if len(row) >= 2:
            beat_num = int(float(row[1]))
            if beat_num == 1:
                downbeats.append(time)
    return {
        "backend": "beat-net",
        "bpm": bpm_from_beats(beats),
        "beat_times": beats,
        "downbeat_times": downbeats,
    }


def normalize_rows(result):
    if result is None:
        return []
    if hasattr(result, "tolist"):
        result = result.tolist()
    if isinstance(result, tuple):
        for item in result:
            rows = normalize_rows(item)
            if rows:
                return rows
        return []
    if not isinstance(result, list):
        return []
    if result and not isinstance(result[0], (list, tuple)):
        return [result]
    return result


def bpm_from_beats(beats):
    if len(beats) < 2:
        return 0.0
    intervals = [b - a for a, b in zip(beats, beats[1:]) if 0.2 < (b - a) < 1.5]
    if not intervals:
        return 0.0
    intervals.sort()
    trim = len(intervals) // 10
    trimmed = intervals[trim: len(intervals) - trim] if len(intervals) > 2 * trim else intervals
    if not trimmed:
        trimmed = intervals
    period = statistics.median(trimmed)
    if period <= 0.0:
        return 0.0
    return round(60.0 / period, 1)


# ---------------------------------------------------------------------------
# Tempo section detection -- at most one boundary (two tempos per song)
# ---------------------------------------------------------------------------

def _median(values):
    if not values:
        return 0.0
    s = sorted(values)
    return s[len(s) // 2]


def _ibis(beats):
    return [b - a for a, b in zip(beats, beats[1:]) if 0.15 < (b - a) < 1.8]


def _section_bpm(beat_slice):
    ivs = _ibis(beat_slice)
    med = _median(ivs)
    return round(60.0 / med, 1) if med > 0 else 0.0


def detect_tempo_sections_ruptures(beats, min_half=32, ratio_threshold=1.20):
    """
    Use the ruptures library (PELT with RBF kernel) to find at most one
    tempo changepoint.  Returns a list of section dicts or None on failure.
    """
    try:
        import ruptures as rpt  # type: ignore
        import numpy as np
    except ImportError:
        return None

    ibis = np.array(_ibis(beats))
    if len(ibis) < min_half * 2:
        return None

    # PELT with RBF kernel; penalty tuned so we get 0 or 1 breakpoint.
    # We run with pen=5 which is conservative enough for a 25% IBI shift.
    try:
        algo = rpt.Pelt(model="rbf", min_size=min_half).fit(ibis.reshape(-1, 1))
        breakpoints = algo.predict(pen=5.0)
    except Exception:
        return None

    # ruptures always appends len(signal) as the final breakpoint; drop it.
    interior = [bp for bp in breakpoints if 0 < bp < len(ibis)]

    if not interior:
        return []

    # Keep only the single most significant breakpoint.
    best_bp = max(
        interior,
        key=lambda c: max(
            _median(_ibis(beats[:c])) / max(_median(_ibis(beats[c:])), 1e-9),
            _median(_ibis(beats[c:])) / max(_median(_ibis(beats[:c])), 1e-9),
        ),
    )

    left_med = _median(_ibis(beats[:best_bp]))
    right_med = _median(_ibis(beats[best_bp:]))
    if left_med <= 0 or right_med <= 0:
        return []
    if max(left_med / right_med, right_med / left_med) < ratio_threshold:
        return []

    track_dur = beats[-1] if beats else 0.0
    return [
        {"start_secs": beats[0], "end_secs": beats[best_bp], "bpm": _section_bpm(beats[:best_bp])},
        {"start_secs": beats[best_bp], "end_secs": track_dur, "bpm": _section_bpm(beats[best_bp:])},
    ]


def detect_tempo_sections_fallback(beats, min_half=32, ratio_threshold=1.20):
    """
    Pure-Python binary segmentation: find the single split that maximises
    the IBI ratio between the two halves.
    """
    ivs = _ibis(beats)
    if len(ivs) < min_half * 2:
        return []

    best_ratio = 1.0
    best_split = None

    for c in range(min_half, len(ivs) - min_half):
        left_med = _median(ivs[:c])
        right_med = _median(ivs[c:])
        if left_med <= 0 or right_med <= 0:
            continue
        ratio = max(left_med / right_med, right_med / left_med)
        if ratio > best_ratio:
            best_ratio = ratio
            best_split = c

    if best_split is None or best_ratio < ratio_threshold:
        return []

    # best_split is an IBI index; map back to beat index (IBI[i] = beats[i+1]-beats[i]).
    beat_idx = best_split + 1
    if beat_idx >= len(beats):
        return []

    track_dur = beats[-1]
    return [
        {"start_secs": beats[0], "end_secs": beats[beat_idx], "bpm": _section_bpm(beats[:beat_idx])},
        {"start_secs": beats[beat_idx], "end_secs": track_dur, "bpm": _section_bpm(beats[beat_idx:])},
    ]


def detect_tempo_sections(beats):
    """Try ruptures first, fall back to plain binary segmentation."""
    if len(beats) < 64:
        return []
    sections = detect_tempo_sections_ruptures(beats)
    if sections is None:
        sections = detect_tempo_sections_fallback(beats)
    # Sanity-check: filter sections with invalid BPM.
    sections = [s for s in sections if s["bpm"] > 0]
    # A x2 / /2 ratio between the two sections almost always means the beat
    # tracker switched between half-time and double-time -- not a real change.
    # Correct the half-time section to 2x and collapse to a single section.
    if len(sections) == 2:
        a, b = sections[0]["bpm"], sections[1]["bpm"]
        if a > 0 and b > 0:
            ratio = max(a / b, b / a)
            if abs(ratio - 2.0) < 0.30:
                corrected = max(a, b)
                return [{"start_secs": sections[0]["start_secs"],
                         "end_secs": sections[1]["end_secs"],
                         "bpm": corrected}]
    return sections


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--input")
    parser.add_argument("--forced-bpm", type=float)
    parser.add_argument(
        "--backend",
        choices=["beat-this", "beat-this-nodbn", "beat-net"],
        default=None,
        help="Force a specific analysis backend (default: try all in order)",
    )
    args = parser.parse_args()

    if args.check:
        sys.exit(0 if has_any_backend() else 1)

    if not args.input:
        print("missing --input", file=sys.stderr)
        sys.exit(2)

    if args.backend == "beat-this":
        analyzers = [(analyze_with_beat_this, {})]
    elif args.backend == "beat-this-nodbn":
        analyzers = [(analyze_with_beat_this, {"use_dbn": False})]
    elif args.backend == "beat-net":
        analyzers = [(analyze_with_beatnet, {})]
    else:
        analyzers = [(analyze_with_beat_this, {}), (analyze_with_beatnet, {})]
    for analyzer, kwargs in analyzers:
        try:
            result = analyzer(args.input, **kwargs)
        except Exception as exc:
            print(f"{analyzer.__name__} failed: {exc}", file=sys.stderr)
            continue
        if result and result["beat_times"] and math.isfinite(result["bpm"]) and result["bpm"] > 0.0:
            result["tempo_sections"] = detect_tempo_sections(result["beat_times"])
            print(json.dumps(result))
            return

    print("no supported rhythm backend available", file=sys.stderr)
    sys.exit(1)


if __name__ == "__main__":
    main()
