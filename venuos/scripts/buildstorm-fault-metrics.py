#!/usr/bin/env python3
"""Run bounded fault-stage diagnostics on a frozen BuildStorm kernel."""
import argparse
from decimal import Decimal
import importlib
import json
from pathlib import Path
import re
import shlex
import signal
import subprocess

import fault_around

base = importlib.import_module("buildstorm-baseline")
GUEST = base.ROOT / "venuos/probes/fault-metrics/guest.sh"
WRAPPER = "/tmp/venuos-fault-cargo"
STAGES = set("""
mm_plan_wait mm_plan_hold mm_apply_wait mm_apply_hold
cache_publish_wait cache_publish_hold prepare_anon_missing prepare_anon_mapped
prepare_file_missing prepare_file_mapped prepare_swap prepare_other_missing
prepare_other_mapped fault_handled fault_retry fault_failed local_tlb remote_tlb
""".split())


PI_STAGES = ("pi_before_handoff", "pi_handoff_to_claim", "pi_claim_to_return")
PI_TOTALS = {"pi_slow_paired", "pi_slow_unpaired", *PI_STAGES}
PI_DELIVERY_STAGES = ("pi_release_to_wake", "pi_wake_to_runnable",
                      "pi_runnable_to_on_cpu", "pi_on_cpu_to_claim")
PI_DELIVERY_TOTALS = {"pi_delivery_split", "pi_delivery_unsplit", *PI_DELIVERY_STAGES}
PI_DISPATCH_STAGES = ("pi_runnable_to_selected", "pi_selected_to_on_cpu")
PI_DISPATCH_TOTALS = {"pi_dispatch_split", "pi_dispatch_unsplit", *PI_DISPATCH_STAGES}
PI_SELECTION_STAGES = ("pi_runnable_to_scheduler", "pi_scheduler_to_selected")
PI_SELECTION_TOTALS = {"pi_selection_split", "pi_selection_unsplit", *PI_SELECTION_STAGES}
PI_SELECTION_REASONS = ("pi_selection_other_cpu", "pi_selection_missing_entry",
                        "pi_selection_out_of_order")
PI_BALANCE_STAGES = ("pi_runnable_to_balance_send", "pi_balance_send_to_selected")
PI_BALANCE_TOTALS = {"pi_other_cpu_balance_split", "pi_other_cpu_balance_unsplit", *PI_BALANCE_STAGES}
PI_BALANCE_REASONS = ("idle_pull", "fair_periodic", "rt_deadline_push")
PI_BALANCE_WAKE_STATES = ("unknown", "unavailable", "busy", "idle")
PI_BALANCE_FIELDS = ("count", "total_ns", "before_send_ns", "source_runnable_sum",
                     "target_runnable_sum", "source_empty_at_send", "target_empty_at_send",
                     "source_idle_at_wake", "source_observed_at_wake", "wake_rq_retained")


def percentile(buckets, percent, max_ns):
    count = sum(buckets)
    if not count:
        return None
    rank = (count * percent + 99) // 100
    for index, size in enumerate(buckets):
        rank -= size
        if rank <= 0:
            lower = (1 << index) if index else 0
            return [lower, min(max_ns, (2 << index) - 1) if index < 31 else max_ns]
    raise AssertionError("percentile rank exceeds histogram")


