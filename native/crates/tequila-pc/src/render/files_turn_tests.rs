//! Camera-reveal bursts on the software copy queue. Advance frames explicitly so
//! additional worker wakes and fence completions cannot grant another allowance.

use super::super::files_tiles::tests::{described, painted};
use super::super::testgpu::Gpu;
use super::*;

fn card_for(gpu: &Gpu, smooth: bool, budget: Duration) -> Arc<Card> {
    Card::with(&gpu.device, Options {
        turn_smooth: smooth, deep: None, new_budget: Some(budget), in_world_override: Some(true),
        queue: true, opt2: true, skip_empty: true, batch: true, stutter_guard: true,
        ..Options::new()
    }).unwrap()
}

/// First view, then a new top mip retaining the old mip. The worker must see both
/// in that order, even when one list is cut short between the two.
fn pairs(card: &Arc<Card>, count: u64) -> Vec<Arc<Tex>> {
    let key = described(3, 64, 64, 1, 2, 28);
    let layout = tiles::layout(&key).unwrap();
    let (bytes, _) = painted(&layout, 71);
    let read = Read { bytes: &bytes, offset: 0, image: &layout, shift: 0 };
    (1..=count).map(|handle| {
        let old = Tex::new(card, &key, &layout, 1);
        let new = Tex::new(card, &key, &layout, 0);
        let kept = Card::common(&old, &new, 1, 0).unwrap();
        let send = |into: &Arc<Tex>, level, kept| {
            let upload = card.lay(into, &read, &[(level, 0)]).unwrap().0;
            card.send(Job { handle, into: into.clone(), uploads: vec![upload], kept, since: Instant::now() });
        };
        send(&old, 1, None);
        send(&new, 0, Some((old, vec![kept])));
        new
    }).collect()
}

fn check_image(card: &Card, tex: &Tex) {
    let layout = tiles::layout(&described(3, 64, 64, 1, 2, 28)).unwrap();
    let (_, expected) = painted(&layout, 71);
    for level in [0, 1] {
        assert_eq!(card.read(tex, &layout, level).unwrap(), expected[&(level, 0)]);
    }
}

fn drain_frame(worker: &mut Worker, card: &Card, order: &mut Vec<(u64, bool)>) {
    let mut record = |d| {
        let Done::Filled(j) = d else { panic!("unexpected upload result") };
        order.push((j.handle, j.kept.is_some()));
    };
    worker.turn(card, &mut record);
    worker.land(card, u64::MAX, &mut record);
}

#[test]
fn mixed_burst_shares_the_count_across_lists_and_wakes_and_rolls_back() {
    let Some(gpu) = upload_test_gpu() else { return };
    const PAIRS: usize = 384;
    // The long budget isolates the count limit from the speed of the host.
    let long = Duration::from_secs(60);
    let normal = Duration::from_millis(NEW_A_FRAME_MS);
    for (smooth, budget) in [(false, long), (true, long), (true, normal), (false, normal)] {
        let card = card_for(&gpu, smooth, budget);
        let textures = pairs(&card, PAIRS as u64);
        let (mut worker, mut order) = (Worker::default(), Vec::new());
        let mut counts = Vec::new();
        let mut times = Vec::new();
        while !worker.idle(&card) {
            card.begins();
            let before = order.len();
            let began = Instant::now();
            drain_frame(&mut worker, &card, &mut order);
            times.push(began.elapsed());
            let count = order.len() - before;
            assert!(count > 0 && (!smooth || count <= UPLOADS_A_FRAME));
            counts.push(count);
            drain_frame(&mut worker, &card, &mut order);
            assert_eq!(order.len(), before + count, "a wake refilled the same frame");
        }
        let lists = card.counts.lists.load(Relaxed);
        println!("smooth={smooth}, budget={budget:?}, uploads per frame {counts:?}, {lists} lists, WARP turns including fence {times:?}");
        let limit = if smooth { UPLOADS_A_FRAME } else { 2 * PAIRS };
        if budget == long {
            assert_eq!(counts, vec![limit; 2 * PAIRS / limit]);
            assert_eq!(lists as usize, (2 * PAIRS).div_ceil(UPLOADS_PER_LIST));
        }
        assert_eq!(card.counts.made.load(Relaxed), 2 * PAIRS as u64);
        assert_eq!(card.counts.parts_kept.load(Relaxed), PAIRS as u64);
        let mut seen = vec![0; PAIRS];
        for (handle, upgrade) in order {
            let n = &mut seen[handle as usize - 1];
            assert_eq!(*n, usize::from(upgrade));
            *n += 1;
        }
        assert_eq!(seen, vec![2; PAIRS]);
        for i in [0, UPLOADS_PER_LIST - 1, UPLOADS_A_FRAME, PAIRS - 1] {
            check_image(&card, &textures[i]);
        }
    }
    assert!(gpu.complaints().is_empty());
}

