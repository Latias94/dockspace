//! Saved input shapes for windows with active X11 hit-test passthrough.

use std::collections::{HashMap, hash_map::Entry};

pub(crate) struct InputShapes<R> {
    // A missing entry means we never enabled passthrough. A saved None means the input shape
    // was server-default. A saved empty vector means the original input shape was explicitly empty.
    saved: HashMap<u32, Option<Vec<R>>>,
}

impl<R> Default for InputShapes<R> {
    fn default() -> Self {
        Self {
            saved: HashMap::new(),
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
    ) -> Result<(), E> {
        match (enabled, self.saved.entry(window)) {
            (true, Entry::Vacant(entry)) => {
                let snapshot = capture()?;
                apply(Some(&[]))?;
                entry.insert(snapshot);
            }
            (true, Entry::Occupied(_)) => apply(Some(&[]))?,
            (false, Entry::Occupied(entry)) => {
                apply(entry.get().as_deref())?;
                entry.remove();
            }
            (false, Entry::Vacant(_)) => {}
        }
        Ok(())
    }

    pub(crate) fn forget(&mut self, window: u32) {
        self.saved.remove(&window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                )
                .unwrap();
        }
        assert!(shapes.saved.is_empty());
    }

    #[test]
    fn capture_and_enable_failures_leave_the_original_shape_untracked() {
        let mut shapes = InputShapes::default();
        assert_eq!(
            shapes.set_passthrough(1, true, || Err("capture"), |_| panic!("unexpected apply")),
            Err("capture")
        );
        assert_eq!(
            shapes.set_passthrough(1, true, || Ok(Some(vec![4])), |_| Err("enable")),
            Err("enable")
        );
        assert!(shapes.saved.is_empty());
        shapes
            .set_passthrough(
                1,
                false,
                || panic!("unexpected capture"),
                |_| -> Result<(), ()> { panic!("unexpected restore") },
            )
            .unwrap();
    }

    #[test]
    fn failed_restore_keeps_the_snapshot_for_a_retry() {
        let mut shapes = InputShapes::default();
        shapes
            .set_passthrough(1, true, || Ok::<_, ()>(Some(vec![4])), |_| Ok(()))
            .unwrap();
        assert_eq!(
            shapes.set_passthrough(
                1,
                false,
                || panic!("unexpected capture"),
                |_| Err("restore")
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
            )
            .unwrap();
        assert!(shapes.saved.is_empty());
    }

    #[test]
    fn reusing_a_destroyed_window_id_captures_its_new_shape() {
        let mut shapes = InputShapes::default();
        shapes
            .set_passthrough(1, true, || Ok::<_, ()>(None), |_| Ok(()))
            .unwrap();
        shapes.forget(1);
        shapes
            .set_passthrough(1, true, || Ok::<_, ()>(Some(vec![4])), |_| Ok(()))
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
            )
            .unwrap();
    }
}
