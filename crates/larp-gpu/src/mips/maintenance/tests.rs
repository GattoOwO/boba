use super::*;

const NAME: Name = Name {
    path: 3,
    index: 2,
    first: 0,
};

fn fixture(aliases: usize, loaded: bool) -> (Mips, Arc<Hosted>, Vec<u64>) {
    let mut m = Mips::default();
    let key = [3, 0, 0, 0, 64, 0, 64, 0x10001, 28, 1, 0, 1, 0, 0];
    let shape = crate::texevents::handle_shape(&key, 0).unwrap();
    let source = Hosted::for_compaction_test(7);
    source.set_sent(1);
    let mut handles = Vec::new();
    for _ in 0..aliases {
        let range = Range {
            kind: Kind::Whole,
            texinfo: 0,
            class: 0,
            desc: key,
            first: 0,
            size: 16384,
            cpu_read: false,
            shifted: false,
            content: None,
        };
        let r = Record {
            range,
            key,
            shown: Some((0, shape.clone(), source.clone())),
            shown_name: (!loaded).then_some(NAME),
            shown_whole: true,
            shown_hashes: None,
            target: 0,
            changes: VecDeque::new(),
            next_change: 0,
            cpu_slices: BTreeMap::new(),
            cpu_image: None,
            loaded: loaded.then(|| {
                Box::new(Loading {
                    field: true,
                    told: true,
                    objects: 0,
                    row_prefix: None,
                    row_epoch: 0,
                    readback: Readback::Card(source.clone(), None),
                    landing: None,
                })
            }),
        };
        handles.push(insert(&mut m, r));
    }
    if !loaded {
        assert!(m.store.enter(NAME, key, &source, None));
        m.store.by_name.get_mut(&NAME).unwrap().users = aliases as u32;
    }
    (m, source, handles)
}

fn plan(m: Mips) -> (Mips, Placement) {
    let lock = RwLock::new(Some(m));
    let order = candidates(&lock, &[7], Caller::Worker).unwrap();
    let mut batch = place(order, |_| {
        assert!(
            lock.try_write().is_ok(),
            "placement must not hold the handles lock"
        );
        Attempt::Placed(Hosted::for_compaction_test(9), 3, 65_536)
    });
    assert_eq!(batch.len(), 1);
    (lock.into_inner().unwrap().unwrap(), batch.pop().unwrap())
}

#[test]
fn shared_texture_has_one_copy_and_switches_every_handle_and_store_together() {
    let (m, old, handles) = fixture(3, false);
    let (mut m, p) = plan(m);
    assert!(still_movable(&mut m, &p.source));
    let mut seen = Vec::new();
    publish(&mut m, &p, |handle, _, _, _, new, ops| {
        assert!(Arc::ptr_eq(&new, &p.destination));
        if seen.is_empty() {
            let [
                Op::Copy {
                    from,
                    into,
                    subresources,
                },
            ] = ops.as_slice()
            else {
                panic!("one copy")
            };
            assert!(Arc::ptr_eq(from, &old) && Arc::ptr_eq(into, &new));
            assert_eq!(subresources, &[(0, 0), (1, 1), (2, 2)]);
        } else {
            assert!(ops.is_empty());
        }
        seen.push(handle);
    });
    assert_eq!(seen, handles);
    for handle in handles {
        let shown = record(&mut m, handle).unwrap().shown.as_ref().unwrap();
        assert!(Arc::ptr_eq(&shown.2, &p.destination));
    }
    assert!(Arc::ptr_eq(&m.store.by_name[&NAME].hosted, &p.destination));
    assert!(!still_movable(&mut m, &p.source));
}

#[test]
fn stale_group_is_abandoned_if_one_alias_or_store_user_changes() {
    for race in 0..7 {
        let (m, _, handles) = fixture(2, false);
        let (mut m, p) = plan(m);
        let last = record(&mut m, handles[1]).unwrap();
        match race {
            0 => m.slots[1].generation += 1,
            1 => last.shown = None,
            2 => last.shown.as_mut().unwrap().2 = Hosted::for_compaction_test(7),
            3 => last.next_change += 1,
            4 => last.shown_name = None,
            5 => m.store.by_name.get_mut(&NAME).unwrap().users += 1,
            _ => m.store.by_name.get_mut(&NAME).unwrap().hosted = Hosted::for_compaction_test(7),
        }
        assert!(!still_movable(&mut m, &p.source), "race {race}");
    }
}

#[test]
fn loaded_handle_rejects_transient_objects_unfinished_uploads_and_old_readback_sources() {
    for race in 0..5 {
        let (m, _, handles) = fixture(1, true);
        let (mut m, p) = plan(m);
        assert!(still_movable(&mut m, &p.source));
        let l = record(&mut m, handles[0]).unwrap().loaded.as_mut().unwrap();
        match race {
            0 => l.objects = 1,
            1 => l.invalidate_rows(),
            2 => l.landing = Some(Arc::new(Landing::default())),
            3 => l.readback = Readback::Unavailable,
            _ => l.readback = Readback::Card(Hosted::for_compaction_test(7), None),
        }
        assert!(!still_movable(&mut m, &p.source), "race {race}");
    }
}

