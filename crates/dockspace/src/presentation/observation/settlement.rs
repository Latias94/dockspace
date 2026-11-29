//! Final-presentation observations, terminal watermarks, and stream quiescence.

use std::collections::BTreeSet;

use crate::input::intent::{Authority, AuthorityUnavailableReason};
use crate::platform::viewport::ViewportBinding;

use super::{
    HostFrameKey, HostPresentationEndpoint, HostPresentationObservationRejection,
    HostPresentationOutputPayload, HostPresentationStreamId, PresentationHostLease,
    PresentationLedger, PresentationLedgerError, PresentationPromotionCandidate,
    PresentationStreamLifecycle, PresentationStreamRetirementCause,
};

///
/// A host may obtain this only after it has stopped every path which could submit another
/// observation for the stream. Consuming it removes the detailed retiring-stream record once
/// core has also released every exact reference. The private fields and lack of `Clone` prevent
/// a renderer from manufacturing or replaying acknowledgements.
#[must_use = "submit stream quiescence to reclaim the retiring stream record"]
#[derive(Debug)]
pub struct PresentationStreamQuiescence {
    host: PresentationHostLease,
    stream: HostPresentationStreamId,
}

///
/// This is a provider fact rather than an authority capability, so adapters
/// may construct it from their own lossless capture generation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct HostPresentationCaptureGeneration(u64);

impl HostPresentationCaptureGeneration {
    /// Creates a provider-captured generation value.
    #[must_use]
    #[cfg(test)]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Advances the generation without wrapping.
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

/// Presentation facts submitted exactly once at the beginning of a host frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPresentationObservation {
    /// The host captured no new final-presentation fact for any stream.
    NoUpdate,
    /// One complete exact-set observation for every stream pending at frame begin.
    Batch(Vec<HostPresentationObservationEntry>),
}

/// One stream's fact within a complete presentation observation batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostPresentationObservationEntry {
    stream: HostPresentationStreamId,
    observation: HostPresentationStreamObservation,
}

impl HostPresentationObservationEntry {
    /// Creates one fact for the exact core-issued stream.
    #[must_use]
    pub const fn new(
        stream: HostPresentationStreamId,
        observation: HostPresentationStreamObservation,
    ) -> Self {
        Self {
            stream,
            observation,
        }
    }

    /// Returns the observed stream identity.
    #[must_use]
    pub const fn stream(self) -> HostPresentationStreamId {
        self.stream
    }

    /// Returns the provider fact for this stream.
    #[must_use]
    pub const fn observation(self) -> HostPresentationStreamObservation {
        self.observation
    }
}

/// Provider fact for one exact presentation stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPresentationStreamObservation {
    /// This stream had no newly captured provider fact.
    NoUpdate,
    /// A new provider capture observed stream progress.
    Captured {
        /// Strictly increasing provider capture generation.
        generation: HostPresentationCaptureGeneration,
        /// Final-presentation progress known at that capture.
        progress: HostPresentationProgress,
    },
}

/// Final-presentation progress proven by one provider capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPresentationProgress {
    /// The provider cannot authoritatively determine final presentation state.
    #[allow(
        dead_code,
        reason = "Retained internal protocol case is matched by the shared reducer and exercised by protocol tests"
    )]
    Unknown(AuthorityUnavailableReason),
    /// The host proved that every emission through the watermark reached a
    /// terminal presentation outcome.
    Retired {
        /// Last concrete emission included in this terminal observation.
        settled_through: HostFrameKey,
        /// The one emission known to have reached final presentation, if any.
        /// `Known(None)` proves none did; `Unknown` permits cleanup but never
        /// grants interaction authority.
        presented: Authority<Option<HostFrameKey>>,
    },
}

