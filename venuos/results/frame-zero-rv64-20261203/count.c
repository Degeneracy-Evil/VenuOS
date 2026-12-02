/* SPDX-License-Identifier: Apache-2.0 */
#include <glib.h>
#include <inttypes.h>
#include <qemu-plugin.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
QEMU_PLUGIN_EXPORT int qemu_plugin_version=QEMU_PLUGIN_VERSION;
enum { ND=5, NB=3 };
typedef struct { struct qemu_plugin_register *ra,*size;GByteArray *scratch; } SiteCpu;
static SiteCpu cpu[12];
static atomic_bool active;
static GMutex event_lock;
static atomic_uint_fast64_t calls[ND][NB],bytes[ND][NB];
static unsigned window;
static FILE *out;
static uint64_t getarg(struct qemu_plugin_register *r,GByteArray *b){
 g_byte_array_set_size(b,0);
 if(qemu_plugin_read_register(r,b)!=8)g_error("bad RV64 register width");
 uint64_t v;memcpy(&v,b->data,8);return GUINT64_FROM_LE(v);
}
static void target(unsigned id,void *opaque){
 (void)opaque;if(!atomic_load_explicit(&active,memory_order_acquire))return;
 g_mutex_lock(&event_lock);
 if(!atomic_load_explicit(&active,memory_order_relaxed)){g_mutex_unlock(&event_lock);return;}
 SiteCpu *c=&cpu[id];uint64_t ra=getarg(c->ra,c->scratch),len=getarg(c->size,c->scratch);
 unsigned site=ra==UINT64_C(0xffffffff808bd3c4)?0:ra==UINT64_C(0xffffffff808be302)?1:
  ra==UINT64_C(0xffffffff808bd5ae)?2:ra==UINT64_C(0xffffffff808bd5dc)?3:4;
 unsigned bucket=len==4096?0:len==2097152?1:2;
 atomic_fetch_add_explicit(&calls[site][bucket],1,memory_order_relaxed);
 atomic_fetch_add_explicit(&bytes[site][bucket],len,memory_order_relaxed);
 g_mutex_unlock(&event_lock);
}
static void mark(unsigned id,void *p){
 (void)id;int begin=GPOINTER_TO_INT(p);g_mutex_lock(&event_lock);
 if(begin){
  if(atomic_load(&active))g_error("nested frame begin");
  for(int s=0;s<ND;s++)for(int b=0;b<NB;b++){atomic_store(&calls[s][b],0);atomic_store(&bytes[s][b],0);}
  atomic_store_explicit(&active,true,memory_order_release);
 }else{
  if(!atomic_exchange(&active,false))g_error("frame end before begin");
  for(int s=0;s<ND;s++)for(int b=0;b<NB;b++)
   fprintf(out,"%u %d %d %"PRIuFAST64" %"PRIuFAST64"\n",window,s,b,atomic_load(&calls[s][b]),atomic_load(&bytes[s][b]));
  fflush(out);window++;
 }
 g_mutex_unlock(&event_lock);
}
static void trans(qemu_plugin_id_t id,struct qemu_plugin_tb *tb){
 (void)id;size_t n=qemu_plugin_tb_n_insns(tb);
 for(size_t i=0;i<n;i++){
  struct qemu_plugin_insn *ins=qemu_plugin_tb_get_insn(tb,i);
  uint64_t pc=qemu_plugin_insn_vaddr(ins);
  if(pc==UINT64_C(0xffffffff80006b70))qemu_plugin_register_vcpu_insn_exec_cb(ins,target,QEMU_PLUGIN_CB_R_REGS,NULL);
  else if(pc==0x102be||pc==0x102c4){
   uint32_t w=0;if(qemu_plugin_insn_size(ins)==4&&qemu_plugin_insn_data(ins,&w,4)==4&&
      GUINT32_FROM_LE(w)==(pc==0x102be?0x5a100013:0x5a200013))
    qemu_plugin_register_vcpu_insn_exec_cb(ins,mark,QEMU_PLUGIN_CB_NO_REGS,GINT_TO_POINTER(pc==0x102be));
  }
 }
}
static void init(qemu_plugin_id_t id,unsigned which){
 (void)id;if(which>=12)g_error("unexpected vCPU");
 SiteCpu *c=&cpu[which];c->scratch=g_byte_array_new();GArray *r=qemu_plugin_get_registers();
 for(unsigned i=0;i<r->len;i++){
  qemu_plugin_reg_descriptor *reg=&g_array_index(r,qemu_plugin_reg_descriptor,i);
  if(!strcmp(reg->name,"ra")||!strcmp(reg->name,"x1"))c->ra=reg->handle;
  if(!strcmp(reg->name,"a2")||!strcmp(reg->name,"x12"))c->size=reg->handle;
 }
 g_array_free(r,true);if(!c->ra||!c->size)g_error("missing argument registers");
}
QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id,const qemu_info_t *info,int argc,char **argv) {
 if(!info->system_emulation||strcmp(info->target_name,"riscv64")||argc!=1)return -1;
 if(strncmp(argv[0],"out=",4))return -1;
 out=fopen(argv[0]+4,"w");if(!out)return -1;
 qemu_plugin_register_vcpu_init_cb(id,init);qemu_plugin_register_vcpu_tb_trans_cb(id,trans);return 0;
}