#[test]
fn a_deep_queue_gets_larger_limits_and_keeps_every_handle_in_order() {
    let Some(gpu) = upload_test_gpu() else { return };
    const PAIRS: usize = 384;
    // The long budget isolates the queue's depth from the speed of the host.
    let card = Card::with(&gpu.device, Options {
        turn_smooth: true, deep: Some(DEEP), new_budget: Some(Duration::from_secs(60)), in_world_override: Some(true),
        queue: true, opt2: true, skip_empty: true, batch: true, stutter_guard: true,
        ..Options::new()
    }).unwrap();
    let textures = pairs(&card, PAIRS as u64);
    assert!(2 * PAIRS > DEEP);
    let (mut worker, mut order) = (Worker::default(), Vec::new());
    let mut counts = Vec::new();
    while !worker.idle(&card) {
        card.begins();
        let before = order.len();
        drain_frame(&mut worker, &card, &mut order);
        counts.push(order.len() - before);
    }
    println!("deep queue, uploads per frame {counts:?}");
    let most = DEEP_TIMES as usize * UPLOADS_A_FRAME;
    assert!(counts[0] > UPLOADS_A_FRAME, "a deep queue was held to the usual count: {counts:?}");
    assert!(counts.iter().all(|&c| c <= most), "a deep queue went past {most} a frame: {counts:?}");
    assert!(counts.iter().skip_while(|&&c| c > UPLOADS_A_FRAME).all(|&c| c <= UPLOADS_A_FRAME), "the usual count did not come back: {counts:?}");
    assert_eq!(card.counts.deep.load(Relaxed), 1);
    assert_eq!(card.counts.made.load(Relaxed), 2 * PAIRS as u64);
    let mut seen = vec![0; PAIRS];
    for (handle, upgrade) in order {
        let n = &mut seen[handle as usize - 1];
        assert_eq!(*n, usize::from(upgrade));
        *n += 1;
    }
    assert_eq!(seen, vec![2; PAIRS]);
    for i in [0, UPLOADS_A_FRAME, PAIRS - 1] {
        check_image(&card, &textures[i]);
    }
    assert!(gpu.complaints().is_empty());
}

#[test]
fn a_deep_queue_has_three_times_the_count_and_the_time_of_a_frame() {
    let budget = Duration::from_millis(4);
    let mut pace = Pace { smooth: true, deep: true, new_budget: Some(budget), ..Pace::default() };
    pace.turn(1, Instant::now());
    let most = DEEP_TIMES as usize * UPLOADS_A_FRAME;
    pace.record_new(Duration::ZERO, most - 1);
    assert!(!pace.new_full());
    assert_eq!(pace.room(), 1);
    pace.record_new(Duration::ZERO, 1);
    assert!(pace.new_full());

    let mut pace = Pace { smooth: true, deep: true, new_budget: Some(budget), ..Pace::default() };
    pace.turn(1, Instant::now());
    pace.record_new(budget * 2, 1);
    assert!(!pace.new_full(), "a deep queue was held to the usual time");
    pace.deep = false;
    assert!(pace.new_full(), "a shallow queue kept the larger time");
    pace.deep = true;
    pace.record_new(budget, 1);
    assert!(pace.new_full());
}