def recover(console, start, seconds, *, trigger_crate=None):
    origins = re.findall(r"(?m)^VENUOS_FAULT_STARTED (\d+\.\d+)$", console)
    reports = re.findall(
        r"(?ms)^VENUOS_FAULT_REPORT_BEGIN\n(.*?)^VENUOS_FAULT_REPORT_END$", console,
    )
    if len(origins) != 1 or len(reports) != 1:
        raise ValueError("expected one completed fault metrics report")
    rows = reports[0].splitlines()
    label, version, generation, begin, end = rows[0].split()
    begin, end = int(begin), int(end)
    origin = Decimal(origins[0])
    offset = float(Decimal(begin) / 10**9 - origin)
    if label != "window" or version not in ("1", "2", "3", "4", "5", "6", "7", "8", "9") or int(generation) <= 0:
        raise ValueError("unsupported fault metrics report")
    trigger = None
    if trigger_crate is not None:
        detected = re.findall(r"(?m)^VENUOS_FAULT_TRIGGER ([A-Za-z0-9_-]+) (\d+\.\d+)$", console)
        _, timed_marker, timed_output = console.partition("\nBUILDSTORM_BEGIN mode=multi\n")
        if (len(detected) != 1 or detected[0][0] != trigger_crate
                or not timed_marker
                or not re.search(rf"(?m)^[ \t]+Compiling {re.escape(trigger_crate)} v", timed_output)):
            raise ValueError("expected one matching Cargo phase trigger")
        trigger_offset = float(Decimal(detected[0][1]) - origin)
        if not 0 <= trigger_offset <= 14400:
            raise ValueError("Cargo phase trigger outside timed workload")
        start = trigger_offset
        trigger = dict(crate=trigger_crate, offset_s=round(trigger_offset, 6))
    if end - begin != seconds * 10**9 or not start <= offset <= start + 3:
        raise ValueError(f"window outside requested duration/offset: {offset:.3f} s")
    revision = int(version)
    has_pi = revision >= 3
    has_delivery = revision >= 4
    has_dispatch = revision >= 5
    has_selection = revision >= 6
    expected_stages = STAGES | PI_TOTALS if has_pi else STAGES
    if has_delivery:
        expected_stages |= PI_DELIVERY_TOTALS
    if has_dispatch:
        expected_stages |= PI_DISPATCH_TOTALS
    if has_selection:
        expected_stages |= PI_SELECTION_TOTALS
    if revision >= 7:
        expected_stages.update(PI_SELECTION_REASONS, PI_BALANCE_TOTALS)
    target = None
    stages = {}
    files = {}
    holders = {}
    balance = {}
    hold_overflow = None
    untracked = None
    around_rows = []
    around_meta = None
    for row in rows[1:]:
        kind, *fields = row.split()
        if revision >= 9 and kind == "around_meta" and around_meta is None:
            around_meta = list(map(int, fields))
            if len(around_meta) != 4:
                raise ValueError("invalid fault-around metadata width")
        elif revision >= 9 and kind == "around":
            values = list(map(int, fields))
            if len(values) != 7:
                raise ValueError("invalid fault-around record width")
            around_rows.append(values)
        elif kind == "hist":
            stage, *values = fields
            total, maximum, *buckets = map(int, values)
            count = sum(buckets)
            if (stage not in expected_stages or stage in stages or len(buckets) != 32
                    or min(total, maximum, *buckets) < 0 or not maximum <= total <= maximum * count
                    or (count and not buckets[min(31, max(1, maximum).bit_length() - 1)])):
                raise ValueError(f"invalid histogram for {stage}")
            stages[stage] = dict(count=count, total_ns=total, max_ns=maximum, buckets=buckets,
                                 p50_ns=percentile(buckets, 50, maximum),
                                 p95_ns=percentile(buckets, 95, maximum),
                                 p99_ns=percentile(buckets, 99, maximum))
        elif kind == "file":
            identity, *values = map(int, fields)
            if (identity <= 0 or identity in files or len(values) != (5 if version != "1" else 3)
                    or values[0] <= 0 or min(values) < 0):
                raise ValueError("invalid file totals")
            files[identity] = values
        elif version != "1" and kind == "hold":
            if len(fields) != 8:
                raise ValueError("invalid cache holder row width")
            key, line, column, count, total, maximum, long_holds = map(int, fields[:7])
            source = bytes.fromhex(fields[7]).decode()
            site = (key, source, line, column)
            if min(key, line, column, count) <= 0 or not source or site in holders:
                raise ValueError("invalid or duplicate cache holder")
            holders[site] = hold_summary(count, total, maximum, long_holds)
        elif version != "1" and kind == "hold_overflow" and hold_overflow is None:
            hold_overflow = hold_summary(*map(int, fields))
        elif has_pi and kind == "pi_target" and target is None:
            device, inode, bound = map(int, fields)
            if min(device, inode) < 0 or bound not in (0, 1) or (bound and not inode):
                raise ValueError("invalid PI target")
            target = dict(device=device, inode=inode, bound=bool(bound))
        elif revision >= 8 and kind == "pi_balance":
            reason, state, *values = fields
            key = (reason, state)
            if reason not in PI_BALANCE_REASONS or state not in PI_BALANCE_WAKE_STATES or key in balance:
                raise ValueError("invalid or duplicate PI balance group")
            balance[key] = pi_balance_group(values)
        elif kind == "untracked" and untracked is None:
            untracked = list(map(int, fields))
            if len(untracked) != 3 or min(untracked) < 0:
                raise ValueError("invalid untracked totals")
        else:
            raise ValueError(f"unexpected report row: {kind}")
    if set(stages) != expected_stages or untracked is None:
        raise ValueError("incomplete fault metrics report")
    for lock in ("mm_plan", "mm_apply", "cache_publish"):
        if stages[f"{lock}_wait"]["count"] != stages[f"{lock}_hold"]["count"]:
            raise ValueError(f"mismatched wait/hold counts for {lock}")
    cache_wait = stages["cache_publish_wait"]
    cache_hold = stages["cache_publish_hold"]
    if cache_wait["count"] == 0 or stages["mm_apply_wait"]["count"] == 0:
        raise ValueError("window did not exercise MM and file-cache publication")
    totals = [sum(args) for args in zip(*(values[:3] for values in files.values()), untracked, strict=True)]
    if totals != [cache_wait["count"], cache_wait["total_ns"], cache_hold["total_ns"]]:
        raise ValueError("file totals do not reconcile with cache publication histograms")
    result = dict(generation=int(generation), begin_ns=begin, end_ns=end,
                offset_s=round(offset, 6), stages=stages,
                files_by_wait=[dict(cache_id=key, count=values[0], wait_ns=values[1], hold_ns=values[2])
                               for key, values in sorted(files.items(), key=lambda row: -row[1][1])],
                untracked_files=dict(calls=untracked[0], wait_ns=untracked[1], hold_ns=untracked[2]))
    if revision >= 9:
        if around_meta is None:
            raise ValueError("missing fault-around metadata")
        result['fault_around'] = fault_around.analyze(around_rows, around_meta, begin, end)
    if trigger is not None:
        result["trigger"] = trigger
    if version != "1":
        devices = re.findall(r"(?m)^VENUOS_FAULT_ROOT_DEVICE (\d+)$", console)
        if hold_overflow is None or len(devices) != 1:
            raise ValueError("missing holder table or root device")
        if (sum(row["count"] for row in holders.values()) + hold_overflow["count"] < cache_hold["count"]
                or sum(row["total_ns"] for row in holders.values()) + hold_overflow["total_ns"] < cache_hold["total_ns"]):
            raise ValueError("holder table does not cover the recorded cache publications")
        for row in result["files_by_wait"]:
            device, inode = files[row["cache_id"]][3:]
            row.update(device=device, inode=inode)
        result.update(root_device=int(devices[0]), cache_holders=[
            dict(cache_id=key, source=source, line=line, column=column, **row)
            for (key, source, line, column), row in sorted(
                holders.items(), key=lambda item: (-item[1]["total_ns"], item[0]))
        ], cache_holder_overflow=hold_overflow)
    if has_pi:
        if target is None:
            raise ValueError("missing PI target")
        paired = stages["pi_slow_paired"]
        parts = [stages[name] for name in PI_STAGES]
        if (any(part["count"] != paired["count"] for part in parts)
                or sum(part["total_ns"] for part in parts) != paired["total_ns"]):
            raise ValueError("PI stage counts or durations do not reconcile")
        result["pi_target"] = target
    if has_delivery:
        validate_pi_split(stages, "delivery", "pi_handoff_to_claim", PI_DELIVERY_STAGES)
    if has_dispatch:
        validate_pi_split(stages, "dispatch", "pi_runnable_to_on_cpu", PI_DISPATCH_STAGES)
    if has_selection:
        validate_pi_split(stages, "selection", "pi_runnable_to_selected", PI_SELECTION_STAGES)
    if revision >= 7:
        unsplit = stages["pi_selection_unsplit"]
        for key in ("count", "total_ns"):
            if sum(stages[name][key] for name in PI_SELECTION_REASONS) != unsplit[key]:
                raise ValueError("PI selection reasons do not reconcile")
        validate_pi_split(stages, "other_cpu_balance", "pi_selection_other_cpu", PI_BALANCE_STAGES)
    if revision >= 8:
        result["pi_balance"] = reconcile_pi_balance(stages, balance)
    return result


