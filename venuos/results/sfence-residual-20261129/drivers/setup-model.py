from pathlib import Path
import difflib,hashlib,json,os,subprocess
HERE=Path(__file__).resolve().parent
source=Path('/home/wzy/opt/src/qemu-10.0.2-la-patchJuly142025');target=HERE/'qemu-src'
missing='roms/edk2/EmulatorPkg/Unix/Host/X11IncludeHack'
if not (target/missing).is_symlink() and not (target/missing).exists():
 (target/missing).symlink_to(os.readlink(source/missing))
changes={}
def edit(name,old,new):
 p=target/name;s=p.read_text();assert s.count(old)==1,(name,s.count(old));updated=s.replace(old,new);p.write_text(updated)
 changes[name]=dict(before_sha256=hashlib.sha256((source/name).read_bytes()).hexdigest(),after_sha256=hashlib.sha256(p.read_bytes()).hexdigest())
edit('target/riscv/cpu_cfg.h','struct RISCVCPUConfig {','struct RISCVCPUConfig {\n    /* Diagnostic translation-cache model, not an ISA extension. */\n    bool venuos_sfence_page;')
edit('target/riscv/cpu.c','static const Property riscv_cpu_properties[] = {','static const Property riscv_cpu_properties[] = {\n    DEFINE_PROP_BOOL("x-sfence-page", RISCVCPU, cfg.venuos_sfence_page, false),')
edit('target/riscv/helper.h','DEF_HELPER_1(tlb_flush, void, env)','DEF_HELPER_1(tlb_flush, void, env)\nDEF_HELPER_2(tlb_flush_page_diagnostic, void, env, tl)')
edit('target/riscv/insn_trans/trans_privileged.c.inc','''    decode_save_opc(ctx, 0);
    gen_helper_tlb_flush(tcg_env);
    return true;''','''    decode_save_opc(ctx, 0);
    if (ctx->cfg_ptr->venuos_sfence_page && a->rs1 != 0) {
        gen_helper_tlb_flush_page_diagnostic(tcg_env, get_gpr(ctx, a->rs1, EXT_NONE));
    } else {
        gen_helper_tlb_flush(tcg_env);
    }
    return true;''')
p=target/'target/riscv/op_helper.c';s=p.read_text();start=s.index('void helper_tlb_flush(CPURISCVState *env)');end=s.index('\nvoid helper_tlb_flush_all',start)
block=s[start:end].replace('helper_tlb_flush(CPURISCVState *env)','helper_tlb_flush_page_diagnostic(CPURISCVState *env, target_ulong addr)')
block=block.replace('        tlb_flush(cs);','''        /* Keep the existing conservative path for virtualized translations. */
        if (env->virt_enabled) {
            tlb_flush(cs);
        } else {
            /* All ASIDs/MMU contexts; large-page fallback is owned by cputlb. */
            tlb_flush_page(cs, addr);
        }''')
edit('target/riscv/op_helper.c','\nvoid helper_tlb_flush_all', '\n'+block+'\nvoid helper_tlb_flush_all')
patch=''.join(''.join(difflib.unified_diff((source/name).read_text().splitlines(keepends=True),(target/name).read_text().splitlines(keepends=True),fromfile='a/'+name,tofile='b/'+name)) for name in changes)
(HERE/'qemu-page-sfence.patch').write_text(patch)
(HERE/'source.json').write_text(json.dumps(dict(original_source=str(source),diagnostic_source=str(target),changes=changes,scope='Diagnostic QEMU model only. Same binary off/on, all-address SFENCE and all privilege checks preserved, all ASIDs conservatively flushed for one VA, virtualization retains full flush. No kernel changes.'),indent=2)+'\n')
build=HERE/'qemu-build';build.mkdir()
command=[str(target/'configure'),'--target-list=riscv64-softmmu','--enable-slirp','--enable-plugins','--disable-docs','--disable-werror','--disable-tools','--disable-guest-agent','--disable-user']
(HERE/'configure-command.json').write_text(json.dumps(command,indent=2)+'\n')
with (HERE/'configure.log').open('w') as log:subprocess.run(command,cwd=build,stdout=log,stderr=subprocess.STDOUT,check=True)
with (HERE/'build.log').open('w') as log:subprocess.run(['ninja','-j','32','qemu-system-riscv64'],cwd=build,stdout=log,stderr=subprocess.STDOUT,check=True)
print('DIAGNOSTIC_QEMU_READY',hashlib.sha256((build/'qemu-system-riscv64').read_bytes()).hexdigest())
