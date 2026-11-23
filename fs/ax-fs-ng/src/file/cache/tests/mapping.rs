use core::io::BorrowedBuf;

use super::*;

#[test]
fn independent_read_publications_and_cache_hits_share_the_index() {
    use std::{sync::mpsc, thread};

    with_test_page_provider(true, |_| {
        crate::os::task::install_test_runtime_ops();
        let backing = Arc::new(CacheTestFile::new(vec![0x41; PAGE_SIZE * 2]));
        let cached = reopen_cached_file(backing);
        let pin = cached.pin_read_page(0).unwrap().unwrap();
        let second = cached.pin_read_page(1).unwrap().unwrap();
        let epoch = cached.mapping_epoch();
        thread::scope(|scope| {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let (done_tx, done_rx) = mpsc::channel();
            let publisher = &cached;
            let source = pin.backing();
            scope.spawn(move || {
                assert_eq!(
                    publisher.with_current_read_backing(0, epoch, &source, || {
                        entered_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        Ok::<_, VfsError>(())
                    }),
                    Ok(Some(()))
                );
            });
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let reader = &cached;
            scope.spawn(move || {
                let pin = reader.pin_read_page(1).unwrap().unwrap();
                assert_eq!(pin.paddr(), second.paddr());
                let mut bytes = [0; 16];
                assert_eq!(
                    reader.read_at(&mut bytes[..], PAGE_SIZE as u64).unwrap(),
                    16
                );
                assert_eq!(bytes, [0x41; 16]);
                assert_eq!(
                    reader.with_current_read_backing(1, epoch, &pin.backing(), || {
                        Ok::<_, VfsError>(())
                    }),
                    Ok(Some(()))
                );
                done_tx.send(()).unwrap();
            });
            let overlapped = done_rx.recv_timeout(Duration::from_secs(2)).is_ok();
            // Release the first publisher even on a serial implementation so
            // failure does not strand either scoped thread.
            release_tx.send(()).unwrap();
            assert!(
                overlapped,
                "independent readers serialized on the cache index"
            );
        });
    });
}