def pi_balance_group(values):
    if len(values) != len(PI_BALANCE_FIELDS):
        raise ValueError("invalid PI balance group width")
    numbers = list(map(int, values))
    group = dict(zip(PI_BALANCE_FIELDS, numbers, strict=True))
    count = group["count"]
    if (min(numbers) < 0 or (count == 0 and any(numbers))
            or group["before_send_ns"] > group["total_ns"]
            or not group["source_idle_at_wake"] <= group["source_observed_at_wake"] <= count
            or group["wake_rq_retained"] > count):
        raise ValueError("invalid PI balance group totals")
    for endpoint in ("source", "target"):
        nonempty = count - group[f"{endpoint}_empty_at_send"]
        runnable = group[f"{endpoint}_runnable_sum"]
        if not 0 <= nonempty <= runnable <= 255 * nonempty:
            raise ValueError("invalid PI balance runnable counts")
    group["after_send_ns"] = group["total_ns"] - group["before_send_ns"]
    return group


def reconcile_pi_balance(stages, balance):
    expected = {(reason, state) for reason in PI_BALANCE_REASONS for state in PI_BALANCE_WAKE_STATES}
    if balance.keys() != expected:
        raise ValueError("incomplete PI balance groups")
    split = stages["pi_other_cpu_balance_split"]
    for field, total in (("count", split["count"]), ("total_ns", split["total_ns"]),
                         ("before_send_ns", stages["pi_runnable_to_balance_send"]["total_ns"])):
        if sum(group[field] for group in balance.values()) != total:
            raise ValueError("PI balance reasons do not reconcile with matched transfers")
    return [dict(reason=reason, target_at_wake=state, **group)
            for (reason, state), group in balance.items()]


