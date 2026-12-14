#!/usr/bin/env python3
import collections
import json
import os
from pathlib import Path
import statistics
import subprocess


TEST = "application::sidebar_runtime_tests::walltime::synthetic_ui_events_walltime"
WRAPPER = Path(__file__).with_name("run-wayland")
EXPECTED = {
    "walltime_chat_list_300_through_two_ticks_ns": 1,
    "walltime_select_empty_chat_through_two_ticks_ns": 12,
    "walltime_apply_synthetic_history_60_through_two_ticks_ns": 1,
    "walltime_photo_action_to_copy_ready_and_two_ticks_ns": 1,
    "walltime_filter_300_final_native_key_to_mapped_row_and_two_ticks_ns": 1,
}


def build_fixture():
    output = subprocess.check_output(
        ["cargo", "test", "--locked", "--lib", "--features", "benchmarks",
         "--no-run", "--message-format=json-render-diagnostics"],
        text=True,
    )
    artifacts = map(json.loads, output.splitlines())
    binary, = (
        item["executable"] for item in artifacts
        if item["reason"] == "compiler-artifact" and item["target"]["name"] == "zaptide"
        and item["profile"]["test"] and item["executable"]
    )
    return binary


def sample(binary):
    result = subprocess.run(
        [WRAPPER, "--input", binary, TEST, "--exact", "--ignored", "--nocapture"],
        env=dict(os.environ, LC_ALL="C.UTF-8", LANGUAGE="C", GTK_A11Y="none"),
        text=True, stdout=subprocess.PIPE,
    )
    if result.returncode:
        raise SystemExit(result.stdout or "Wayland session failed")
    values = collections.defaultdict(list)
    for line in result.stdout.splitlines():
        if line.startswith("walltime_"):
            name, value = line.split()
            values[name].append(int(value))
    if {name: len(times) for name, times in values.items()} != EXPECTED:
        raise SystemExit(f"incomplete fixture output: {result.stdout}")
    return {name: statistics.median(times) for name, times in values.items()}


if __name__ == "__main__":
    fixture = build_fixture()
    sample(fixture)
    samples = [sample(fixture) for _ in range(7)]
    for name in EXPECTED:
        times = [run[name] / 1_000_000 for run in samples]
        low, median, high = statistics.quantiles(times, method="inclusive")
        print(f"{name.removesuffix('_ns')} n=7 median={median:.2f} ms "
              f"IQR=[{low:.2f}, {high:.2f}] ms")
