//! Deterministic model tests. The synthetic key allows address recycling
//! independently of Rust's choice of allocator. No raw object is dereferenced.
use super::*;
use std::collections::HashSet;

/// Use a typed pin as the owner so tests can choose the public key explicitly.
type Pin = Rc<Handle<IGpuBufferAbi>>;

/// Reserve exactly one generation without committing a slot.
fn pending<T>(table: &mut Table<IGpuBufferAbi, T>, address: usize) -> Pending<IGpuBufferAbi, Pin> {
    let h = table.unarmed(true).unwrap();
    table.candidate(h.clone(), h, address).unwrap()
}

/// Install a test value with the same publication path as a COM shell.
fn issue<T>(table: &mut Table<IGpuBufferAbi, T>, address: usize, value: T) -> Pin {
    let p = pending(table, address);
    table.commit(p, value)
}

/// Check the free list, queued generations and address map in both directions.
fn check(table: &Table<IGpuBufferAbi, usize>) {
    let mut vacant = HashSet::new();
    let mut free = table.free;
    while let Some(index) = free {
        assert!(vacant.insert(index));
        let Slot::Vacant { next } = table.slots[index as usize] else {
            panic!("occupied free slot")
        };
        free = next;
    }
    let queue = table.releases.0.borrow();
    assert!(queue.capacity() >= table.slots.len());
    let queued: HashSet<_> = queue.iter().copied().collect();
    assert_eq!(queued.len(), queue.len());
    assert_eq!(vacant.len() + table.occupied(), table.slots.len());
    for (i, row) in table.slots.iter().enumerate() {
        let i = i as u32;
        match row {
            Slot::Vacant { .. } => {
                assert!(vacant.contains(&i));
                assert!(!queued.contains(&i));
            }
            Slot::Occupied { object, owner, value } => {
                assert_eq!(queued.contains(&i), owner.strong_count() == 0);
                if !queued.contains(&i) {
                    assert_eq!(table.by_object.get(&object.unwrap()), Some(&i));
                    assert_eq!(table.lookup(object.unwrap().get()), Ok(i));
                    assert_eq!(table.resolve(owner), Ok(value));
                }
            }
        }
    }
    for (key, &i) in &table.by_object {
        assert!(matches!(table.slots[i as usize], Slot::Occupied { object: Some(k), .. } if k == *key));
    }
}

#[test]
fn address_and_slot_reuse_cannot_revive_observers_or_unlink_a_successor() {
    let mut a = Table::default();
    let mut b = Table::default();
    let first = issue(&mut a, 9, 1);
    let foreign = issue(&mut b, 9, 2);
    let old = Rc::downgrade(&first);
    assert_eq!(a.lookup(9), Ok(0));
    assert_eq!(b.lookup(9), Ok(0));
    assert_eq!(a.resolve(&Rc::downgrade(&foreign)), Err(NC_E_DROPPED));
    assert_eq!(b.resolve_mut(&old), Err(NC_E_DROPPED));
    drop(first);
    assert_eq!(a.lookup(9), Err(RENDER_E_OWNER));
    let second = issue(&mut a, 9, 3);
    assert_eq!(a.lookup(9), Ok(1));
    check(&a);
    a.drain();
    assert_eq!(a.lookup(9), Ok(1));
    let third = issue(&mut a, 8, 4);
    assert_eq!(a.lookup(8), Ok(0));
    // The most recent publication reused a hole. Older live owners must
    // still resolve through the map even after the hint becomes vacant.
    assert_eq!(a.lookup(9), Ok(1));
    assert_eq!(a.resolve(&old), Err(NC_E_DROPPED));
    let stale = Rc::downgrade(&second);
    drop(second);
    a.drain();
    let last = issue(&mut a, 9, 5);
    assert_eq!(a.lookup(9), Ok(1));
    assert_eq!(a.resolve(&stale), Err(NC_E_DROPPED));
    assert_eq!(a.resolve(&Rc::downgrade(&last)), Ok(&5));
    assert_eq!(a.resolve(&Rc::downgrade(&third)), Ok(&4));
    check(&a);
    drop(last);
    a.drain();
    assert_eq!(a.lookup(9), Err(RENDER_E_OWNER));
    assert_eq!(a.lookup(8), Ok(0));
    check(&a);
}

#[test]
fn callbacks_can_free_a_slot_between_preparation_and_publication() {
    let mut table = Table::default();
    let old = issue(&mut table, 7, 1);
    let candidate = pending(&mut table, 8);
    let observer = candidate.observer();
    assert!(table.resolve(&observer).is_err());
    drop(old);
    assert!(table.has_releases());
    table.drain();
    let live = table.commit(candidate, 2);
    assert_eq!(table.lookup(8), Ok(0));
    assert_eq!(table.resolve(&observer), Ok(&2));
    let cancelled = pending(&mut table, 10);
    drop(live);
    drop(cancelled);
    assert_eq!(table.releases.0.borrow().len(), 1);
    check(&table);
    table.drain();
    check(&table);
    assert!(table.by_object.is_empty());
}

#[test]
fn failed_reservations_and_unpublished_shells_never_enqueue() {
    for point in [Reservation::Address, Reservation::Slot, Reservation::Queue] {
        let mut table = Table::<IGpuBufferAbi, usize> { fail: Some(point), ..Default::default() };
        assert_eq!(table.prepare(|_| unreachable!()).err(), Some(NC_E_OUT_OF_MEMORY));
        assert_eq!(table.prepare(|_| Err(NC_E_OUT_OF_MEMORY)).err(), Some(NC_E_OUT_OF_MEMORY));
        assert!(!table.has_releases());
        assert!(table.slots.is_empty() && table.by_object.is_empty());
        drop(issue(&mut table, 1, 1));
        check(&table);
        table.drain();
        assert_eq!(table.free, Some(0));
    }
}

