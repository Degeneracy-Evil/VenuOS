#!/usr/bin/env python3
"""Prepare immutable official-image probes and run separate profiling rounds."""

import argparse
from collections import Counter
import importlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile

import qemu_pinning


base = importlib.import_module('buildstorm-baseline')
ROOT = base.ROOT


def prepare_symbols(output, arch, manifest):
    """Package the freshly generated maps using the existing boot contract."""
    frozen = output / 'assets' / arch
    archive = frozen / 'starryos.initramfs.cpio'
    with tempfile.TemporaryDirectory(prefix='venuos-symbols-') as temporary:
        stage = Path(temporary)
        (stage / 'symbols').mkdir()
        for extension in ('axbt', 'axks'):
            shutil.copy2(frozen / f'starryos.{extension}', stage / f'symbols/kernel.{extension}')
        with archive.open('wb') as destination:
            subprocess.run(['cpio', '--create', '--format=newc', '--quiet', '--reproducible'],
                           input=b'symbols\nsymbols/kernel.axbt\nsymbols/kernel.axks\n',
                           stdout=destination, cwd=stage, check=True)
    if arch == 'la64':
        # UEFI loads this fallback beside BOOTLOONGARCH64.EFI, not QEMU -initrd.
        shutil.copy2(archive, frozen / 'esp/EFI/BOOT/initramfs.cpio')
    manifest['assets'][arch]['kernel_sha256'] = {
        str(path.relative_to(frozen)): base.sha256(path)
        for path in frozen.rglob('*') if path.is_file()}


def prepare(output, arch, node):
    """Build through xtask, then preserve a single kernel/disk for every mode."""
    target, _, full_arch = base.TARGETS[arch]
    output.mkdir(parents=True)
    base.write_json(output / 'status.json', {'state': 'preparing', 'arch': arch})
    config = ROOT / 'venuos/configs' / f'build-{full_arch}-qemu.toml'
    subprocess.run(['bash', '-c', '. venuos/env.sh\ncargo xtask starry build --config "$1"',
                    'bash', str(config)], cwd=ROOT, check=True)
    subprocess.run(['bash', str(ROOT / 'venuos/probes/syscalls/build.sh'), full_arch], check=True)
    manifest = base.freeze(output, [arch], True, node)
    prepare_symbols(output, arch, manifest)
    patch = subprocess.check_output(['git', 'diff', '--binary'], cwd=ROOT)
    (output / 'source.patch').write_bytes(patch)
    untracked = subprocess.check_output(['git', 'ls-files', '--others', '--exclude-standard'], cwd=ROOT, text=True).splitlines()
    sources = [name for name in untracked if Path(name).suffix in ('.rs', '.toml', '.sh', '.py')]
    if sources:
        with tarfile.open(output / 'source-untracked.tar.bin', 'w:gz') as archive:
            for name in sources:
                archive.add(ROOT / name, arcname=name, recursive=False)
    manifest['source_worktree'] = {'dirty': bool(patch or sources),
        'patch_sha256': base.sha256(output / 'source.patch'),
        'untracked_sha256': {name: base.sha256(ROOT / name) for name in sources}}
    original = Path(manifest['assets'][arch]['image'])
    image = output / 'rootfs.img'
    subprocess.run(['cp', '--reflink=auto', '--sparse=always', str(original), str(image)], check=True)
    with (output / 'fsck.log').open('w') as log:
        status = subprocess.run(['e2fsck', '-fy', str(image)], stdout=log, stderr=subprocess.STDOUT)
    if status.returncode not in (0, 1, 2, 3):
        raise RuntimeError(f'prepared image fsck failed: {status.returncode}')
    user_target = 'riscv64gc-unknown-linux-musl' if arch == 'rv64' else 'loongarch64-unknown-linux-musl'
    binary = ROOT / 'venuos/probes/syscalls/target' / user_target / 'release/venuos-profile'
    headers = subprocess.check_output(['readelf', '-lW', str(binary)], text=True)
    if 'INTERP' in headers:
        raise RuntimeError('probe is not statically linked')
    subprocess.run(['debugfs', '-w', str(image), '-R', f'write {binary} /venuos-profile'], check=True)
    shim = ROOT / 'venuos/probes/syscalls/cargo-shim.sh'
    cargo_stat = subprocess.check_output(['debugfs', str(image), '-R', 'stat /root/.cargo/bin/cargo'], text=True)
    if 'Fast link dest: "rustup"' not in cargo_stat:
        raise RuntimeError('expected official Cargo rustup proxy symlink; refusing to replace unknown layout')
    # The official script resets PATH. Install the proxy at the actual Cargo
    # location, keeping an absolute rustup alias whose basename remains cargo.
    for command in ('mkdir /venuos-tools', 'mkdir /venuos-tools/real',
                    'symlink /venuos-tools/real/cargo /root/.cargo/bin/rustup',
                    'rm /root/.cargo/bin/cargo',
                    f'write {shim} /root/.cargo/bin/cargo',
                    'set_inode_field /root/.cargo/bin/cargo mode 0100755'):
        subprocess.run(['debugfs', '-w', str(image), '-R', command], check=True)
    # debugfs may return success despite a failed write. Verify actual bytes.
    copied = output / 'probe.check'
    subprocess.run(['debugfs', str(image), '-R', f'dump /venuos-profile {copied}'], check=True)
    if base.sha256(copied) != base.sha256(binary):
        raise RuntimeError('injected probe checksum differs')
    copied.unlink()
    subprocess.run(['debugfs', str(image), '-R', f'dump /root/.cargo/bin/cargo {copied}'], check=True)
    if not copied.is_file() or base.sha256(copied) != base.sha256(shim):
        raise RuntimeError('injected Cargo shim checksum differs')
    copied.unlink()
    manifest.update(measurement='prepared-profile-input', probe_sha256=base.sha256(binary),
                    original_image=str(original), compile_shim_sha256=base.sha256(shim))
    manifest['assets'][arch].update(image=str(image), image_sha256=base.sha256(image))
    base.write_json(output / 'manifest.json', manifest)
    base.write_json(output / 'status.json', {'state': 'prepared', 'arch': arch})
    return manifest


