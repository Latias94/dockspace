//! Saved input shapes for windows with active X11 hit-test passthrough.

use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

struct ConnectionState<C, R> {
    cached: Option<C>,
    shapes: InputShapes<R>,
}

/// Serializes transport access and invalidates shape snapshots before any reconnect.
pub(crate) struct ConnectionCache<C, R> {
    connection: Mutex<ConnectionState<C, R>>,
    connection_generation: AtomicU64,
}

impl<C, R> ConnectionCache<C, R> {
    pub(crate) const fn new() -> Self {
        Self {
            connection: Mutex::new(ConnectionState {
                cached: None,
                shapes: InputShapes {
                    saved: BTreeMap::new(),
                },
            }),
            connection_generation: AtomicU64::new(1),
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        // A delta may otherwise skip every native call after a panic.
        if self.connection.is_poisoned() {
            drop(self.lock());
        }
        self.connection_generation.load(Ordering::Acquire)
    }

    fn reset(&self, state: &mut ConnectionState<C, R>) {
        self.connection_generation.fetch_add(1, Ordering::Release);
        for shape in state.shapes.saved.values_mut() {
            *shape = SavedShape::Stale;
        }
        state.cached = None;
    }

    fn lock(&self) -> MutexGuard<'_, ConnectionState<C, R>> {
        self.connection.lock().unwrap_or_else(|poison| {
            let mut state = poison.into_inner();
            self.reset(&mut state);
            self.connection.clear_poison();
            state
        })
    }

    pub(crate) fn with_connection<T, E>(
        &self,
        connect: impl FnOnce() -> Option<C>,
        operation: impl FnOnce(&mut C, &mut InputShapes<R>) -> Result<T, E>,
        transport_error: impl FnOnce(&E) -> bool,
    ) -> Option<T> {
        let mut state = self.lock();
        let ConnectionState { cached, shapes } = &mut *state;
        if cached.is_none() {
            *cached = Some(connect()?);
            self.connection_generation.fetch_add(1, Ordering::Release);
        }
        let result = operation(cached.as_mut()?, shapes);
        // Never replay an operation against a potentially reused XID.
        if result.as_ref().is_err_and(transport_error) {
            self.reset(&mut state);
        }
        result.ok()
    }
}

enum SavedShape<R> {
    Original(Option<Vec<R>>),
    // Retain only the identity. A missing entry would falsely acknowledge teardown.
    Stale,
}

pub(crate) struct InputShapes<R> {
    // A missing entry means we never enabled passthrough. A saved None means the input shape
    // was server-default. A saved empty vector means the original input shape was explicitly empty.
    saved: BTreeMap<u32, SavedShape<R>>,
}

impl<R> Default for InputShapes<R> {
    fn default() -> Self {
        Self {
            saved: BTreeMap::new(),
        }
    }
}

impl<R> InputShapes<R> {
    pub(crate) fn set_passthrough<E>(
        &mut self,
        window: u32,
        enabled: bool,
        capture: impl FnOnce() -> Result<Option<Vec<R>>, E>,
        apply: impl FnOnce(Option<&[R]>) -> Result<(), E>,
        transport_error: impl FnOnce(&E) -> bool,
    ) -> Result<bool, E> {
        match (enabled, self.saved.entry(window)) {
            (true, Entry::Vacant(entry)) => {
                let snapshot = capture()?;
                entry.insert(SavedShape::Original(snapshot));
                // Track the window even if the native call panics after changing its shape.
                if let Err(error) = apply(Some(&[])) {
                    // On a lost reply the server may already have installed the override.
                    if transport_error(&error) {
                        self.saved.insert(window, SavedShape::Stale);
                    } else {
                        self.saved.remove(&window);
                    }
                    return Err(error);
                }
            }
            (true, Entry::Occupied(mut entry)) => {
                if matches!(entry.get(), SavedShape::Stale) {
                    // Renew DestroyNotify tracking. An empty shape may be our old override.
                    let current = capture()?;
                    if !current.as_ref().is_some_and(Vec::is_empty) {
                        entry.insert(SavedShape::Original(current));
                    }
                }
                apply(Some(&[]))?;
            }
            (false, Entry::Occupied(entry)) => {
                let SavedShape::Original(snapshot) = entry.get() else {
                    return Ok(false);
                };
                apply(snapshot.as_deref())?;
                entry.remove();
            }
            (false, Entry::Vacant(_)) => {}
        }
        Ok(true)
    }

