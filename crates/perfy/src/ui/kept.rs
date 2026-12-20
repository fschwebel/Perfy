//! Values kept from one pass of the window to the next (P-F06 and P-F21 of the 0.2.4 audit), and what tells that
//! they must be computed again.
//!
//! The risk of a kept value is bug class BC-2976: a kept value shown after its input changed. Two rules guard
//! against it:
//!
//! - a kept value has a key that names every input it is computed from ([`Kept::get`]), and the inputs held by the
//!   model carry a revision that changes with every change, whoever makes it ([`Tracked`]);
//! - in debug builds, so in every test, a kept value is compared with a fresh one each time it is used: a key that
//!   misses an input fails the test that changes that input, instead of showing the value of before.
//!
//! A test that counts the builds of a value leaves out those of that comparison, which release builds do not make
//! (`comparing`, in test builds).

use std::cell::RefCell;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(test)]
thread_local! {
    /// The debug builds' comparisons running on this thread, one inside another when a value is made from another
    /// kept value ([`comparing`]).
    static COMPARING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Whether this thread is computing the fresh value that debug builds compare with a kept one ([`Kept::get`]): a
/// build that release builds do not make, which a test that counts the builds of a value leaves out (test seam, item
/// 515).
#[cfg(test)]
pub fn comparing() -> bool {
    COMPARING.with(|depth| depth.get() > 0)
}

/// What marks the thread as [`comparing`] from its creation to its drop, a panic of the comparison included.
#[cfg(all(test, debug_assertions))]
struct Comparing;

#[cfg(all(test, debug_assertions))]
impl Comparing {
    fn enter() -> Comparing {
        COMPARING.with(|depth| depth.set(depth.get().saturating_add(1)));
        Comparing
    }
}

#[cfg(all(test, debug_assertions))]
impl Drop for Comparing {
    fn drop(&mut self) {
        COMPARING.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// `make()`, run for the debug builds' comparison of a kept value with a fresh one ([`Kept::get`]); tests see it as
/// `comparing`.
#[cfg(debug_assertions)]
fn fresh<V>(make: impl FnOnce() -> V) -> V {
    #[cfg(test)]
    let _comparing = Comparing::enter();
    make()
}

/// The next revision of any [`Tracked`] value of the process: no two changes share one, in one value or in two.
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

fn next_revision() -> u64 {
    NEXT_REVISION.fetch_add(1, Ordering::Relaxed)
}

/// A part of the model with its revision: a number that is different after every change of the part. Reading
/// goes through `Deref` and leaves the revision; every mutable access goes through `DerefMut` and takes a new
/// one, so that no change is missed, whether the model's own code or a test made it. A change that leaves the value
/// as it was still takes a new revision: code that often writes an equal value compares first.
///
/// Two parts with the same revision hold the same value (a clone keeps the revision of its original); the converse
/// does not hold.
#[derive(Debug, Clone)]
pub struct Tracked<T> {
    value: T,
    revision: u64,
}

impl<T> Tracked<T> {
    pub fn new(value: T) -> Tracked<T> {
        Tracked {
            value,
            revision: next_revision(),
        }
    }

    /// The revision of the value as it is now.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

impl<T: Default> Default for Tracked<T> {
    fn default() -> Self {
        Tracked::new(T::default())
    }
}

impl<T> Deref for Tracked<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Tracked<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.revision = next_revision();
        &mut self.value
    }
}

impl<'a, T> IntoIterator for &'a Tracked<T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.value.into_iter()
    }
}

/// One value kept with the key it was computed for.
#[derive(Debug)]
pub struct Kept<K, V> {
    slot: RefCell<Option<(K, V)>>,
}

impl<K, V> Default for Kept<K, V> {
    fn default() -> Self {
        Kept {
            slot: RefCell::new(None),
        }
    }
}

impl<K: Clone, V: Clone> Clone for Kept<K, V> {
    fn clone(&self) -> Self {
        Kept {
            slot: RefCell::new(self.slot.try_borrow().ok().and_then(|slot| slot.clone())),
        }
    }
}

#[cfg(test)]
impl<K, V: Clone> Kept<K, V> {
    /// The value kept now, whatever its key; `None` before the first [`Kept::get`].
    pub fn kept(&self) -> Option<V> {
        self.slot
            .try_borrow()
            .ok()
            .and_then(|slot| slot.as_ref().map(|(_, v)| v.clone()))
    }
}

