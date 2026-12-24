//! Full-block writes into a hole in one existing indirect leaf.
//! The caller owns exclusive access to this inode and its metadata.

use super::*;
use crate::error::Ext4ErrorKind;

/// Keep partial blocks, new metadata branches and fragmented space on
/// the ordinary per-block path. Reuse the lookup for a mapped full block.
pub(crate) fn try_write_full_blocks<B: BlockIo>(
    fs: &mut Ext4FileSystem,
    device: &mut Jbd2Dev<B>,
    number: InodeNumber,
    inode: &mut Ext4Inode,
    logical: u32,
    bytes: &[u8],
) -> Ext4Result<Option<(LegacyBlockAllocation, u32)>> {
    let size = fs.block_size();
    if (logical as usize) < DIRECT_BLOCKS
        || bytes.len() / size < 2
        || !inode.is_file()
        || inode.uses_extents()
    {
        return Ok(None);
    }
    let path = block_to_path(size, logical)?;
    let mut reader = LegacyBlockReader::new(fs, device, number)?;
    let (block, index) = match reader.mapping_state(inode, path)? {
        LegacyMappingState::Mapped(physical) => {
            // Same complete overwrite as write_inode_block_data. No second
            // pointer walk and no rollback record for an existing block.
            fs.datablock_cache.modify_new(device, physical, |dst| {
                dst.copy_from_slice(&bytes[..size]);
            })?;
            return Ok(Some((
                LegacyBlockAllocation {
                    physical,
                    rollback: None,
                },
                1,
            )));
        }
        LegacyMappingState::Hole(MissingLegacyBranch {
            owner: LegacyPointerOwner::Indirect { block, index },
            metadata_offsets,
        }) if metadata_offsets.is_empty() => (block, index),
        _ => return Ok(None),
    };
    let leaf = reader.read_pointer_block(block)?;
    let count = leaf[index..]
        .iter()
        .take(bytes.len() / size)
        .take_while(|&&entry| entry == 0)
        .count() as u32;
    if count < 2 {
        return Ok(None);
    }
    let updated = account_legacy_blocks(fs, inode, u64::from(count))?;
    let blocks = match fs.alloc_blocks(device, count) {
        Ok(blocks) => blocks,
        Err(error) if error.kind() == Ext4ErrorKind::NoSpace => return Ok(None),
        Err(error) => return Err(error),
    };
    let first = blocks[0];
    let mut attempted = false;
    let result = (|| {
        let start = first.to_u32()?;
        blocks[count as usize - 1].to_u32()?;
        // No pointer to a newly allocated block is visible before its entire
        // contents have been initialized. Preserve data-cache coherence too.
        fs.datablock_cache
            .write_run(device, first, count, &bytes[..count as usize * size])?;
        let reader = LegacyBlockReader::new(fs, device, number)?;
        let bounds = reader.pointer_bounds();
        device.update_block(block, true, |buffer| {
            if bounds.checked(buffer)?[index..index + count as usize]
                .iter()
                .any(|&p| p != 0)
            {
                return Err(Ext4Error::corrupted().with_operation("indirect:run_changed"));
            }
            attempted = true;
            for offset in 0..count {
                write_u32_le(start + offset, &mut buffer[(index + offset as usize) * 4..]);
            }
            Ok(())
        })?;
        Ok(start)
    })();
    let start = match result {
        Ok(start) => start,
        Err(error) => {
            if attempted {
                // A failed write may have published the block. If detaching
                // it fails, retaining the allocation is the only safe choice.
                let mut reader = LegacyBlockReader::new(fs, device, number)?;
                reader.clear_run(block, index, first.to_u32()?, count, true)?;
            }
            return Err(error_after_legacy_cleanup(
                error,
                discard_run(fs, device, first, count),
            ));
        }
    };
    let rollback = LegacyAllocationRollback {
        owner: LegacyPointerOwner::Indirect { block, index },
        published_pointer: start,
        metadata_blocks: Vec::new(),
        data_block: first,
        data_count: count,
        previous_i_blocks_lo: inode.i_blocks_lo,
        previous_i_blocks_high: inode.l_i_blocks_high,
        previous_huge_file: inode.i_flags & Ext4Inode::EXT4_HUGE_FILE_FL != 0,
    };
    *inode = updated;
    Ok(Some((
        LegacyBlockAllocation {
            physical: first,
            rollback: Some(rollback),
        },
        count,
    )))
}

impl<B: BlockIo> LegacyBlockReader<'_, '_, Jbd2Dev<B>> {
    pub(super) fn clear_run(
        &mut self,
        block: AbsoluteBN,
        index: usize,
        start: u32,
        count: u32,
        allow_empty: bool,
    ) -> Ext4Result<()> {
        self.validate_physical_block(block)?;
        let bounds = self.pointer_bounds();
        let end = index + count as usize;
        self.device.update_block(block, true, |buffer| {
            let pointers = bounds.checked(buffer)?;
            let entries = pointers
                .get(index..end)
                .ok_or_else(|| Ext4Error::corrupted().with_operation("indirect:run_range"))?;
            if allow_empty && entries.iter().all(|&p| p == 0) {
                return Ok(());
            }
            if entries
                .iter()
                .enumerate()
                .any(|(i, &p)| p != start + i as u32)
            {
                return Err(Ext4Error::corrupted().with_operation("indirect:run_rollback"));
            }
            drop(pointers);
            buffer[index * 4..end * 4].fill(0);
            Ok(())
        })
    }
}

pub(super) fn discard_run<B: BlockIo>(
    fs: &mut Ext4FileSystem,
    device: &mut Jbd2Dev<B>,
    first: AbsoluteBN,
    count: u32,
) -> Ext4Result<()> {
    let mut result = Ok(());
    for offset in (0..count).rev() {
        let block = first.checked_add(offset)?;
        fs.datablock_cache.invalidate(block);
        result = result.and(fs.free_block(device, block));
    }
    result
}