#[test]
fn blocked_driver_does_not_hold_handles_and_split_drain_can_retry_a_busy_batch() {
    let (m, old, handles) = fixture(1, true);
    let lock = RwLock::new(Some(m));
    let ready = Mutex::new(Vec::new());
    let (started, wait) = mpsc::channel();
    let (resume, blocked) = mpsc::channel();
    std::thread::scope(|s| {
        let lock = &lock;
        let ready = &ready;
        let worker = s.spawn(move || {
            let order = candidates(lock, &[7], Caller::Worker).unwrap();
            let batch = place(order, |_| {
                started.send(()).unwrap();
                blocked.recv().unwrap();
                Attempt::Placed(Hosted::for_compaction_test(9), 1, 65536)
            });
            *ready.lock().unwrap() = batch;
        });
        wait.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let guard = lock.try_write();
        resume.send(()).unwrap();
        let mut guard = guard.expect("storage worker must be able to change the source");
        record(guard.as_mut().unwrap(), handles[0])
            .unwrap()
            .loaded
            .as_mut()
            .unwrap()
            .objects = 1;
        worker.join().unwrap();
        assert!(!publish_ready(ready, lock));
        assert_eq!(ready.lock().unwrap().len(), 1);
        drop(guard);
        assert!(publish_ready(ready, lock));
    });
    assert!(ready.into_inner().unwrap().is_empty());
    let mut m = lock.into_inner().unwrap().unwrap();
    let r = record(&mut m, handles[0]).unwrap();
    assert!(Arc::ptr_eq(&r.shown.as_ref().unwrap().2, &old));
    assert!(r.loaded.as_ref().unwrap().readback.on_card(&old));
}

#[test]
fn worker_completes_its_scan_after_contention_while_submission_skips_it() {
    let (m, _, _) = fixture(1, true);
    let lock = RwLock::new(Some(m));
    let guard = lock.write().unwrap();
    std::thread::scope(|s| {
        let (signal, started) = mpsc::channel();
        let lock = &lock;
        let scan = s.spawn(move || {
            assert!(candidates(lock, &[7], Caller::Submission).is_none());
            signal.send(()).unwrap();
            candidates(lock, &[7], Caller::Worker).unwrap()
        });
        started
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        drop(guard);
        assert_eq!(scan.join().unwrap().len(), 1);
    });
}

#[test]
fn calm_compaction_slices_and_submission_deadline_bound_work_and_allow_concurrent_readers() {
    let (m, _, _) = fixture(1, true);
    let lock = RwLock::new(Some(m));
    // A concurrent reader (e.g. view_of or dstorage destination lookup) must
    // not block candidates() when no kept textures need dropping.
    let reader = lock.read().unwrap();
    let order = candidates(&lock, &[7], Caller::Submission).expect("shared read scan");
    assert_eq!(order.len(), 1);
    drop(reader);

    let calm = Limits::for_pass(Caller::Worker, Pressure::default());
    assert_eq!(calm.max_textures, COMPACT_CALM_TEXTURES);
    assert_eq!(calm.max_bytes, COMPACT_CALM_BYTES);
    assert!(calm.deadline.is_none());

    let pressure = Limits::for_pass(
        Caller::Submission,
        Pressure {
            level: 1,
            over_target: false,
            at_budget: false,
        },
    );
    assert_eq!(pressure.max_textures, COMPACT_MOST_TEXTURES);
    assert_eq!(pressure.max_bytes, COMPACT_MOST_BYTES);
    assert!(pressure.deadline.is_some());

    // An already-expired deadline stops after at most one placement so a sync
    // pass cannot stall the submission thread across dozens of relocations.
    let many: Vec<Group> = (0..20)
        .map(|_| Group {
            rank: 0,
            hosted: Hosted::for_compaction_test(7),
            name: None,
            handles: Vec::new(),
        })
        .collect();
    let expired = Limits {
        max_textures: COMPACT_MOST_TEXTURES,
        max_bytes: COMPACT_MOST_BYTES,
        deadline: Some(std::time::Instant::now() - std::time::Duration::from_millis(1)),
    };
    let placed = place_limited(many, expired, |_| {
        Attempt::Placed(Hosted::for_compaction_test(9), 1, 4096)
    });
    assert_eq!(placed.len(), 1);
}

#[test]
fn per_look_limits_include_abandoned_placements_but_exclude_unsupported_formats() {
    let order = || {
        (0..100)
            .map(|_| Group {
                rank: 0,
                hosted: Hosted::for_compaction_test(7),
                name: None,
                handles: Vec::new(),
            })
            .collect()
    };
    let allocate = |bytes| Attempt::Placed(Hosted::for_compaction_test(9), 1, bytes);
    assert_eq!(place(order(), |_| allocate(1)).len(), COMPACT_MOST_TEXTURES);
    assert_eq!(place(order(), |_| allocate(20 << 20)).len(), 1);
    assert!(place(order(), |_| allocate(COMPACT_MOST_BYTES + 1)).is_empty());
    assert_eq!(
        place(order(), |_| allocate(COMPACT_MOST_BYTES / 2)).len(),
        2
    );
    let mut tries = 0;
    assert!(
        place(order(), |_| {
            tries += 1;
            if tries <= 6 {
                Attempt::Skip
            } else {
                Attempt::Refused
            }
        })
        .is_empty()
    );
    assert_eq!(tries, 6 + COMPACT_MOST_REFUSED);
}