    pub(crate) fn forget(&mut self, window: u32) {
        self.saved.remove(&window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poison_invalidates_active_shapes_and_reconnects() {
        let cache = ConnectionCache::<u32, u8>::new();
        assert_eq!(cache.generation(), 1);
        let enabled = cache.with_connection(
            || Some(1),
            |_, shapes| {
                shapes.set_passthrough(42, true, || Ok::<_, ()>(None), |_| Ok(()), |()| false)
            },
            |()| false,
        );
        assert_eq!(enabled, Some(true));
        let active = cache.generation();
        assert_eq!(active, 2);
        assert!(
            std::panic::catch_unwind(|| {
                cache.with_connection(
                    || None,
                    |_, _| -> Result<(), ()> { panic!("poison") },
                    |()| false,
                );
            })
            .is_err()
        );
        assert!(cache.connection.is_poisoned());
        assert_eq!(cache.generation(), active + 1);
        assert!(!cache.connection.is_poisoned());
        let restored = cache.with_connection(
            || Some(2),
            |conn, shapes| {
                assert_eq!(*conn, 2);
                let disable = |shapes: &mut InputShapes<u8>| {
                    shapes.set_passthrough::<()>(42, false, || panic!(), |_| panic!(), |()| false)
                };
                assert!(!disable(shapes)?);
                assert!(shapes.set_passthrough(
                    42,
                    true,
                    || Ok(Some(vec![])),
                    |_| Ok(()),
                    |()| false
                )?);
                disable(shapes)
            },
            |()| false,
        );
        assert_eq!(restored, Some(false));
        assert_eq!(cache.generation(), active + 2);
    }

    #[test]
    fn transport_failure_resets_once_without_replaying_the_request() {
        let cache = ConnectionCache::<u32, u8>::new();
        for (transport, generation) in [(false, 2), (true, 3)] {
            assert_eq!(
                cache.with_connection(|| Some(1), |_, _| Err::<(), _>(transport), |err| *err),
                None
            );
            assert_eq!(cache.generation(), generation);
        }
        assert_eq!(
            cache.with_connection(|| None, |_, _| Ok::<_, ()>(()), |()| false),
            None
        );
        assert_eq!(cache.generation(), 3);
        assert_eq!(
            cache.with_connection(|| Some(2), |c, _| Ok::<_, ()>(*c), |()| false),
            Some(2)
        );
        assert_eq!(cache.generation(), 4);
    }

    #[test]
    fn repeated_enable_preserves_the_original_shape_and_disable_is_idempotent() {
        let mut shapes = InputShapes::default();
        let original = [(0, 0, 40, 20), (60, 0, 40, 20)];
        let mut applied = Vec::new();
        for (enabled, snapshot) in [
            (true, &original[..]),
            (true, &[]),
            (false, &[]),
            (false, &[]),
        ] {
            shapes
                .set_passthrough(
                    10,
                    enabled,
                    || Ok::<_, ()>(Some(snapshot.to_vec())),
                    |shape| {
                        applied.push(shape.map(<[_]>::to_vec));
                        Ok(())
                    },
                    |()| false,
                )
                .unwrap();
        }
        assert_eq!(
            applied,
            [Some(vec![]), Some(vec![]), Some(original.to_vec())]
        );
        assert!(shapes.saved.is_empty());
    }

    #[test]
    fn restore_distinguishes_default_full_and_explicitly_empty_shapes_per_window() {
        let mut shapes = InputShapes::default();
        let full = (0, 0, 100, 100);
        for (id, shape) in [(1, None), (2, Some(vec![full])), (3, Some(vec![]))] {
            shapes
                .set_passthrough(
                    id,
                    true,
                    || Ok::<_, ()>(shape),
                    |value| {
                        assert_eq!(value, Some(&[][..]));
                        Ok(())
                    },
                    |()| false,
                )
                .unwrap();
        }
        for (id, expected) in [(3, Some(&[][..])), (1, None), (2, Some(&[full][..]))] {
            shapes
                .set_passthrough(
                    id,
                    false,
                    || panic!("unexpected capture"),
                    |value| {
                        assert_eq!(value, expected);
                        Ok::<_, ()>(())
                    },
                    |()| false,
                )
                .unwrap();
        }
        assert!(shapes.saved.is_empty());
    }

    #[test]
    fn capture_and_enable_failures_leave_the_original_shape_untracked() {
        let mut shapes = InputShapes::default();
        assert_eq!(
            shapes.set_passthrough(
                1,
                true,
                || Err("capture"),
                |_| panic!("unexpected apply"),
                |_| false
            ),
            Err("capture")
        );
        assert_eq!(
            shapes.set_passthrough(1, true, || Ok(Some(vec![4])), |_| Err("enable"), |_| false),
            Err("enable")
        );
        assert!(shapes.saved.is_empty());
        shapes
            .set_passthrough(
                1,
                false,
                || panic!("unexpected capture"),
                |_| -> Result<(), ()> { panic!("unexpected restore") },
                |()| false,
            )
            .unwrap();
    }

    #[test]
    fn lost_first_enable_reply_cannot_be_mistaken_for_an_untouched_window() {
        let cache = ConnectionCache::<(), u8>::new();
        let enabled = cache.with_connection(
            || Some(()),
            |(), shapes| {
                shapes.set_passthrough(42, true, || Ok(None), |_| Err("lost reply"), |_| true)
            },
            |_| true,
        );
        assert_eq!(enabled, None);
        let restored = cache.with_connection(
            || Some(()),
            |(), shapes| {
                shapes.set_passthrough::<()>(42, false, || panic!(), |_| panic!(), |()| false)
            },
            |()| false,
        );
        assert_eq!(restored, Some(false));
    }

    #[test]
    fn failed_restore_keeps_the_snapshot_for_a_retry() {
        let mut shapes = InputShapes::default();
        shapes
            .set_passthrough(
                1,
                true,
                || Ok::<_, ()>(Some(vec![4])),
                |_| Ok(()),
                |()| false,
            )
            .unwrap();
        assert_eq!(
            shapes.set_passthrough(
                1,
                false,
                || panic!("unexpected capture"),
                |_| Err("restore"),
                |_| false
            ),
            Err("restore")
        );
        shapes
            .set_passthrough(
                1,
                false,
                || panic!("unexpected capture"),
                |shape| {
                    assert_eq!(shape, Some(&[4][..]));
                    Ok::<_, ()>(())
                },
                |()| false,
            )
            .unwrap();
        assert!(shapes.saved.is_empty());
    }

    #[test]
    fn reusing_a_destroyed_window_id_captures_its_new_shape() {
        let mut shapes = InputShapes::default();
        shapes
            .set_passthrough(1, true, || Ok::<_, ()>(None), |_| Ok(()), |()| false)
            .unwrap();
        shapes.forget(1);
        shapes
            .set_passthrough(
                1,
                true,
                || Ok::<_, ()>(Some(vec![4])),
                |_| Ok(()),
                |()| false,
            )
            .unwrap();
        shapes
            .set_passthrough(
                1,
                false,
                || panic!("unexpected capture"),
                |shape| {
                    assert_eq!(shape, Some(&[4][..]));
                    Ok::<_, ()>(())
                },
                |()| false,
            )
            .unwrap();
    }
}
