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


def qperf_arguments(elf, raw, freq):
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
    params = (f'{plugin},freq={freq},max_depth=256,queue_size=4096,mode=tb,callchain=fp,out={raw}'
              f',filter_kernel=1,filter_start=0x{start:x},filter_end=0x{end:x}')
    return ['-plugin', params]


def analyze_qperf(output, arch, result):
    directory = output / f'{arch}-1'
    elf = output / 'assets' / arch / 'starryos'
    symbols = subprocess.check_output(['nm', '-Pg', '--defined-only', str(elf)], text=True)
    linked = re.search(r'(?m)^__someboot_main T ([0-9a-fA-F]+)', symbols)
    console = (directory / 'console.log').read_text(errors='replace')
    runtime = re.search(r'Jumping to main entry point at (0x[0-9a-fA-F]+)', console)
    if linked is None or runtime is None or int(linked[1], 16) != int(runtime[1], 16):
        raise RuntimeError('kernel runtime/link address agreement could not be verified')
    phases = result['phases']
    # Console receive times approximate the plugin clock. Trim one second
    # at each end instead of treating the window edges as exact samples.
    origin = phases['plugin_install_s']
    start = phases['compile_begin_s'] - origin + 1
    stop = phases['compile_end_s'] - origin - 1
    if stop <= start:
        raise RuntimeError('qperf compile sampling window is empty')
    window = {'start_sec': start, 'stop_sec': stop, 'boundary_method':
              'console receive time minus plugin-install message; edges trimmed by 1 second'}
    base.write_json(directory / 'window.json', window)
    summary = (directory / 'qperf.summary.txt').read_text()
    for key in ('dropped_samples', 'sample_failures'):
        match = re.search(rf'(?m)^{key} = (\d+)$', summary)
        if match is None or int(match[1]) != 0:
            raise RuntimeError(f'qperf {key} is missing or nonzero')
    command = [str(ROOT / 'tools/qperf/target/release/qperf-analyzer'), 'resolve',
               '-e', str(elf), str(directory / 'qperf.bin'),
               str(directory / 'stack.folded'), '--start-sec', str(start), '--stop-sec', str(stop),
               '--symbol-style', 'full', '--min-percent', '0.3', '--top', '40',
               '--stats', str(directory / 'resolve.stats.json'),
               '--depth-summary', str(directory / 'stack-depth-summary.csv'),
               '--flamegraph', str(directory / 'flamegraph.svg')]
    busy = qemu_pinning.existing_qemu_cpus()
    for core in qemu_pinning.host_cores():
        if core.siblings & busy:
            busy.update(core.siblings)
    tool_cpus = sorted(os.sched_getaffinity(0) - busy)
    if not tool_cpus:
        raise RuntimeError('no free host CPU for qperf postprocessing')
    command = ['taskset', '-c', ','.join(map(str, tool_cpus)), *command]
    with (directory / 'analyzer.log').open('w') as log:
        subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, check=True)
    stats = json.loads((directory / 'resolve.stats.json').read_text())
    if stats['selected_records'] < 100 or stats['selected_multi_frame_records'] == 0:
        raise RuntimeError('insufficient real workload samples or missing multi-frame stacks')
    if not (directory / 'stack.folded').stat().st_size or not (directory / 'flamegraph.svg').stat().st_size:
        raise RuntimeError('qperf did not produce nonempty folded/SVG files')
    leaves = Counter()
    for line in (directory / 'stack.folded').read_text().splitlines():
        stack, count = line.rsplit(' ', 1)
        leaves[stack.rsplit(';', 1)[-1]] += int(count)
    total = sum(leaves.values())
    rows = ['samples\tpercent_of_kernel_samples\tleaf']
    rows.extend(f'{count}\t{100*count/total:.4f}\t{symbol}' for symbol, count in leaves.most_common())
    (directory / 'leaf-hotspots.tsv').write_text('\n'.join(rows) + '\n')
    return stats


def run(output, source, arch, mode, freq, window=None):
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
        qemu = Path.home() / 'opt/qemu-11.1.1/bin' / f'qemu-system-{base.TARGETS[arch][2]}'
        asset = manifest['assets'][arch]
        asset.update(qemu=str(qemu), qemu_sha256=base.sha256(qemu),
                     qemu_version=subprocess.check_output([str(qemu), '--version'], text=True).splitlines()[0])
        manifest['qemu_extra_args'] = qperf_arguments(output / 'assets' / arch / 'starryos',
                                                     output / f'{arch}-1/qperf.bin', freq)
        manifest['qperf_plugin_sha256'] = base.sha256(ROOT / 'tools/qperf/target/release/libqperf.so')
    base.write_json(output / 'manifest.json', manifest)
    try:
        result = base.run_round(output, manifest, arch, 1, 600 if mode in ('smoke', 'observe-smoke') else 10800)
        if not result['ok']:
            raise RuntimeError('official workload/probe validation failed')
        if mode == 'qperf':
            result['qperf'] = analyze_qperf(output, arch, result)
        base.write_json(output / 'result.json', result)
        base.write_json(output / 'status.json', {'state': 'complete', 'result': result})
        return result
    except BaseException as error:
        base.write_json(output / 'status.json', {'state': 'failed', 'error': str(error)})
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('operation', choices=('prepare', 'run'))
    parser.add_argument('--arch', choices=base.TARGETS, required=True)
    parser.add_argument('--node', type=int, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--prepared', type=Path)
    parser.add_argument('--mode', choices=('smoke', 'control', 'count', 'latency', 'qperf', 'observe', 'observe-smoke'), default='control')
    parser.add_argument('--freq', type=int, default=19)
    parser.add_argument('--window-start', type=int, default=0)
    parser.add_argument('--window-seconds', type=int)
    args = parser.parse_args()
    if args.window_seconds is None and args.window_start != 0:
        parser.error('--window-start requires --window-seconds')
    if args.window_seconds is not None and (args.operation != 'run' or args.mode != 'observe'
            or not 0 <= args.window_start <= 14400 or not 1 <= args.window_seconds <= 14400):
        parser.error('window requires run --mode observe and bounded positive duration')
    if args.output.exists():
        parser.error('output already exists; use a new directory')
    if args.freq < 1:
        parser.error('frequency must be positive')
    if args.operation == 'run' and args.prepared is None:
        parser.error('run requires --prepared')
    try:
        if args.operation == 'prepare':
            result = prepare(args.output.resolve(), args.arch, args.node)
        else:
            source = args.prepared.resolve()
            saved = json.loads((source / 'manifest.json').read_text())
            if saved['requested_node'] != args.node:
                parser.error('run node must match the prepared input')
            result = run(args.output.resolve(), source, args.arch, args.mode, args.freq,
                             None if args.window_seconds is None else (args.window_start,args.window_seconds))
    except BaseException as error:
        if args.output.exists():
            base.write_json(args.output / 'status.json', {'state': 'failed', 'error': str(error)})
        raise
    print(json.dumps(result), flush=True)


if __name__ == '__main__':
    main()