def qperf_arguments(elf, raw, freq, max_depth=256, queue_size=4096, callback_stride=256):
    if not 1 <= freq <= 1000 or not 1 <= max_depth <= 1024 or not 1 <= queue_size <= 65536:
        raise ValueError('qperf requires freq=1..1000, max_depth=1..1024, queue_size=1..65536')
    if not 1 <= callback_stride <= 1048576:
        raise ValueError('callback_stride must be in 1..1048576')
    sections = subprocess.check_output(['readelf', '-SW', str(elf)], text=True)
    ranges = []
    for line in sections.splitlines():
        match = re.match(r'\s*\[\s*\d+\]\s+(\.head\.text|\.text)\s+\S+\s+([0-9a-fA-F]+)\s+\S+\s+([0-9a-fA-F]+)', line)
        if match:
            start, size = int(match[2], 16), int(match[3], 16)
            if size:
                ranges.append((start, start + size))
    if not ranges or '.debug_info' not in sections:
        raise RuntimeError('qperf requires kernel text ranges and DWARF')
    start, end = min(r[0] for r in ranges), max(r[1] for r in ranges)
    plugin = ROOT / 'tools/qperf/target/release/libqperf.so'
    if not plugin.is_file() or ',' in str(raw) or ',' in str(plugin):
        raise RuntimeError('missing qperf plugin or comma in plugin path')
    # BuildStorm runs after the MMU handoff. Exclude physical boot aliases,
    # which could otherwise misclassify low userspace PCs as kernel text.
    params = (f'{plugin},freq={freq},max_depth={max_depth},queue_size={queue_size}'
              f',callback_stride={callback_stride},mode=tb,callchain=fp,out={raw}'
              f',filter_kernel=1,filter_start=0x{start:x},filter_end=0x{end:x}')
    return ['-plugin', params]