#[test]
fn partial_and_full_bursts_reuse_the_reserved_fifo_in_release_order() {
    let mut table = Table::default();
    let mut owners = Vec::new();
    for key in 1..=1024 {
        owners.push(Some(issue(&mut table, key, key)));
    }
    // Release oldest and newest first, then a full permutation. Grow the
    // table once more while there are already hundreds of queued messages.
    let mut order = vec![0, 1023];
    order.extend((0..1024).map(|i| i * 719 % 1024).filter(|&i| i != 0 && i != 1023));
    for &i in &order[..400] {
        drop(owners[i].take());
    }
    let extra = issue(&mut table, 1025, 1025);
    let capacity = table.releases.0.borrow().capacity();
    for &i in &order[400..] {
        drop(owners[i].take());
    }
    drop(extra);
    assert_eq!(table.releases.0.borrow().capacity(), capacity);
    check(&table);
    let mut visits = Vec::new();
    table.drain_with(|&i| visits.push(i - 1));
    order.push(1024);
    assert_eq!(visits, order);
    table.drain_with(|_| panic!("duplicate removal"));
    check(&table);
    for key in 1..=1025 {
        drop(issue(&mut table, key, key));
    }
    assert_eq!(table.slots.len(), 1025);
    assert_eq!(table.releases.0.borrow().capacity(), capacity);
    table.drain();
    check(&table);
}

#[test]
fn destruction_can_enqueue_during_a_drain_and_after_disconnection() {
    for reverse in [false, true] {
        let mut table = Table::default();
        let mut other = Table::default();
        let a = issue(&mut table, 1, (1, None));
        let b = issue(&mut table, 2, (2, None));
        let c = issue(&mut other, 3, ());
        let (first, last) = if reverse { (b, a) } else { (a, b) };
        // Dropping a detached value releases the other owner. The hook
        // also sends to a table whose earlier pass already completed.
        table.resolve_mut(&Rc::downgrade(&first)).unwrap().1 = Some(last);
        let mut cross = Some(c);
        other.drain();
        drop(first);
        let mut seen = Vec::new();
        table.drain_with(|(id, _)| {
            drop(cross.take());
            seen.push(*id);
        });
        assert_eq!(seen, if reverse { [2, 1] } else { [1, 2] });
        assert_eq!(table.occupied(), 0);
        assert!(other.has_releases());
        other.drain();
        assert_eq!(other.occupied(), 0);
    }
    let mut table = Table::default();
    let live = issue(&mut table, 1, ());
    drop(issue(&mut table, 2, ()));
    let receiver = Rc::downgrade(&table.releases);
    drop(table);
    assert!(receiver.upgrade().is_none());
    drop(live);
}

/// Unwind builds also inspect the surviving row. In abort builds libtest
/// checks the invariant failure in a subprocess.
#[test]
#[cfg_attr(panic = "abort", should_panic(expected = "unexpected slot release"))]
fn invalid_release_is_detected_before_a_live_row_can_be_removed() {
    let mut table = Table::default();
    let owner = issue(&mut table, 1, 42);
    table.releases.send(0);
    if cfg!(panic = "abort") {
        table.drain();
    } else {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| table.drain()));
        assert!(result.is_err());
        assert_eq!(table.resolve(&Rc::downgrade(&owner)), Ok(&42));
        check(&table);
    }
}

/// Private pins and public registrations prepare independently. Cancellation
/// leaves capacity for retry and never arms an extra release.
#[test]
fn independent_reservations_allow_retry_without_growing_on_commit_or_release() {
    let mut public = Table::<IGpuBufferAbi, usize>::default();
    let mut storage = Table::<ImageStorage, usize>::default();
    let cancelled = pending(&mut public, 17);
    let expired = cancelled.observer();
    let pin = storage.prepare_storage().unwrap();
    drop(cancelled);
    assert_eq!(expired.strong_count(), 0);
    assert!(!public.has_releases());
    let candidate = pending(&mut public, 17);
    let saved = candidate.observer();
    let reserved = (public.slots.capacity(), public.by_object.capacity(), public.releases.0.borrow().capacity());
    let retained = storage.commit(pin, 31);
    let handle = public.commit(candidate, 29);
    assert_eq!(storage.storage(&retained), Ok(&31));
    assert_eq!(public.resolve(&saved), Ok(&29));
    assert_eq!(public.resolve(&expired), Err(NC_E_DROPPED));
    assert_eq!(Rc::weak_count(&handle), 2); // One observer and the transferred witness.
    drop((handle, retained));
    assert_eq!(
        (public.slots.capacity(), public.by_object.capacity(), public.releases.0.borrow().capacity()),
        reserved
    );
    assert!(public.has_releases() && storage.has_releases());
    public.drain();
    storage.drain();
    assert_eq!((public.occupied(), storage.occupied()), (0, 0));
}

/// Even in optimized builds the overlap check precedes allocation and shell construction.
#[test]
#[should_panic(expected = "overlapping publications")]
fn a_second_candidate_cannot_spend_reserved_capacity() {
    let mut table = Table::<_, ()>::default();
    let _first = pending(&mut table, 1);
    table.fail_next_reservation();
    let _second = table.prepare(|_| unreachable!());
}

/// Private storage uses the same exclusive reservation protocol.
#[test]
#[should_panic(expected = "overlapping publications")]
fn overlapping_private_pins_cannot_take_the_same_slot() {
    let mut table = Table::<ImageStorage, ()>::default();
    let _first = table.prepare_storage().unwrap();
    let _second = table.prepare_storage().unwrap();
}
