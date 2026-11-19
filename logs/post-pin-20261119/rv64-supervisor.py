#!/usr/bin/env python3
from datetime import datetime
import importlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
OUTPUT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / 'venuos/scripts'))
profile = importlib.import_module('buildstorm-profile')
base = profile.base
ARCH = 'rv64'
TARGET = base.TARGETS[ARCH][0]
SOURCE = ROOT / 'venuos/logs/parallel-check-20261117-201233/rv64'
PREPARED = OUTPUT / 'prepared-rv64'
PIN_COMMIT = '55bedc8'
RUSTC_LIB = '/root/.rustup/toolchains/nightly-2026-05-28-riscv64gc-unknown-linux-gnu/lib/librustc_driver-37ff94a6423d6d34.so'
SHIM = ROOT / 'venuos/probes/syscalls/cargo-shim.sh'


def state(label, **values):
    base.write_json(OUTPUT / 'rv64-supervisor-status.json', dict(state=label, updated=datetime.now().astimezone().isoformat(), **values))


def git(*args):
    return subprocess.check_output(['git', *args], cwd=ROOT, text=True).strip()


def debugfs(image, command, *, write=False):
    return subprocess.check_output(['debugfs', *(['-w'] if write else []), '-R', command, str(image)], text=True)


def prepare():
    head = git('rev-parse', 'HEAD')
    assert not git('status', '--porcelain')
    assert git('diff', '--name-only', f'{PIN_COMMIT}..{head}').splitlines() == ['venuos/BUILDSTORM-OPTIMIZATION.md']
    config = OUTPUT / 'build-riscv64-qemu-fault-metrics.toml'
    normal = (ROOT / 'venuos/configs/build-riscv64-qemu.toml').read_text()
    assert normal.count('features = [\n') == 1
    config.write_text(normal.replace('features = [\n', 'features = [\n  "starry-kernel/venuos-fault-metrics",\n'))
    config_hash = base.sha256(config)
    PREPARED.mkdir()
    build = ['taskset','-c','2-15,18-31','bash','-c','. venuos/env.sh\ncargo xtask starry build --config "$1"','bash',str(config)]
    with (PREPARED / 'build.log').open('xb') as log:
        subprocess.run(build,cwd=ROOT,stdout=log,stderr=subprocess.STDOUT,check=True)
    assert git('rev-parse','HEAD') == head and not git('status','--porcelain') and base.sha256(config)==config_hash
    manifest = base.freeze(PREPARED,[ARCH],True,0,SOURCE)
    frozen = PREPARED/'assets'/ARCH
    release = ROOT/'target'/TARGET/'release'
    for name in ('starryos','starryos.bin','starryos.axbt','starryos.axks'):
        shutil.copy2(release/name,frozen/name)
    with (PREPARED/'bin-verify.log').open('xb') as log:
        # Verify that the RV64 direct-boot binary derives from this ELF.
        expected = PREPARED/'starryos.bin.check'
        subprocess.run(['rust-objcopy','--strip-all','-O','binary',str(frozen/'starryos'),str(expected)],stdout=log,stderr=subprocess.STDOUT,check=True)
        assert base.sha256(expected)==base.sha256(frozen/'starryos.bin')
        expected.unlink()
        log.write(b'boot binary matches the freshly built ELF\n')
    profile.prepare_symbols(PREPARED,ARCH,manifest)
    assets=manifest['assets'][ARCH]
    original=Path(assets['image'])
    image=PREPARED/'rootfs.img'
    subprocess.run(['cp','--reflink=auto','--sparse=always',str(original),str(image)],check=True)
    with (PREPARED/'fsck.log').open('xb') as log:
        status=subprocess.run(['e2fsck','-fy',str(image)],stdout=log,stderr=subprocess.STDOUT).returncode
    if status not in (0,1,2,3):
        raise RuntimeError(f'RV64 snapshot fsck failed: {status}')
    if 'Fast link dest: "rustup"' not in debugfs(image,'stat /root/.cargo/bin/cargo'):
        raise RuntimeError('unexpected original Cargo proxy')
    for cmd in ('mkdir /venuos-tools','mkdir /venuos-tools/real',
                'symlink /venuos-tools/real/cargo /root/.cargo/bin/rustup',
                'rm /root/.cargo/bin/cargo',f'write {SHIM} /root/.cargo/bin/cargo',
                'set_inode_field /root/.cargo/bin/cargo mode 0100755'):
        debugfs(image,cmd,write=True)
    alias=debugfs(image,'stat /venuos-tools/real/cargo')
    if 'Fast link dest: "/root/.cargo/bin/rustup"' not in alias:
        raise RuntimeError('RV64 Cargo alias was not installed')
    shim_check=PREPARED/'cargo-shim.check'
    debugfs(image,f'dump /root/.cargo/bin/cargo {shim_check}')
    assert shim_check.read_bytes()==SHIM.read_bytes()
    shim_check.unlink()
    match=re.search(r'^Inode:\s*(\d+)\s+Type:\s+regular', debugfs(image,f'stat {RUSTC_LIB}'))
    if not match:
        raise RuntimeError('could not resolve frozen rv64 rustc driver inode')
    inode=int(match.group(1))
    manifest.update(commit=head,source_worktree={'dirty':False},kernel_source_equivalent_to=git('rev-parse',PIN_COMMIT),
                    measurement='prepared-rv64-fault-metrics',build_command=build,build_config={'path':str(config),'sha256':config_hash},
                    original_image=str(original),original_image_sha256=assets['image_sha256'],compile_shim_sha256=base.sha256(SHIM),
                    rustc_driver={'path':RUSTC_LIB,'inode':inode})
    assets.update(image=str(image),image_sha256=base.sha256(image))
    base.write_json(PREPARED/'manifest.json',manifest)
    base.verify_kernel_files(frozen,assets)
    base.write_json(PREPARED/'status.json',dict(state='prepared'))
    return inode


def run(name, flags):
    destination=OUTPUT/name
    cmd=['python3','venuos/scripts/buildstorm-fault-metrics.py','--prepared',str(PREPARED),'--arch',ARCH,'--output',str(destination),*flags]
    base.write_json(OUTPUT/f'{name}-command.json',dict(command=cmd))
    subprocess.run(cmd,cwd=ROOT,check=True)
    return json.loads((destination/'fault-metrics.json').read_text())


try:
    if sys.argv[1:] == ['--resume']:
        manifest=json.loads((PREPARED/'manifest.json').read_text())
        smoke_dir=OUTPUT/'rv64-smoke'
        result=json.loads((smoke_dir/'rv64-1/result.json').read_text())
        assert result['ok'] and result['script_exit']==0
        smoke=json.loads((smoke_dir/'fault-metrics.json').read_text())
        inode=manifest['rustc_driver']['inode']
    else:
        state('preparing')
        inode=prepare()
        state('smoke',inode=inode)
        smoke=run('rv64-smoke',['--smoke','--start','0','--seconds','12'])
    # The short run loads Cargo, so use it for the guest device identity.
    # The frozen image supplies the compiler's separate inode.
    device=smoke['root_device']
    assert device > 0
    state('official',device=device,inode=inode)
    run('rv64-compile-700',['--start','700','--seconds','30','--device',str(device),'--inode',str(inode)])
    state('complete',device=device,inode=inode)
except BaseException as error:
    state('failed',error=f'{type(error).__name__}: {error}')
    raise