def analyze_qperf(output, arch, result, include_inline=False):
    directory = output / f'{arch}-1'
    (directory / 'coverage.json').unlink(missing_ok=True)
    if not result.get('ok'):
        raise RuntimeError('workload did not complete successfully; full workload coverage is unavailable')
    elf = output / 'assets' / arch / 'starryos'
    symbols = subprocess.check_output(['nm', '-Pg', '--defined-only', str(elf)], text=True)
    linked = re.search(r'(?m)^__someboot_main T ([0-9a-fA-F]+)', symbols)
    console = (directory / 'console.log').read_text(errors='replace')
    runtime = re.search(r'Jumping to main entry point at (0x[0-9a-fA-F]+)', console)
    if linked is None or runtime is None or int(linked[1], 16) != int(runtime[1], 16):
        raise RuntimeError('kernel runtime/link address agreement could not be verified')
    phases = result['phases']
    # Receive timestamps approximate the plugin clock. Preserve every sample
    # in complementary phases and report the boundary uncertainty explicitly.
    origin = phases['plugin_install_s']
    start = phases['compile_begin_s'] - origin
    stop = phases['compile_end_s'] - origin
    if start < 0 or stop <= start:
        raise RuntimeError('qperf compile sampling window is empty')
    window = {'start_sec': start, 'stop_sec': stop, 'boundary_method':
              'console receive time minus plugin-install message; approximate, not guest timestamps',
              'scope': 'kernel samples only; timed=[start,stop), non-timed is its complement',
              'inline_frames': include_inline}
    base.write_json(directory / 'window.json', window)
    summary = dict(line.split(' = ', 1) for line in (directory / 'qperf.summary.txt').read_text().splitlines())
    for key in ('dropped_samples', 'sample_failures'):
        if int(summary.get(key, -1)) != 0:
            raise RuntimeError(f'qperf {key} is missing or nonzero')
    busy = qemu_pinning.existing_qemu_cpus()
    for core in qemu_pinning.host_cores():
        if core.siblings & busy:
            busy.update(core.siblings)
    tool_cpus = sorted(os.sched_getaffinity(0) - busy)
    if not tool_cpus:
        raise RuntimeError('no free host CPU for qperf postprocessing')
    intervals = {}
    for name, options in [('full', []),
            ('timed', ['--start-sec', str(start), '--stop-sec', str(stop)]),
            ('non-timed', ['--start-sec', str(start), '--stop-sec', str(stop), '--outside-window'])]:
        target = directory / name
        target.mkdir(exist_ok=True)
        (target / 'flamegraph.svg').unlink(missing_ok=True)
        command = ['taskset', '-c', ','.join(map(str, tool_cpus)),
            str(ROOT / 'tools/qperf/target/release/qperf-analyzer'), 'resolve',
            '-e', str(elf), str(directory / 'qperf.bin'), str(target / 'stack.folded'),
            '--strict-v3', '--symbol-cache-size', '65536', '--symbol-style', 'full',
            '--min-percent', '0', '--top', '40', '--stats', str(target / 'resolve.stats.json'),
            '--depth-summary', str(target / 'stack-depth-summary.csv'),
            '--flamegraph', str(target / 'flamegraph.svg'), *options]
        if not include_inline:
            command.append('--no-inline')
        with (target / 'analyzer.log').open('w') as log:
            subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, check=True)
        stats = json.loads((target / 'resolve.stats.json').read_text())
        if stats['raw_records'] != int(summary.get('samples', -1)):
            raise RuntimeError('qperf summary and decoded record counts differ')
        leaves = Counter()
        with (target / 'stack.folded').open() as stream:
            for line in stream:
                stack, count = line.rstrip().rsplit(' ', 1)
                leaves[stack.rsplit(';', 1)[-1]] += int(count)
        total = sum(leaves.values())
        if total != stats['selected_records']:
            raise RuntimeError('qperf folded weights and selected record counts differ')
        if total and not (target / 'flamegraph.svg').stat().st_size:
            raise RuntimeError('qperf did not produce an SVG for a nonempty interval')
        rows = ['samples\tpercent_of_kernel_samples\tleaf']
        rows.extend(f'{count}\t{100*count/total:.4f}\t{symbol}' for symbol, count in leaves.most_common())
        (target / 'leaf-hotspots.tsv').write_text('\n'.join(rows) + '\n')
        histogram = dict(csv_row.split(',') for csv_row in
                         (target / 'stack-depth-summary.csv').read_text().splitlines()[1:])
        stats['samples_at_depth_limit'] = int(histogram.get(summary['max_stack_depth'], 0))
        stats['empty'] = total == 0
        intervals[name] = stats
    if (intervals['timed']['selected_records'] + intervals['non-timed']['selected_records']
            != intervals['full']['selected_records']):
        raise RuntimeError('qperf phase partition lost or duplicated samples')
    stats = intervals['timed']
    if stats['selected_records'] < 100 or stats['selected_multi_frame_records'] == 0:
        raise RuntimeError('insufficient real workload samples or missing multi-frame stacks')
    # Keep the established timed report locations for existing consumers.
    for name in ('stack.folded', 'flamegraph.svg', 'resolve.stats.json', 'stack-depth-summary.csv',
                 'leaf-hotspots.tsv', 'analyzer.log'):
        shutil.copy2(directory / 'timed' / name, directory / name)
    report = {**stats, 'intervals': intervals, 'window': window,
        'input_sha256': {name: base.sha256(path) for name, path in (
            ('kernel_elf', elf), ('raw', directory / 'qperf.bin'),
            ('summary', directory / 'qperf.summary.txt'), ('console', directory / 'console.log'))}}
    base.write_json(directory / 'coverage.json', report)
    return report


