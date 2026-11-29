from pathlib import Path
import hashlib,json,subprocess
HERE=Path(__file__).resolve().parent;ROOT=Path('/home/wzy/Venuos');PRIOR=ROOT/'venuos/logs/svvptc-support-20261129'
sha=lambda p:hashlib.sha256(p.read_bytes()).hexdigest()
source=ROOT/'test-suit/starryos/qemu/system/bugfix-clone3-badsize/src/main.c';binary=HERE/'clone3-badsize'
command=['/home/wzy/opt/riscv64-linux-musl-cross/bin/riscv64-linux-musl-gcc','-O2','-static','-std=c11','-Wall','-Wextra','-Werror',str(source),'-o',str(binary)]
subprocess.run(command,check=True)
image=HERE/'clone3-rootfs.img';assert not image.exists()
original=PRIOR/'mm-rootfs.img';original_sha=sha(original)
subprocess.run(['cp','--reflink=auto','--sparse=always','--',str(original),str(image)],check=True)
assert sha(image)==original_sha
commands=HERE/'clone3-inject.commands';commands.write_text(f'rm /usr/bin/starry-test-suit/mm-transition-safety\nwrite {binary} /usr/bin/starry-test-suit/clone3-badsize\nset_inode_field /usr/bin/starry-test-suit/clone3-badsize mode 0100755\n')
with (HERE/'clone3-inject.log').open('w') as log:subprocess.run(['debugfs','-w','-f',str(commands),str(image)],check=True,stdout=log,stderr=subprocess.STDOUT)
dump=HERE/'clone3-readback';subprocess.run(['debugfs','-R',f'dump /usr/bin/starry-test-suit/clone3-badsize {dump}',str(image)],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
assert sha(dump)==sha(binary);assert sha(original)==original_sha
text=(PRIOR/'competition-mm.toml').read_text().replace(str(PRIOR/'mm-rootfs.img'),str(image)).replace('SVVPTC_MM_','FORK_CLONE3_')
(HERE/'clone3-qemu.toml').write_text(text)
(HERE/'clone3-preparation.json').write_text(json.dumps(dict(command=command,source=str(source),source_sha256=sha(source),binary_sha256=sha(binary),readback_sha256=sha(dump),original_rootfs_sha256=original_sha,rootfs_sha256=sha(image),scope='Existing C regression compiled unchanged; injected only into a private prepared rootfs. Actual execution remains cargo xtask starry test qemu with fixed candidate ELF.'),indent=2)+'\n')