fn keep_in_store(store: &mut Store, tick: u64, bytes: u64) -> Arc<Hosted> {
    let name = Name { path: 7, index: tick as u32, first: 0 };
    let hosted = Hosted::for_compaction_test(1);
    store.by_name.insert(
        name,
        Stored {
            hosted: hosted.clone(),
            key: [0; 14],
            users: 0,
            since: tick,
            bytes,
            hashes: None,
        },
    );
    store.kept.insert(tick, name);
    store.kept_bytes += bytes;
    hosted
}

#[test]
fn worker_trim_skips_write_lock_on_calm_frames_and_samples_off_lock_under_pressure() {
    let mut m = Mips::default();
    let kept_a = keep_in_store(&mut m.store, 1, 64 << 20);
    let kept_b = keep_in_store(&mut m.store, 2, 64 << 20);
    let lock = RwLock::new(Some(m));
    let last = AtomicU64::new(0);
    let calm_figures = crate::cardmem::Figures {
        budget: 16 << 30,
        system: 16 << 30,
        used: 4 << 30,
    };

    // Calm frame: even while a reader holds the shared MIPS lock (e.g. a
    // dstorage shield worker), worker_trim must not take MIPS.write().
    let reader = lock.read().unwrap();
    let ok = worker_trim(&lock, &last, 10, 128 << 20, Some(256 << 20), || TrimSample {
        sample: 1,
        figures: Some(calm_figures),
        holes: None,
    });
    assert!(ok);
    assert_eq!(last.load(Relaxed), 10);
    assert_eq!(Arc::strong_count(&kept_a), 2);
    assert_eq!(Arc::strong_count(&kept_b), 2);
    drop(reader);

    // Over cap: must sample outside the write lock, then acquire write and evict
    // the oldest kept texture to bring kept_bytes down to the 64 MiB cap.
    let ok = worker_trim(&lock, &last, 11, 128 << 20, Some(64 << 20), || {
        assert!(
            lock.try_write().is_ok(),
            "card memory must be sampled outside the MIPS write lock"
        );
        TrimSample {
            sample: 2,
            figures: Some(calm_figures),
            holes: None,
        }
    });
    assert!(ok);
    assert_eq!(last.load(Relaxed), 11);
    assert_eq!(Arc::strong_count(&kept_a), 1, "evicted oldest entry dropped off-lock");
    assert_eq!(Arc::strong_count(&kept_b), 2, "newer entry within cap retained");
    assert_eq!(lock.read().unwrap().as_ref().unwrap().store.kept_bytes, 64 << 20);

    // Under VRAM pressure (asked > 0, no heap holes): evicts the remaining kept entry.
    let pressure_figures = crate::cardmem::Figures {
        budget: 8 << 30,
        system: 8 << 30,
        used: 8 << 30,
    };
    let ok = worker_trim(&lock, &last, 12, 64 << 20, Some(256 << 20), || {
        assert!(
            lock.try_write().is_ok(),
            "pressure trim must sample outside the MIPS write lock"
        );
        TrimSample {
            sample: 3,
            figures: Some(pressure_figures),
            holes: Some(0),
        }
    });
    assert!(ok);
    assert_eq!(Arc::strong_count(&kept_b), 1);
    assert_eq!(lock.read().unwrap().as_ref().unwrap().store.kept_bytes, 0);
}

#[test]
fn try_trim_samples_card_memory_before_taking_write_lock() {
    let mut m = Mips::default();
    let kept = keep_in_store(&mut m.store, 1, 64 << 20);
    let lock = RwLock::new(Some(m));
    let last = AtomicU64::new(5);
    let ok = try_trim_with(&lock, &last, 6, || {
        assert!(
            lock.try_write().is_ok(),
            "try_trim must sample card memory outside the MIPS write lock"
        );
        TrimSample {
            sample: 1,
            figures: None,
            holes: None,
        }
    });
    assert!(ok);
    assert_eq!(Arc::strong_count(&kept), 1);
    assert_eq!(lock.read().unwrap().as_ref().unwrap().store.kept_bytes, 0);
}

#[test]
fn stale_off_lock_sample_does_not_roll_back_newer_store_look() {
    let mut m = Mips::default();
    let kept = keep_in_store(&mut m.store, 1, 64 << 20);
    m.store.looked = Some((10, 5));
    m.store.limit = 128 << 20;
    let stale = TrimSample {
        sample: 4,
        figures: None,
        holes: None,
    };
    let retired = m.store.trim_with_sample(10, stale, Some(128 << 20));
    assert!(retired.is_empty());
    assert_eq!(m.store.looked, Some((10, 5)));
    assert_eq!(m.store.limit, 128 << 20);
    assert_eq!(m.store.kept_bytes, 64 << 20);
    assert_eq!(Arc::strong_count(&kept), 2);
}