#[test]
fn complete_read_backing_requires_current_cache_identity_and_eof() {
    with_test_page_provider(true, |_| {
        let backing = Arc::new(CacheTestFile::new(vec![0x41; PAGE_SIZE + 9]));
        let cached = reopen_cached_file(backing);
        let pin = cached.pin_read_page(0).unwrap().unwrap();
        assert!(cached.pin_read_page(1).unwrap().is_none());
        let old = pin.backing();
        let epoch = cached.mapping_epoch();
        assert_eq!(
            cached.with_current_read_backing(0, epoch, &old, || Ok::<_, VfsError>(42)),
            Ok(Some(42))
        );
        // Physical retention is separate from a transient publication pin.
        // Truncate must first reject that publication, then invalidate it once
        // the transient pin is released without freeing retained source bytes.
        let other_pin = cached.pin_cached_page(0).unwrap();
        assert_eq!(cached.set_len(0), Err(VfsError::ResourceBusy));
        drop(pin);
        assert_eq!(cached.set_len(0), Err(VfsError::ResourceBusy));
        drop(other_pin);
        cached.set_len(0).unwrap();
        assert_eq!(
            cached.with_current_read_backing(0, epoch, &old, || -> VfsResult<()> {
                panic!("stale backing published")
            }),
            Ok(None)
        );
        let mut bytes = [0; PAGE_SIZE];
        old.copy_to(BorrowedBuf::from(&mut bytes[..]).unfilled())
            .unwrap();
        assert_eq!(bytes, [0x41; PAGE_SIZE]);
        cached.write_at(&[0x72; PAGE_SIZE][..], 0).unwrap();
        let new = cached.pin_read_page(0).unwrap().unwrap();
        let current_epoch = cached.mapping_epoch();
        assert_eq!(
            cached.with_current_read_backing(0, current_epoch, &old, || -> VfsResult<()> {
                panic!("replaced backing published")
            }),
            Ok(None)
        );
        assert_eq!(
            cached.with_current_read_backing(
                0,
                current_epoch,
                &new.backing(),
                || Ok::<_, VfsError>(())
            ),
            Ok(Some(()))
        );
        drop(new);
        cached.sync(false).unwrap();

        let backing = Arc::new(CacheTestFile::new(vec![0x52; PAGE_SIZE * 3 + 9]));
        let cached = reopen_cached_file(backing);
        for number in 0..3 {
            drop(cached.pin_read_page(number).unwrap().unwrap());
        }
        let (page, neighbours) = cached.pin_read_page_window(1, 1, u64::MAX).unwrap();
        let page = page.unwrap();
        assert_eq!(page.cache_identity(), cached.identity());
        assert_eq!(page.page_number(), 1);
        assert_eq!(neighbours.len(), 2);
        assert_eq!(neighbours[0].0, -1);
        assert_eq!(neighbours[0].1.page_number(), 0);
        assert_eq!(neighbours[1].0, 1);
        assert_eq!(neighbours[1].1.page_number(), 2);
        let retained = [
            neighbours[0].1.backing(),
            page.backing(),
            neighbours[1].1.backing(),
        ];
        let batch = [(0, &retained[0]), (1, &retained[1]), (2, &retained[2])];
        let epoch = cached.mapping_epoch();
        assert_eq!(
            cached.with_current_read_backings(epoch, &batch, || Ok::<_, VfsError>(42)),
            Ok(Some(42))
        );
        assert_eq!(
            cached
                .with_current_read_backings(epoch, &batch, || Err::<(), _>(VfsError::InvalidInput)),
            Err(VfsError::InvalidInput)
        );
        for rejected in [
            &[][..],
            &[(0, &retained[0]), (0, &retained[0])][..],
            &[(0, &retained[0]), (1, &retained[2])][..],
            &[(0, &retained[0]), (3, &retained[2])][..],
        ] {
            assert_eq!(
                cached.with_current_read_backings(epoch, rejected, || -> VfsResult<()> {
                    panic!("an invalid batch published its prefix")
                }),
                Ok(None)
            );
        }
        assert_eq!(
            cached.with_current_read_backings(epoch + 1, &batch, || -> VfsResult<()> {
                panic!("an obsolete layout epoch published")
            }),
            Ok(None)
        );
        drop(page);
        assert_eq!(cached.set_len(0), Err(VfsError::ResourceBusy));
        drop(neighbours);
        cached.set_len(0).unwrap();
        assert_eq!(
            cached.with_current_read_backings(epoch, &batch, || -> VfsResult<()> {
                panic!("a truncated batch published retained physical backing")
            }),
            Ok(None)
        );

        // Exercise the full mask width with the demand at the final slot.
        // Ready neighbours must be pinned without new backing I/O, including
        // the low and high mask bits; pins still exclude truncation.
        let backing = Arc::new(CacheTestFile::new(vec![0x63; PAGE_SIZE * 64 + 9]));
        let cached = reopen_cached_file(backing.clone());
        for number in 0..64 {
            drop(cached.pin_read_page(number).unwrap().unwrap());
        }
        let mut tail = [0; 9];
        cached
            .read_at(&mut tail[..], (PAGE_SIZE * 64) as u64)
            .unwrap();
        let reads = backing.state.lock().unwrap().read_calls;
        {
            let (first, forward) = cached.pin_read_page_window(0, 0, u64::MAX).unwrap();
            assert_eq!(first.as_ref().unwrap().page_number(), 0);
            assert_eq!(forward.len(), 63);
            assert_eq!(forward.last().unwrap().0, 63);
            assert_eq!(forward.last().unwrap().1.page_number(), 63);
        }
        let (page, neighbours) = cached.pin_read_page_window(63, 63, u64::MAX).unwrap();
        assert_eq!(page.as_ref().unwrap().page_number(), 63);
        assert_eq!(neighbours.len(), 63);
        for (number, (offset, pin)) in neighbours.iter().enumerate() {
            assert_eq!(*offset, number as i8 - 63);
            assert_eq!(pin.page_number(), number as u32);
        }
        assert_eq!(backing.state.lock().unwrap().read_calls, reads);
        let retained: Vec<_> = neighbours
            .iter()
            .map(|(_, pin)| pin.backing())
            .chain(core::iter::once(page.as_ref().unwrap().backing()))
            .collect();
        let batch: Vec<_> = retained
            .iter()
            .enumerate()
            .map(|(number, backing)| (number as u32, backing))
            .collect();
        assert_eq!(
            cached.with_current_read_backings(cached.mapping_epoch(), &batch, || {
                Ok::<_, VfsError>(42)
            }),
            Ok(Some(42))
        );
        assert!(
            cached
                .pin_read_page_window(64, 0, u64::MAX)
                .unwrap()
                .0
                .is_none()
        );
        assert!(matches!(
            cached.pin_read_page_window(63, 64, u64::MAX),
            Err(VfsError::InvalidInput)
        ));
        drop(page);
        assert_eq!(cached.set_len(0), Err(VfsError::ResourceBusy));
        drop(neighbours);
        cached.set_len(0).unwrap();
    });
}