#[test]
fn small_mips_with_no_new_rows_still_cost_creations_and_cache_hits_do_not() {
    let mut pace = Pace { smooth: true, new_budget: Some(Duration::from_millis(4)), ..Pace::default() };
    let now = Instant::now();
    pace.turn(1, now);
    for n in 0..UPLOADS_A_FRAME {
        let mut batch = Batch::default();
        assert!(batch.pick_job(&mut pace, n as u64, true, false, 0));
        pace.record_new(Duration::from_micros(5), 1);
    }
    for i in 0..4096 {
        let mut batch = Batch::default();
        pace.turn(1, now + Duration::from_millis(10));
        assert!(!batch.pick_job(&mut pace, i, i % 2 == 0, false, 0));
        assert!(!batch.pick_job(&mut pace, i, false, true, 0), "hit overtook its handle");
        assert!(batch.pick_job(&mut pace, i + 1, false, true, 0));
    }
    pace.turn(1, now + FRAME_MOST);
    assert_eq!(pace.room(), UPLOADS_PER_LIST);
    pace.record_new(Duration::from_millis(4), 1);
    assert!(pace.new_full());
    pace.turn(2, now + FRAME_MOST);
    assert!(!pace.new_full());
}

#[test]
fn first_views_ahead_of_tiny_mips_and_list_top_ups_share_the_remaining_count() {
    let Some(gpu) = upload_test_gpu() else { return };
    let card = card_for(&gpu, true, Duration::from_millis(4));
    let n = UPLOADS_PER_LIST as u64;
    let _textures = pairs(&card, n + 2);
    // Selection only. Model the first n coarse views already sent, leaving just
    // one MiB of upgrades in front of two first views, below the byte threshold.
    lock(&card.pending).jobs.retain(|j| j.handle > n || j.kept.is_some());
    let mut pace = Pace::default();
    pace.turn(0, Instant::now());
    pace.record_new(Duration::ZERO, UPLOADS_A_FRAME - 1);
    let first = card.ahead(&mut pace);
    assert_eq!(first.iter().map(|j| j.handle).collect::<Vec<_>>(), [n + 1]);
    pace.record_new(Duration::ZERO, 1);
    assert!(card.ahead(&mut pace).is_empty() && card.next(&mut pace).is_empty());

    card.begins();
    assert!(card.ahead(&mut pace).is_empty(), "first views took two consecutive turns");
    // Account for the first upgrade as already recorded, as top_up sees it.
    let mut upgrades = vec![lock(&card.pending).jobs.pop_front().unwrap()];
    pace.spent = upgrades[0].bytes();
    pace.record_new(Duration::ZERO, UPLOADS_A_FRAME - 1);
    // An upgrade list with room for eight jobs but only one slot left this frame.
    card.top_up(&mut pace, &mut upgrades);
    assert_eq!(upgrades.iter().map(|j| j.handle).collect::<Vec<_>>(), [1, 2]);
    pace.record_new(Duration::ZERO, 1);
    card.top_up(&mut pace, &mut upgrades);
    assert_eq!(upgrades.len(), 2);
    lock(&card.pending).jobs.clear();
}

#[test]
fn a_hit_with_empty_list_skipping_off_never_creates_its_own_destination() {
    let Some(gpu) = upload_test_gpu() else { return };
    let card = Card::with(&gpu.device, Options {
        turn_smooth: true, deep: None, new_budget: Some(Duration::from_millis(4)), in_world_override: Some(true),
        skip_empty: false, queue: false, ..Options::new()
    }).unwrap();
    let textures = pairs(&card, 2);
    card.send(Job { handle: 3, into: textures[1].clone(), uploads: Vec::new(), kept: None, since: Instant::now() });
    let (mut worker, mut order) = (Worker::default(), Vec::new());
    worker.pace.turn(0, Instant::now());
    worker.pace.record_new(Duration::ZERO, UPLOADS_A_FRAME);
    drain_frame(&mut worker, &card, &mut order);
    assert!(order.is_empty() && textures[1].allocated().is_none());
    let _hurry = card.hurry(3);
    drain_frame(&mut worker, &card, &mut order);
    assert_eq!(order, [(2, false), (2, true), (3, false)]);
    assert_eq!(card.counts.made.load(Relaxed), 2);
    check_image(&card, &textures[1]);
    lock(&card.pending).jobs.clear();
}