def validate_pi_split(stages, label, parent, children):
    whole = stages[parent]
    split = stages[f"pi_{label}_split"]
    unsplit = stages[f"pi_{label}_unsplit"]
    parts = [stages[name] for name in children]
    if (split["count"] + unsplit["count"] != whole["count"]
            or split["total_ns"] + unsplit["total_ns"] != whole["total_ns"]
            or any(part["count"] != split["count"] for part in parts)
            or sum(part["total_ns"] for part in parts) != split["total_ns"]):
        raise ValueError(f"PI {label} counts or durations do not reconcile")


def hold_summary(count, total, maximum, long_holds):
    if not (0 <= long_holds <= count and 0 <= maximum <= total <= maximum * count
            and long_holds * 1_000_000 <= total
            and bool(long_holds) == (maximum >= 1_000_000)):
        raise ValueError("invalid holder totals")
    return dict(count=count, total_ns=total, max_ns=maximum, over_1ms=long_holds)


def resolve_image_paths(report, image):
    """Resolve root-filesystem identities against the frozen ext4 image."""
    if "root_device" not in report:
        return
    files = [row for row in report["files_by_wait"][:16]
             if row["device"] == report["root_device"] and row["inode"]]
    if not files:
        return
    inodes = sorted({row["inode"] for row in files})
    command = "ncheck " + " ".join(map(str, inodes))
    result = subprocess.run(["debugfs", "-R", command, image], capture_output=True,
                            text=True, check=True)
    paths = {}
    for line in result.stdout.splitlines():
        match = re.fullmatch(r"(\d+)\s+(/.*)", line)
        if match:
            paths.setdefault(int(match[1]), []).append(match[2])
    for row in files:
        row["frozen_image_paths"] = paths.get(row["inode"], [])


def validate_holder_smoke(report):
    resolved = {row["cache_id"] for row in report["files_by_wait"] if row.get("frozen_image_paths")}
    sites = {key: set() for key in resolved}
    for row in report["cache_holders"]:
        if row["cache_id"] in sites and "fs/ax-fs-ng/src/file/cache/" in row["source"]:
            sites[row["cache_id"]].add((row["source"], row["line"], row["column"]))
    if not any(len(locations) > 1 and any(source.endswith("/mapping.rs") for source, _, _ in locations)
               for locations in sites.values()):
        raise ValueError("smoke needs a resolved file with distinct real cache lock call sites")


