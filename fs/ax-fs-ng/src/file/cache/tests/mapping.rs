use core::io::BorrowedBuf;

use super::*;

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
        let (page, neighbours) = cached.pin_read_page_window(1, 1, u8::MAX).unwrap();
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
    });
}