/// Result of one independently processed stream observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPresentationObservationOutcome {
    /// The batch explicitly carried no update for this pending stream.
    NoUpdate {
        /// Stream named by the entry.
        stream: HostPresentationStreamId,
    },
    /// A newer capture was recorded but could not prove a final result.
    CapturedUnknown {
        /// Stream named by the entry.
        stream: HostPresentationStreamId,
        /// Newly accepted provider capture generation.
        generation: HostPresentationCaptureGeneration,
        /// Why final presentation was unavailable.
        reason: AuthorityUnavailableReason,
    },
    /// A terminal range was retired for this stream.
    Retired {
        /// Stream named by the entry.
        stream: HostPresentationStreamId,
        /// Newly accepted provider capture generation.
        generation: HostPresentationCaptureGeneration,
        /// Terminal watermark accepted for this stream.
        settled_through: HostFrameKey,
        /// Final-presentation fact supplied by the provider.
        presented: Authority<Option<HostFrameKey>>,
        /// Number of concrete emissions removed from the pending ledger.
        retired_output_count: usize,
        /// Whether the known-presented output remained eligible for an engine
        /// authority promotion. A retiring or superseded stream can settle but
        /// can never re-authorize input.
        promotion_eligible: bool,
    },
    /// This stream fact was rejected without advancing that stream.
    Rejected {
        /// Stream named by the entry.
        stream: HostPresentationStreamId,
        /// Exact rejection reason.
        reason: HostPresentationObservationRejection,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PresentationObservationReduction {
    outcomes: Vec<HostPresentationObservationOutcome>,
    promotions: Vec<PresentationPromotionCandidate>,
}

impl PresentationObservationReduction {
    pub(crate) fn outcomes(&self) -> &[HostPresentationObservationOutcome] {
        &self.outcomes
    }

    pub(crate) fn promotions(&self) -> &[PresentationPromotionCandidate] {
        &self.promotions
    }
}

impl PresentationLedger {
    pub(crate) fn pending_stream_scope(
        &self,
        lease: PresentationHostLease,
    ) -> Result<BTreeSet<HostPresentationStreamId>, PresentationLedgerError> {
        let host = self.host(lease)?;
        Ok(host
            .streams
            .iter()
            .copied()
            .filter(|stream| {
                self.streams
                    .get(stream)
                    .is_some_and(|state| !state.pending.is_empty())
            })
            .collect())
    }

    pub(crate) fn validate_observation_entry(
        &self,
        lease: PresentationHostLease,
        entry: HostPresentationObservationEntry,
    ) -> Result<(), PresentationLedgerError> {
        self.validate_lease(lease)?;
        let stream = entry.stream();
        let actual = self
            .streams
            .get(&stream)
            .map(|state| state.host)
            .ok_or(PresentationLedgerError::UnknownStream { stream })?;
        if actual != lease {
            return Err(PresentationLedgerError::StreamHostMismatch {
                expected: lease,
                actual,
                stream,
            });
        }
        Ok(())
    }

    pub(crate) fn reduce_observation(
        &mut self,
        lease: PresentationHostLease,
        frozen_scope: &BTreeSet<HostPresentationStreamId>,
        observation: HostPresentationObservation,
    ) -> Result<PresentationObservationReduction, PresentationLedgerError> {
        self.validate_lease(lease)?;
        match observation {
            HostPresentationObservation::NoUpdate => Ok(PresentationObservationReduction {
                outcomes: Vec::new(),
                promotions: Vec::new(),
            }),
            HostPresentationObservation::Batch(mut entries) => {
                let mut submitted = BTreeSet::new();
                for entry in &entries {
                    if !submitted.insert(entry.stream()) {
                        return Err(PresentationLedgerError::BatchDuplicateStream {
                            stream: entry.stream(),
                        });
                    }
                }
                let missing = frozen_scope
                    .difference(&submitted)
                    .copied()
                    .collect::<Vec<_>>();
                if !missing.is_empty() {
                    return Err(PresentationLedgerError::BatchMissingStreams { missing });
                }
                let extra = submitted
                    .difference(frozen_scope)
                    .copied()
                    .collect::<Vec<_>>();
                if !extra.is_empty() {
                    return Err(PresentationLedgerError::BatchExtraStreams { extra });
                }
                entries.sort_unstable_by_key(|entry| entry.stream());
                let mut outcomes = Vec::with_capacity(entries.len());
                let mut promotions = Vec::new();
                for entry in entries {
                    self.validate_observation_entry(lease, entry)?;
                    let (outcome, promotion) = self.reduce_stream_observation(entry)?;
                    outcomes.push(outcome);
                    if let Some(promotion) = promotion {
                        promotions.push(promotion);
                    }
                }
                Ok(PresentationObservationReduction {
                    outcomes,
                    promotions,
                })
            }
        }
    }

    pub(crate) fn reduce_observation_entry(
        &mut self,
        lease: PresentationHostLease,
        entry: HostPresentationObservationEntry,
    ) -> Result<PresentationObservationReduction, PresentationLedgerError> {
        self.validate_observation_entry(lease, entry)?;
        let (outcome, promotion) = self.reduce_stream_observation(entry)?;
        Ok(PresentationObservationReduction {
            outcomes: vec![outcome],
            promotions: promotion.into_iter().collect(),
        })
    }

    fn reduce_stream_observation(
        &mut self,
        entry: HostPresentationObservationEntry,
    ) -> Result<
        (
            HostPresentationObservationOutcome,
            Option<PresentationPromotionCandidate>,
        ),
        PresentationLedgerError,
    > {
        let stream = entry.stream();
        let surface = self
            .streams
            .get(&stream)
            .map(|state| state.surface)
            .ok_or(PresentationLedgerError::UnknownStream { stream })?;
        let active_stream = self.active_streams.get(&surface).copied();
        let state = self
            .streams
            .get_mut(&stream)
            .ok_or(PresentationLedgerError::UnknownStream { stream })?;
        match entry.observation() {
            HostPresentationStreamObservation::NoUpdate => Ok((
                HostPresentationObservationOutcome::NoUpdate { stream },
                None,
            )),
            HostPresentationStreamObservation::Captured {
                generation,
                progress: HostPresentationProgress::Unknown(reason),
            } => {
                if let Some(previous) = state.last_capture_generation
                    && generation <= previous
                {
                    return Ok((
                        HostPresentationObservationOutcome::Rejected {
                            stream,
                            reason: HostPresentationObservationRejection::CaptureGenerationNotIncreasing {
                                previous,
                                submitted: generation,
                            },
                        },
                        None,
                    ));
                }
                state.last_capture_generation = Some(generation);
                Ok((
                    HostPresentationObservationOutcome::CapturedUnknown {
                        stream,
                        generation,
                        reason,
                    },
                    None,
                ))
            }
            HostPresentationStreamObservation::Captured {
                generation,
                progress:
                    HostPresentationProgress::Retired {
                        settled_through,
                        presented,
                    },
            } => {
                if let Some(previous) = state.last_capture_generation
                    && generation <= previous
                {
                    return Ok((
                        HostPresentationObservationOutcome::Rejected {
                            stream,
                            reason: HostPresentationObservationRejection::CaptureGenerationNotIncreasing {
                                previous,
                                submitted: generation,
                            },
                        },
                        None,
                    ));
                }
                if settled_through.stream() != stream {
                    return Ok((
                        HostPresentationObservationOutcome::Rejected {
                            stream,
                            reason: HostPresentationObservationRejection::SettlementFromDifferentStream {
                                expected: stream,
                                submitted: settled_through.stream(),
                            },
                        },
                        None,
                    ));
                }
                if let Some(previous) = state.settled_through
                    && settled_through <= previous
                {
                    return Ok((
                        HostPresentationObservationOutcome::Rejected {
                            stream,
                            reason: HostPresentationObservationRejection::SettlementNotIncreasing {
                                previous,
                                submitted: settled_through,
                            },
                        },
                        None,
                    ));
                }
                if !state.pending.contains_key(&settled_through) {
                    return Ok((
                        HostPresentationObservationOutcome::Rejected {
                            stream,
                            reason: HostPresentationObservationRejection::SettlementNotPending {
                                submitted: settled_through,
                            },
                        },
                        None,
                    ));
                }

                let presented_output = match presented {
                    Authority::Known(Some(key)) => {
                        if key.stream() != stream {
                            return Ok((
                                HostPresentationObservationOutcome::Rejected {
                                    stream,
                                    reason: HostPresentationObservationRejection::PresentedFromDifferentStream {
                                        expected: stream,
                                        submitted: key.stream(),
                                    },
                                },
                                None,
                            ));
                        }
                        if state
                            .settled_through
                            .is_some_and(|previous| key <= previous)
                            || key > settled_through
                        {
                            return Ok((
                                HostPresentationObservationOutcome::Rejected {
                                    stream,
                                    reason: HostPresentationObservationRejection::PresentedOutsideRetirementRange {
                                        presented: key,
                                        settled_through,
                                    },
                                },
                                None,
                            ));
                        }
                        let Some(output) = state.pending.get(&key).cloned() else {
                            return Ok((
                                HostPresentationObservationOutcome::Rejected {
                                    stream,
                                    reason:
                                        HostPresentationObservationRejection::PresentedNotPending {
                                            presented: key,
                                        },
                                },
                                None,
                            ));
                        };
                        Some((key, output))
                    }
                    Authority::Known(None) | Authority::Unknown(_) => None,
                };

                let retired_output_count = state.pending.range(..=settled_through).count();
                state.pending.retain(|key, _| *key > settled_through);
                state.last_capture_generation = Some(generation);
                state.settled_through = Some(settled_through);
                let promotion = presented_output.and_then(|(key, output)| {
                    let active = active_stream.is_some_and(|active| active == stream)
                        && state.lifecycle == PresentationStreamLifecycle::Active;
                    match (active, output.payload) {
                        (true, HostPresentationOutputPayload::Paint { .. }) => {
                            Some(PresentationPromotionCandidate {
                                stream,
                                key,
                                surface: state.surface,
                                endpoint: state.endpoint,
                                payload: output.payload,
                                scene: output.scene,
                            })
                        }
                        (false, _)
                        | (_, HostPresentationOutputPayload::Bootstrap)
                        | (_, HostPresentationOutputPayload::Unavailable) => None,
                    }
                });
                Ok((
                    HostPresentationObservationOutcome::Retired {
                        stream,
                        generation,
                        settled_through,
                        presented,
                        retired_output_count,
                        promotion_eligible: promotion.is_some(),
                    },
                    promotion,
                ))
            }
        }
    }

    pub(crate) fn retire_native_binding_streams_for_quiescence(
        &mut self,
        host: PresentationHostLease,
        binding: ViewportBinding,
    ) -> Result<Vec<HostPresentationStreamId>, PresentationLedgerError> {
        let streams = self
            .host(host)?
            .streams
            .iter()
            .copied()
            .filter(|stream| {
                self.streams.get(stream).is_some_and(|state| {
                    state.endpoint == HostPresentationEndpoint::Native(binding)
                })
            })
            .collect::<Vec<_>>();
        let active = streams
            .iter()
            .copied()
            .filter_map(|stream| {
                let state = self
                    .streams
                    .get(&stream)
                    .expect("host stream roster must reference detailed state");
                (state.lifecycle == PresentationStreamLifecycle::Active)
                    .then_some((state.surface, stream))
            })
            .collect::<Vec<_>>();
        for (surface, stream) in &active {
            if self.active_streams.get(surface) != Some(stream) {
                return Err(PresentationLedgerError::ActiveSurfaceOwnerInvariant {
                    stream: *stream,
                    surface: *surface,
                });
            }
        }
        for (surface, stream) in active {
            let removed = self.active_streams.remove(&surface);
            debug_assert_eq!(removed, Some(stream));
            self.streams
                .get_mut(&stream)
                .expect("validated native stream must remain present")
                .lifecycle = PresentationStreamLifecycle::Retiring(
                PresentationStreamRetirementCause::EndpointQuiesced,
            );
        }
        Ok(streams)
    }

    /// Prepares the one-shot acknowledgement required to reclaim a settled retiring stream.
    ///
    /// The caller must invoke this only after its renderer has drained every path that could
    /// submit another observation for `stream`. Core rechecks the ledger conditions when the
    /// acknowledgement is consumed, because the candidate may have changed in the meantime.
    pub(crate) fn prepare_stream_quiescence(
        &self,
        host: PresentationHostLease,
        stream: HostPresentationStreamId,
    ) -> Result<PresentationStreamQuiescence, PresentationLedgerError> {
        self.validate_stream_quiescence(host, stream)?;
        Ok(PresentationStreamQuiescence { host, stream })
    }

    /// Consumes an externally acknowledged quiescence proof and drops one retiring stream.
    ///
    /// This deliberately retains no endpoint tombstone. The acknowledgement means the renderer
    /// can no longer submit the retired stream, while stream serials remain monotonic and frozen
    /// host-frame scopes still reject any stale observation that names it.
    pub(crate) fn compact_quiesced_retiring_stream(
        &mut self,
        quiescence: PresentationStreamQuiescence,
        retained_streams: &BTreeSet<HostPresentationStreamId>,
    ) -> Result<(), PresentationLedgerError> {
        let PresentationStreamQuiescence { host, stream } = quiescence;
        self.validate_stream_quiescence(host, stream)?;
        if retained_streams.contains(&stream) {
            return Err(PresentationLedgerError::StreamQuiescenceStillRetained { stream });
        }

        let removed = self.streams.remove(&stream);
        debug_assert!(removed.is_some(), "validated stream must still be present");
        let host_state = self
            .hosts
            .get_mut(&host)
            .ok_or(PresentationLedgerError::UnknownHostLease)?;
        let removed_from_host = host_state.streams.remove(&stream);
        debug_assert!(
            removed_from_host,
            "validated stream must be owned by its host"
        );
        Ok(())
    }

    fn validate_stream_quiescence(
        &self,
        host: PresentationHostLease,
        stream: HostPresentationStreamId,
    ) -> Result<(), PresentationLedgerError> {
        self.host(host)?;
        let state = self
            .streams
            .get(&stream)
            .ok_or(PresentationLedgerError::UnknownStream { stream })?;
        if state.host != host {
            return Err(PresentationLedgerError::StreamHostMismatch {
                expected: host,
                actual: state.host,
                stream,
            });
        }
        let retirement = match state.lifecycle {
            PresentationStreamLifecycle::Retiring(retirement) => retirement,
            PresentationStreamLifecycle::Active | PresentationStreamLifecycle::Terminated => {
                return Err(PresentationLedgerError::StreamNotRetiring { stream });
            }
        };
        if !state.pending.is_empty() {
            return Err(PresentationLedgerError::StreamHasPendingOutputs { stream });
        }
        if retirement == PresentationStreamRetirementCause::SurfaceRemoved {
            if let Some(active_stream) = self.active_streams.get(&state.surface)
                && (*active_stream == stream
                    || !self.streams.get(active_stream).is_some_and(|successor| {
                        successor.host == host
                            && successor.lifecycle == PresentationStreamLifecycle::Active
                    }))
            {
                return Err(
                    PresentationLedgerError::SurfaceRemovedStreamRegainedOwnership {
                        stream,
                        surface: state.surface,
                    },
                );
            }
            return Ok(());
        }
        if retirement == PresentationStreamRetirementCause::EndpointQuiesced {
            if self.active_streams.get(&state.surface) == Some(&stream) {
                return Err(PresentationLedgerError::ActiveSurfaceOwnerInvariant {
                    stream,
                    surface: state.surface,
                });
            }
            return Ok(());
        }
        let has_same_host_successor = self
            .active_streams
            .get(&state.surface)
            .and_then(|successor| self.streams.get(successor))
            .is_some_and(|successor| {
                successor.host == host && successor.lifecycle == PresentationStreamLifecycle::Active
            });
        if !has_same_host_successor {
            return Err(
                PresentationLedgerError::StreamQuiescenceRequiresSameHostSuccessor {
                    host,
                    stream,
                    surface: state.surface,
                },
            );
        }
        Ok(())
    }
}