impl<K: PartialEq, V: Clone + PartialEq> Kept<K, V> {
    /// The value for `key`: the kept one while the key is the one it was computed for, else `make()`, which is
    /// kept from then on. `key` must name every input `make` reads (BC-2976). `make` runs while nothing is
    /// borrowed, so it may use other kept values, and this one.
    ///
    /// Debug builds compute the value again at each use and compare: a value must equal itself, so one that can
    /// hold a NaN compares it by its bits.
    pub fn get(&self, key: K, make: impl FnOnce() -> V) -> V {
        let kept = self
            .slot
            .try_borrow()
            .ok()
            .and_then(|slot| match slot.as_ref() {
                Some((k, v)) if *k == key => Some(v.clone()),
                _ => None,
            });
        if let Some(kept) = kept {
            #[cfg(debug_assertions)]
            assert!(
                kept == fresh(make),
                "BC-2976: a kept {} differs from a fresh one, so its key misses an input",
                std::any::type_name::<V>()
            );
            return kept;
        }
        let value = make();
        if let Ok(mut slot) = self.slot.try_borrow_mut() {
            *slot = Some((key, value.clone()));
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tracked_value_takes_a_new_revision_at_every_change_and_none_at_a_read() {
        let mut part = Tracked::new(vec![1, 2]);
        let first = part.revision();
        assert_eq!(part.len(), 2);
        assert_eq!(part.iter().sum::<i32>(), 3);
        assert_eq!(part.revision(), first, "reads leave the revision");
        part.push(3);
        let second = part.revision();
        assert_ne!(second, first, "a change takes a new one");
        *part = vec![9];
        assert_ne!(part.revision(), second, "so does a replacement");
        assert_eq!(*part, [9]);
    }

    #[test]
    fn a_clone_keeps_the_revision_until_it_changes_and_two_parts_never_share_one() {
        let part = Tracked::new(1);
        let mut copy = part.clone();
        assert_eq!(copy.revision(), part.revision());
        *copy += 1;
        assert_ne!(copy.revision(), part.revision());
        assert_ne!(
            Tracked::new(1).revision(),
            Tracked::new(1).revision(),
            "equal values made apart"
        );
        assert_ne!(
            Tracked::<u8>::default().revision(),
            Tracked::<u8>::default().revision()
        );
    }

    #[test]
    fn a_kept_value_is_computed_once_per_key() {
        let kept = Kept::<u32, String>::default();
        let made = std::cell::Cell::new(0);
        let make = |text: &str| {
            let text = text.to_owned();
            let made = &made;
            move || {
                made.set(made.get() + 1);
                text
            }
        };
        assert_eq!(kept.get(1, make("one")), "one");
        let after_first = made.get();
        assert_eq!(kept.get(1, make("one")), "one");
        // Debug builds compute the value again to compare it; release builds do not.
        let again = if cfg!(debug_assertions) { 1 } else { 0 };
        assert_eq!(made.get(), after_first + again);
        assert_eq!(kept.get(2, make("two")), "two", "another key");
        assert_eq!(kept.get(1, make("one")), "one", "the first key again");
    }

    /// BC-2976: a key that misses an input is found by the first use that would show the old value.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "BC-2976")]
    fn a_key_that_misses_an_input_fails_in_debug_builds() {
        let kept = Kept::<u32, u32>::default();
        let input = std::cell::Cell::new(10);
        // The key is constant although the value follows `input`.
        assert_eq!(kept.get(0, || input.get()), 10);
        input.set(11);
        kept.get(0, || input.get());
    }

    /// Test seam (item 515): the fresh value made for the debug builds' comparison is told from a build, also while a
    /// value made from another kept value is compared, and no longer after a comparison that panicked.
    #[test]
    #[cfg(debug_assertions)]
    fn the_debug_comparison_is_told_from_a_build() {
        let inner = Kept::<u32, u32>::default();
        let outer = Kept::<u32, u32>::default();
        let seen = RefCell::new(Vec::new());
        let make = || {
            let value = inner.get(1, || 5) + 1;
            seen.borrow_mut().push(comparing());
            value
        };
        assert_eq!(outer.get(1, make), 6, "a build");
        assert_eq!(outer.get(1, make), 6, "a use, compared");
        assert_eq!(*seen.borrow(), [false, true]);
        assert!(!comparing(), "after the comparison");
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            inner.get(1, || -> u32 { panic!("a comparison that panics") })
        }));
        assert!(panicked.is_err());
        assert!(!comparing(), "after a comparison that panicked");
    }

    #[test]
    fn a_kept_value_may_be_used_while_it_is_made() {
        let kept = Kept::<u32, u32>::default();
        let value = kept.get(1, || kept.get(2, || 5) + 1);
        assert_eq!(value, 6);
        assert_eq!(kept.get(1, || 6), 6);
    }
}