#[test]
fn a_frame_start_during_selection_requeues_the_entire_unrecorded_prefix() {
    let Some(gpu) = upload_test_gpu() else { return };
    let card = card_for(&gpu, true, Duration::from_secs(60));
    let textures = pairs(&card, 3);
    let mut worker = Worker::default();
    let list = card.next(&mut worker.pace);
    assert_eq!(list.len(), 6);
    card.begins();
    worker.upload(&card, list, &mut |_| panic!("unrecorded upload published"));
    assert_eq!(card.counts.made.load(Relaxed), 0);
    assert_eq!(worker.pace.spent, 0);
    let mut order = Vec::new();
    drain_frame(&mut worker, &card, &mut order);
    assert_eq!(order, [(1, false), (1, true), (2, false), (2, true), (3, false), (3, true)]);
    check_image(&card, &textures[2]);
}

#[test]
fn deadline_stops_inside_a_list_and_refunds_only_the_unrecorded_mips() {
    let Some(gpu) = upload_test_gpu() else { return };
    // One WARP creation takes longer than a nanosecond, even for a tiny texture.
    let card = card_for(&gpu, true, Duration::from_nanos(1));
    let textures = pairs(&card, 3);
    let (mut worker, mut order) = (Worker::default(), Vec::new());
    for n in 0..6 {
        card.begins();
        drain_frame(&mut worker, &card, &mut order);
        assert_eq!(order.len(), n + 1);
        assert_eq!(order[n], (1 + n as u64 / 2, n % 2 == 1));
        assert_eq!(worker.pace.new_made, 1);
        assert_eq!(worker.pace.spent, if n % 2 == 0 { 0 } else { 64 * 64 * 4 });
        assert_eq!(lock(&card.pending).jobs.len(), 5 - n);
        assert_eq!(card.counts.made.load(Relaxed), n as u64 + 1);
    }
    assert!(worker.idle(&card));
    for t in textures {
        check_image(&card, &t);
    }
}

#[test]
fn a_waiter_behind_a_burst_brings_its_producer_and_cached_mip_immediately() {
    let Some(gpu) = upload_test_gpu() else { return };
    // The late waiter follows LarpSandwich Native's burst test (MochaMishu, GPL-3.0-or-later).
    for spent in [false, true] {
        let card = card_for(&gpu, true, Duration::from_millis(4));
        let textures = pairs(&card, 512);
        let hit = |handle, n: usize| Job {
            handle, into: textures[n - 1].clone(), uploads: Vec::new(), kept: None, since: Instant::now(),
        };
        card.send(hit(513, 512));
        card.send(hit(514, 511));
        let mut worker = Worker::default();
        worker.pace.turn(0, Instant::now());
        if spent {
            worker.pace.spent = FINER_A_FRAME;
            worker.pace.record_new(Duration::from_millis(4), UPLOADS_A_FRAME);
        }
        let start = Instant::now();
        let hurry = card.hurry(513);
        assert!(card.ahead(&mut worker.pace).is_empty());
        let urgent = card.next(&mut worker.pace);
        assert_eq!(urgent.iter().map(|j| j.handle).collect::<Vec<_>>(), [512, 512, 513]);
        let mut order = Vec::new();
        let mut publish = |d| {
            let Done::Filled(j) = d else { panic!("unexpected upload result") };
            order.push(j.handle);
        };
        worker.upload(&card, urgent, &mut publish);
        worker.land(&card, u64::MAX, &mut publish);
        drop(hurry);
        println!("spent={spent}, waiter through fence {:?}, creations {}", start.elapsed(), card.counts.made.load(Relaxed));
        assert_eq!(order, [512, 512, 513]);
        assert_eq!(card.counts.made.load(Relaxed), 2);
        assert_eq!(lock(&card.pending).jobs.len(), 1023);
        check_image(&card, &textures[511]);
        if spent {
            assert!(card.next(&mut worker.pace).is_empty(), "unfilled cache hit escaped");
            card.send(hit(515, 512));
            assert_eq!(card.next(&mut worker.pace).iter().map(|j| j.handle).collect::<Vec<_>>(), [515]);
        }
        lock(&card.pending).jobs.clear();
    }
}