def run(args):
    output, source = args.output.resolve(), args.prepared.resolve()
    output.mkdir(parents=True)
    try:
        original = json.loads((source / "manifest.json").read_text())
        manifest = base.freeze(output, [args.arch], True, original["requested_node"], source)
        source_text = GUEST.read_text()
        # Install only in the guest snapshot. The frozen image stays byte-identical.
        encoded = source_text.replace("\\", "\\\\").replace("\n", r"\n")
        install = f"printf %b {shlex.quote(encoded)} > {WRAPPER} && chmod 700 {WRAPPER}"
        env = (f"VENUOS_REAL_CARGO={WRAPPER} VENUOS_FAULT_START={args.start} "
               f"VENUOS_FAULT_SECONDS={args.seconds}")
        window = dict(start_seconds=args.start, duration_seconds=args.seconds)
        if args.trigger_crate is not None:
            # The official image may already contain a log from an earlier run.
            install += " && : > /work/buildstorm.build.out"
            env += f" VENUOS_FAULT_TRIGGER_CRATE={shlex.quote(args.trigger_crate)}"
            window = dict(trigger_crate=args.trigger_crate, duration_seconds=args.seconds)
        if args.inode:
            env += f" VENUOS_PI_DEVICE={args.device} VENUOS_PI_INODE={args.inode}"
        if args.smoke:
            workload = (f"{env} VENUOS_FAULT_SMOKE=1 RUSTUP_TOOLCHAIN=nightly-2026-05-28 "
                        f"RUSTUP_HOME=/root/.rustup CARGO_HOME=/root/.cargo {WRAPPER} xtask arceos build")
        else:
            workload = f"{env} /bin/sh /glibc/buildstorm_testcode.sh"
        # A one-line shell command avoids dispatching the runner's exit marker
        # before the whole multiline guest script is received.
        payload = install + " && " + workload
        manifest.update(measurement="fault-metrics", official_workload=not args.smoke,
                        guest_command=f"/bin/sh -c {shlex.quote(payload)}",
                        fault_window=window,
                        guest_shim_sha256=base.sha256(GUEST))
        if args.inode:
            manifest["pi_target"] = dict(device=args.device, inode=args.inode)
        base.write_json(output / "manifest.json", manifest)
        result = base.run_round(output, manifest, args.arch, 1, 300 if args.smoke else 10800)
        if not result["ok"]:
            raise RuntimeError("guest workload did not complete successfully")
        console = (output / f"{args.arch}-1/console.log").read_text(errors="replace")
        report = recover(console, args.start, args.seconds, trigger_crate=args.trigger_crate)
        resolve_image_paths(report, manifest["assets"][args.arch]["image"])
        base.write_json(output / "fault-metrics.json", report)
        if args.smoke and "cache_holders" in report:
            validate_holder_smoke(report)
        if args.inode:
            if report.get("pi_target") != dict(device=args.device, inode=args.inode, bound=True):
                raise ValueError("requested PI mutex was not bound")
            if not report["stages"]["pi_slow_paired"]["count"]:
                raise ValueError("no complete PI handoffs for the target inode")
            if ("pi_delivery_split" in report["stages"]
                    and not report["stages"]["pi_delivery_split"]["count"]):
                raise ValueError("no PI handoffs with all delivery stages observed")
            if ("pi_dispatch_split" in report["stages"]
                    and not report["stages"]["pi_dispatch_split"]["count"]):
                raise ValueError("no PI handoffs with a committed switch decision observed")
            if ("pi_selection_split" in report["stages"]
                    and not report["stages"]["pi_selection_split"]["count"]):
                raise ValueError("no PI handoffs with a scheduler observation on the wake target")
            if not any(row["device"] == args.device and row["inode"] == args.inode
                       for row in report["files_by_wait"]):
                raise ValueError("target inode is absent from publication report")
        base.write_json(output / "status.json", dict(state="complete", result=result))
    except BaseException as error:
        base.write_json(output / "status.json", dict(state="failed", error=str(error)))
        raise


def interrupted(signum, _frame):
    raise KeyboardInterrupt(f"signal {signum}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prepared", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--arch", choices=base.TARGETS, default="la64")
    selector = parser.add_mutually_exclusive_group()
    selector.add_argument("--start", type=int, help="seconds after timed Cargo starts (default: 700)")
    selector.add_argument("--trigger-crate", help="start on the named crate's Cargo Compiling line")
    parser.add_argument("--seconds", type=int, default=30)
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--device", type=int, default=0)
    parser.add_argument("--inode", type=int, default=0)
    args = parser.parse_args()
    if args.trigger_crate is not None:
        if args.smoke or not re.fullmatch(r"[A-Za-z0-9_-]+", args.trigger_crate):
            parser.error("--trigger-crate requires the official workload and an exact Cargo package name")
        args.start = 0
    elif args.start is None:
        args.start = 700
    if args.output.exists() or not 0 <= args.start <= 14400 or not 1 <= args.seconds <= 60:
        parser.error("use a new output, start 0..14400 and duration 1..60")
    if min(args.device, args.inode) < 0 or bool(args.device) != bool(args.inode):
        parser.error("set both device and inode to positive values for targeted PI measurements")
    signal.signal(signal.SIGINT, interrupted)
    signal.signal(signal.SIGTERM, interrupted)
    run(args)


if __name__ == "__main__":
    main()