def run(output, source, arch, mode, freq, window=None, qperf_config=None):
    # Detailed scheduler events have a fixed guest buffer. Deep CPU stacks use
    # a separate disk-streamed qperf round; never default to whole-run events.
    if mode == 'observe' and window is None:
        window = (0, 30)
    if window is not None and (mode != 'observe' or not 0 <= window[0] <= 14400 or not 1 <= window[1] <= 14400):
        raise ValueError('window requires observe mode and bounded positive duration')
    output.mkdir(parents=True)
    source_manifest = json.loads((source / 'manifest.json').read_text())
    manifest = base.freeze(output, [arch], True, source_manifest['requested_node'], source)
    manifest['measurement'] = mode
    if 'source_worktree' in source_manifest:
        manifest['source_worktree'] = source_manifest['source_worktree']
    command = '/bin/sh /glibc/buildstorm_testcode.sh'
    if mode in ('smoke', 'observe-smoke'):
        command = "/venuos-profile --latency --sample-every 1 -- /bin/sh -c 'grep -q handle_syscall /proc/kallsyms && uname -m'"
        if mode == 'observe-smoke':
            command = (
                'RUSTUP_TOOLCHAIN=nightly-2026-05-28 RUSTUP_HOME=/root/.rustup '
                'CARGO_HOME=/root/.cargo /root/.cargo/bin/cargo --version && '
                '/venuos-profile --observe --sample-every 1 --phase selftest && '
                "/venuos-profile --observe --tree --sample-every 1 --phase tree -- "
                "/bin/sh -c '/bin/echo VENUOS_TREE_OK; sleep 1' && "
                'VENUOS_REAL_CARGO=/bin/echo VENUOS_COMPILE_PROFILE=1 '
                '/root/.cargo/bin/cargo xtask arceos build --package tree-check && '
                '/venuos-profile --observe --tree --sample-every 1 --phase delayed '
                '--window-start 1 --window-seconds 1 -- /bin/sh -c '
                '"for i in 1 2 3 4 5; do /bin/echo window; sleep 1; done"'
            )
        manifest.update(official_workload=False, require_probe=True)
    if mode in ('count', 'latency'):
        options = ' --latency --sample-every 1024' if mode == 'latency' else ''
        command = f'/venuos-profile{options} -- {command}'
        manifest['require_probe'] = True
    if mode == 'observe':
        if 'compile_shim_sha256' not in source_manifest:
            raise RuntimeError('observe needs freshly prepared input with the compile shim')
        command = 'VENUOS_COMPILE_PROFILE=1 /bin/sh /glibc/buildstorm_testcode.sh'
        if window is not None:
            command = f'VENUOS_WINDOW_START={window[0]} VENUOS_WINDOW_SECONDS={window[1]} ' + command
            manifest['observation_window'] = {'start_seconds':window[0], 'duration_seconds':window[1]}
        manifest.update(require_probe=True, observation_scope='timed Cargo command and its process tree')
    manifest['guest_command'] = command
    if mode == 'qperf':
        config = dict(qperf_config or {})
        include_inline = config.pop('include_inline', False)
        qemu = Path.home() / 'opt/qemu-11.1.1/bin' / f'qemu-system-{base.TARGETS[arch][2]}'
        asset = manifest['assets'][arch]
        asset.update(qemu=str(qemu), qemu_sha256=base.sha256(qemu),
                     qemu_version=subprocess.check_output([str(qemu), '--version'], text=True).splitlines()[0])
        manifest['qemu_extra_args'] = qperf_arguments(output / 'assets' / arch / 'starryos',
                                                     output / f'{arch}-1/qperf.bin', freq, **config)
        manifest['qperf_recording'] = dict(frequency_hz=freq, max_depth=config.get('max_depth', 256),
            queue_size=config.get('queue_size', 4096), callback_stride=config.get('callback_stride', 256),
            include_inline=include_inline, scope='full QEMU session; kernel-only global rate budget',
            policy='stream samples to host disk; no per-function entry/exit tracing')
        manifest['qperf_plugin_sha256'] = base.sha256(ROOT / 'tools/qperf/target/release/libqperf.so')
    base.write_json(output / 'manifest.json', manifest)
    try:
        result = base.run_round(output, manifest, arch, 1, 600 if mode in ('smoke', 'observe-smoke') else 10800)
        if not result['ok']:
            raise RuntimeError('official workload/probe validation failed')
        if mode == 'qperf':
            result['qperf'] = analyze_qperf(output, arch, result, include_inline)
        base.write_json(output / 'result.json', result)
        base.write_json(output / 'status.json', {'state': 'complete', 'result': result})
        return result
    except BaseException as error:
        base.write_json(output / 'status.json', {'state': 'failed', 'error': str(error)})
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('operation', choices=('prepare', 'run', 'analyze'))
    parser.add_argument('--arch', choices=base.TARGETS, required=True)
    parser.add_argument('--node', type=int)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--prepared', type=Path)
    parser.add_argument('--mode', choices=('smoke', 'control', 'count', 'latency', 'qperf', 'observe', 'observe-smoke'), default='control')
    parser.add_argument('--freq', type=int, default=19)
    parser.add_argument('--max-depth', type=int, default=256)
    parser.add_argument('--queue-size', type=int, default=4096)
    parser.add_argument('--callback-stride', type=int, default=256)
    parser.add_argument('--include-inline', action='store_true')
    parser.add_argument('--window-start', type=int, default=0)
    parser.add_argument('--window-seconds', type=int)
    args = parser.parse_args()
    if args.operation != 'analyze' and args.node is None:
        parser.error('prepare/run requires --node with enough allowed cores')
    if args.window_seconds is None and args.window_start != 0:
        parser.error('--window-start requires --window-seconds')
    if args.window_seconds is not None and (args.operation != 'run' or args.mode != 'observe'
            or not 0 <= args.window_start <= 14400 or not 1 <= args.window_seconds <= 14400):
        parser.error('window requires run --mode observe and bounded positive duration')
    if args.output.exists() and args.operation != 'analyze':
        parser.error('output already exists; use a new directory')
    if not 1 <= args.freq <= 1000 or not 1 <= args.max_depth <= 1024 or not 1 <= args.queue_size <= 65536:
        parser.error('freq=1..1000, max-depth=1..1024, queue-size=1..65536 required')
    if not 1 <= args.callback_stride <= 1048576:
        parser.error('callback-stride must be in 1..1048576')
    if args.operation == 'run' and args.prepared is None:
        parser.error('run requires --prepared')
    try:
        if args.operation == 'analyze':
            manifest = json.loads((args.output / 'manifest.json').read_text())
            base.verify_kernel_files(args.output / 'assets' / args.arch, manifest['assets'][args.arch])
            saved_result = json.loads((args.output / f'{args.arch}-1/result.json').read_text())
            result = analyze_qperf(args.output.resolve(), args.arch, saved_result, args.include_inline)
            base.write_json(args.output / 'analysis-status.json', {'state': 'complete',
                'include_inline': args.include_inline, 'coverage': str(args.output / f'{args.arch}-1/coverage.json')})
        elif args.operation == 'prepare':
            result = prepare(args.output.resolve(), args.arch, args.node)
        else:
            source = args.prepared.resolve()
            saved = json.loads((source / 'manifest.json').read_text())
            if saved['requested_node'] != args.node:
                parser.error('run node must match the prepared input')
            result = run(args.output.resolve(), source, args.arch, args.mode, args.freq,
                None if args.window_seconds is None else (args.window_start,args.window_seconds),
                dict(max_depth=args.max_depth, queue_size=args.queue_size,
                     callback_stride=args.callback_stride, include_inline=args.include_inline))
    except BaseException as error:
        if args.output.exists():
            status_name = 'analysis-status.json' if args.operation == 'analyze' else 'status.json'
            base.write_json(args.output / status_name, {'state': 'failed', 'error': str(error)})
        raise
    print(json.dumps(result), flush=True)


if __name__ == '__main__':
    main()