#[test]
fn cold_mapped_read_window_bounds_io_and_preserves_demand_fallback() {
    with_test_page_provider(true, |provider| {
        // A cold mapped read prepares only its bounded half-window. Verify
        // file offsets through distinct bytes, then publish the usual pins.
        let mut bytes = vec![0; PAGE_SIZE * 64 + 9];
        for (number, page) in bytes.chunks_mut(PAGE_SIZE).enumerate() {
            page.fill(number as u8);
        }
        let backing = Arc::new(CacheTestFile::new(bytes));
        let cached = reopen_cached_file(backing.clone());
        cached
            .prefetch_mapped_read_window(47, 47, u64::MAX)
            .unwrap();
        let (page, neighbours) = cached.pin_read_page_window(47, 47, u64::MAX).unwrap();
        let mut bytes = [0; PAGE_SIZE];
        page.as_ref()
            .unwrap()
            .backing()
            .copy_to(BorrowedBuf::from(&mut bytes[..]).unfilled())
            .unwrap();
        assert_eq!(bytes, [47; PAGE_SIZE]);
        assert_eq!(neighbours.len(), 31);
        assert_eq!(neighbours.first().unwrap().1.page_number(), 32);
        assert_eq!(neighbours.last().unwrap().1.page_number(), 63);
        assert_eq!(backing.state.lock().unwrap().read_calls, 1);
        cached.prefetch_mapped_read_window(64, 0, u64::MAX).unwrap();
        assert_eq!(backing.state.lock().unwrap().read_calls, 1);
        drop((page, neighbours));

        // A failed speculative fill must not become the demanded read's
        // result. A later resident demand must not start new neighbour I/O.
        let backing = Arc::new(CacheTestFile::new(vec![0x74; PAGE_SIZE * 32]));
        let cached = reopen_cached_file(backing.clone());
        backing.fail_next_read.store(true, Ordering::Release);
        assert_eq!(
            cached.prefetch_mapped_read_window(17, 17, u64::MAX),
            Err(VfsError::Io)
        );
        let (page, neighbours) = cached.pin_read_page_window(17, 17, u64::MAX).unwrap();
        assert!(neighbours.is_empty());
        page.unwrap()
            .backing()
            .copy_to(BorrowedBuf::from(&mut bytes[..]).unfilled())
            .unwrap();
        assert_eq!(bytes, [0x74; PAGE_SIZE]);
        cached
            .prefetch_mapped_read_window(17, 17, u64::MAX)
            .unwrap();
        assert_eq!(backing.state.lock().unwrap().read_calls, 1);
        assert!(
            cached
                .pin_read_page_window(17, 17, u64::MAX)
                .unwrap()
                .1
                .is_empty()
        );

        // Partial allocation failure releases prepared frames before the
        // original one-page demand is retried with an available provider.
        let backing = Arc::new(CacheTestFile::new(vec![0x75; PAGE_SIZE * 32]));
        let cached = reopen_cached_file(backing);
        let allocated = provider.alloc_count();
        let released = provider.dealloc_count();
        provider.fail_after(1);
        assert_eq!(
            cached.prefetch_mapped_read_window(17, 17, u64::MAX),
            Err(VfsError::NoMemory)
        );
        provider.fail_after(usize::MAX);
        assert_eq!(provider.alloc_count() - allocated, 1);
        assert_eq!(provider.dealloc_count() - released, 1);
        let (page, neighbours) = cached.pin_read_page_window(17, 17, u64::MAX).unwrap();
        assert!(neighbours.is_empty());
        page.unwrap()
            .backing()
            .copy_to(BorrowedBuf::from(&mut bytes[..]).unfilled())
            .unwrap();
        assert_eq!(bytes, [0x75; PAGE_SIZE]);
    });
}
