from pathlib import Path
ROOT=Path('/home/wzy/Venuos')
def change(path,old,new):
 p=ROOT/path;s=p.read_text();assert s.count(old)==1,(path,old[:100],s.count(old));p.write_text(s.replace(old,new))
lib='venuos/probes/fault-metrics/src/lib.rs'
stages={'FileMmPin':'file_mm_pin','FileDomainRef':'file_domain_ref','ProtectGate':'protect_gate','ProtectPrepare':'protect_prepare','ProtectSnapshot':'protect_snapshot','ProtectApply':'protect_apply','ProtectCommit':'protect_commit'}
change(lib,'    FileReadPin,',''.join('    '+name+',\n' for name in stages)+'    FileReadPin,')
change(lib,'    (Stage::FileReadPin, "file_read_pin"),',''.join('    (Stage::'+name+', "'+label+'"),\n' for name,label in stages.items())+'    (Stage::FileReadPin, "file_read_pin"),')
change(lib,'    stages: [Histogram; STAGES.len()],','    stages: [Histogram; STAGES.len()],\n    protection_shape: [u64; 4],')
change(lib,'            stages: [Histogram::EMPTY; STAGES.len()],','            stages: [Histogram::EMPTY; STAGES.len()],\n            protection_shape: [0; 4],')
change(lib,'            "window 11 {} {} {}\\n",','            "window 12 {} {} {}\\n",')
anchor='/// Measures acquisition and the interval up to releasing the guard.'
extra='''/// Records leaf counts separately from nanosecond histograms. The caller
/// supplies occupied leaf sizes in bytes while holding the original MM lock.
pub fn record_protection_shape(key: u64, leaf_sizes: impl Iterator<Item = usize>) {
    let Some(timer) = Timer::start() else { return };
    let mut shape = [0_u64; 4];
    for bytes in leaf_sizes {
        shape[0] += 1;
        shape[1] += (bytes / 4096) as u64;
        shape[2] += u64::from(bytes == 4096);
        shape[3] += u64::from(bytes > 4096);
    }
    let end_ns = (timer.clock)();
    timer.record(key, end_ns, |shard| {
        for (total, count) in shard.protection_shape.iter_mut().zip(shape) {
            *total += count;
        }
    });
}

'''
change(lib,anchor,extra+anchor)
anchor='        handoff::write_balance_rows(&mut text);'
extra='''        let mut shape = [0_u64; 4];
        for shard in &DATA {
            let counts = shard.lock_irqsave().protection_shape;
            for (total, count) in shape.iter_mut().zip(counts) {
                *total += count;
            }
        }
        for (name, count) in ["protect_leaves", "protect_base_pages", "protect_4k_leaves", "protect_huge_leaves"].into_iter().zip(shape) {
            writeln!(text, "count {name} {count}").unwrap();
        }
'''
change(lib,anchor,extra+anchor)
cow='os/StarryOS/kernel/src/mm/aspace/backend/cow.rs'
change(cow,'        let _mm_pin = match pin_mm_for_rmap(space_id) {','        #[cfg(feature = "venuos-fault-metrics")]\n        let detail_timer = venuos_fault_metrics::Timer::start();\n        let _mm_pin = match pin_mm_for_rmap(space_id) {')
change(cow,'        let number =\n            u32::try_from(offset / PAGE_SIZE_4K as u64).map_err(|_| StarryError::InvalidInput)?;', '''        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = detail_timer {
            timer.finish(venuos_fault_metrics::Stage::FileMmPin, space_id.get());
        }
        let number =
            u32::try_from(offset / PAGE_SIZE_4K as u64).map_err(|_| StarryError::InvalidInput)?;''')
change(cow,'        let registered = self.cache_domain.lock().clone();','        #[cfg(feature = "venuos-fault-metrics")]\n        let detail_timer = venuos_fault_metrics::Timer::start();\n        let registered = self.cache_domain.lock().clone();')
change(cow,'        let epoch = cache.mapping_epoch();','''        let epoch = cache.mapping_epoch();
        #[cfg(feature = "venuos-fault-metrics")]
        if let Some(timer) = detail_timer {
            timer.finish(venuos_fault_metrics::Stage::FileDomainRef, space_id.get());
        }''')
p=ROOT/'os/StarryOS/kernel/src/mm/aspace/mod.rs';s=p.read_text();begin=s.index('    pub fn protect_with_reported_flags(');end=s.index('    /// Populates a fresh range inside its protection receipt.',begin);part=s[begin:end]
def edit(old,new):
 global part
 assert part.count(old)==1,(old[:100],part.count(old));part=part.replace(old,new)
def start(name):return '#[cfg(feature = "venuos-fault-metrics")]\n        let '+name+' = venuos_fault_metrics::Timer::start();\n        '
def finish(name,stage):return '#[cfg(feature = "venuos-fault-metrics")]\n        if let Some(timer) = '+name+' {\n            timer.finish(venuos_fault_metrics::Stage::'+stage+', self.id.get());\n        }\n        '
edit('        self.validate_region(start, size)?;', '        '+start('gate_timer')+'self.validate_region(start, size)?;')
edit('        let optional_prefault = cfg!', '        '+finish('gate_timer','ProtectGate')+start('prepare_timer')+'let optional_prefault = cfg!')
edit('        let protection_preimage = match self.capture_protection_leaf_preimage(range) {','        '+start('snapshot_timer')+'let protection_preimage = match self.capture_protection_leaf_preimage(range) {')
edit('        let optional_prefault = optional_prefault && protection_preimage.is_empty();','        '+finish('snapshot_timer','ProtectSnapshot')+'let optional_prefault = optional_prefault && protection_preimage.is_empty();')
edit('        let protected_leaves = protection_preimage.len();','''        let protected_leaves = protection_preimage.len();
        #[cfg(feature = "venuos-fault-metrics")]
        venuos_fault_metrics::record_protection_shape(self.id.get(), protection_preimage.iter().map(|leaf| leaf.page_size));''')
edit('        let protection = if fresh_anonymous {','        '+finish('prepare_timer','ProtectPrepare')+start('apply_timer')+'let protection = if fresh_anonymous {')
edit('        if let Err(error) = protection {','        '+finish('apply_timer','ProtectApply')+'if let Err(error) = protection {')
edit('        match self.commit_mutation_classified(mutation) {','        '+start('commit_timer')+'let commit_result = self.commit_mutation_classified(mutation);\n        '+finish('commit_timer','ProtectCommit')+'match commit_result {')
p.write_text(s[:begin]+part+s[end:])
