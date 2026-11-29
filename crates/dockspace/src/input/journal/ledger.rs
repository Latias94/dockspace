//! Pointer provider lifecycle and authority retained across journal commits.

mod admission;

use super::*;
#[cfg(test)]
use crate::input::ingress::BackendIngressDrainReceipt;

impl PointerProviderIncarnation {
    #[allow(
        dead_code,
        reason = "reserved for the independent pointer-ledger integration"
    )]
    fn checked_next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}
impl PointerStreamIncarnation {
    fn checked_next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}
impl PointerInputLease {
    #[allow(
        dead_code,
        reason = "reserved for the host-frame reducer authority boundary"
    )]
    pub(crate) const fn new(
        authority_domain: EngineAuthorityDomainId,
        incarnation: u64,
        scope: PointerProviderScope,
    ) -> Self {
        Self {
            authority_domain,
            incarnation: PointerProviderIncarnation(incarnation),
            scope,
        }
    }

    /// Returns the engine authority domain which minted this lease.
    #[must_use]
    pub const fn authority_domain(self) -> EngineAuthorityDomainId {
        self.authority_domain
    }

    /// Returns the process-local diagnostic representation of this incarnation.
    #[must_use]
    pub const fn incarnation(self) -> u64 {
        self.incarnation.0
    }

    /// Returns the immutable observation lane assigned to this incarnation.
    #[must_use]
    pub const fn scope(self) -> PointerProviderScope {
        self.scope
    }
}
impl PointerStreamId {
    #[allow(
        dead_code,
        reason = "reserved for the host-frame pointer reducer boundary"
    )]
    pub(crate) const fn new(
        lease: PointerInputLease,
        pointer: PointerId,
        incarnation: u64,
    ) -> Self {
        Self {
            lease,
            pointer,
            incarnation: PointerStreamIncarnation(incarnation),
        }
    }

    /// Returns the exact provider incarnation which owns this stream.
    #[must_use]
    pub const fn lease(self) -> PointerInputLease {
        self.lease
    }

    /// Returns the provider-owned pointer identity within that incarnation.
    #[must_use]
    pub const fn pointer(self) -> PointerId {
        self.pointer
    }

    /// Returns the process-local diagnostic representation of this stream
    /// incarnation.
    ///
    /// Incarnations are minted monotonically by the core at journal commit.
    /// They are never provider input and cannot be reused after cancellation.
    #[must_use]
    pub const fn incarnation(self) -> u64 {
        self.incarnation.0
    }
}
impl PointerEdgeTicket {
    #[allow(
        dead_code,
        reason = "reserved for the host-frame reducer acknowledgement boundary"
    )]
    pub(crate) const fn new(lease: PointerInputLease, sequence: PointerEdgeSequence) -> Self {
        Self { lease, sequence }
    }

    /// Returns the exact provider incarnation which owns this edge.
    #[must_use]
    pub const fn lease(self) -> PointerInputLease {
        self.lease
    }

    /// Returns the engine authority domain which minted this ticket's lease.
    #[must_use]
    pub const fn authority_domain(self) -> EngineAuthorityDomainId {
        self.lease.authority_domain()
    }

    /// Returns the accepted provider edge sequence.
    #[must_use]
    pub const fn sequence(self) -> PointerEdgeSequence {
        self.sequence
    }
}
impl JournalPointerAuthority {
    fn unknown(reason: AuthorityUnavailableReason) -> Self {
        Self {
            buttons_complete: false,
            unavailable_reason: reason,
            pressed_buttons: BTreeMap::new(),
            captures: BTreeMap::new(),
        }
    }

    fn apply_checkpoint(&mut self, checkpoint: &PointerAuthorityCheckpoint) {
        self.pressed_buttons.clear();
        self.captures.clear();
        match checkpoint.pointers() {
            Authority::Known(pointers) => {
                self.buttons_complete = true;
                for pointer in pointers {
                    let capture = JournalPointerCapture::new(pointer.capture_owner());
                    for button in pointer.pressed_buttons() {
                        // A complete roster reports held buttons and capture,
                        // not the delivery endpoint of their original press.
                        let _ = self
                            .pressed_buttons
                            .insert((pointer.pointer(), *button), None);
                    }
                    let _ = self.captures.insert(pointer.pointer(), capture);
                }
            }
            Authority::Unknown(reason) => {
                self.buttons_complete = false;
                self.unavailable_reason = *reason;
            }
        }
    }

    fn apply_edge(&mut self, edge: &PointerEdge) -> Result<(), PointerJournalLedgerError> {
        let pointer = edge.pointer();
        self.captures
            .entry(pointer)
            .and_modify(|capture| capture.observe(edge.capture_owner()))
            .or_insert_with(|| JournalPointerCapture::new(edge.capture_owner()));
        match edge.kind() {
            PointerEdgeKind::ButtonPressed(button) => {
                if self.pressed_buttons.contains_key(&(pointer, button)) {
                    return Err(PointerJournalLedgerError::ButtonAlreadyPressed {
                        pointer,
                        button,
                        sequence: edge.sequence(),
                    });
                }
                let origin = match edge.delivery_owner() {
                    Authority::Known(PointerEventDeliveryOwner::Native(binding)) => Some(binding),
                    Authority::Known(_) | Authority::Unknown(_) => None,
                };
                let _ = self.pressed_buttons.insert((pointer, button), origin);
            }
            PointerEdgeKind::ButtonReleased(button) | PointerEdgeKind::ContactEnded(button) => {
                let was_pressed = self.pressed_buttons.remove(&(pointer, button)).is_some();
                if !was_pressed && self.buttons_complete {
                    return Err(PointerJournalLedgerError::ButtonNotPressed {
                        pointer,
                        button,
                        sequence: edge.sequence(),
                    });
                }
            }
            PointerEdgeKind::StreamCancelled(_) => {
                self.pressed_buttons
                    .retain(|(active, _), _| *active != pointer);
                let _ = self.captures.remove(&pointer);
            }
            PointerEdgeKind::Moved
            | PointerEdgeKind::Continuation(_)
            | PointerEdgeKind::CaptureAcquired(_)
            | PointerEdgeKind::CaptureChanged
            | PointerEdgeKind::StreamEnded
            | PointerEdgeKind::Scrolled(_) => {}
        }
        Ok(())
    }

    fn retire_stream(&mut self, pointer: PointerId) {
        self.pressed_buttons
            .retain(|(active, _), _| *active != pointer);
        let _ = self.captures.remove(&pointer);
    }

    fn references_native_binding(&self, pointer: PointerId, binding: WindowBinding) -> bool {
        self.captures
            .get(&pointer)
            .is_some_and(|capture| capture.retained_native_binding == Some(binding))
            || self
                .pressed_buttons
                .range((pointer, PointerButton::Primary)..)
                .take_while(|((active, _), _)| *active == pointer)
                .any(|(_, origin)| *origin == Some(binding))
    }

    fn edge_authority_after(
        &self,
        pointer: PointerId,
    ) -> (AnyButtonDownAuthority, Authority<PointerCaptureOwner>) {
        let capture = self
            .captures
            .get(&pointer)
            .map(|capture| capture.observed)
            .unwrap_or(Authority::Unknown(
                AuthorityUnavailableReason::ProviderUnavailable,
            ));
        (self.button_authority(), capture)
    }

    fn pointer_has_pressed_buttons(&self, pointer: PointerId) -> bool {
        self.pressed_buttons
            .keys()
            .any(|(active, _)| *active == pointer)
    }

    fn button_authority(&self) -> AnyButtonDownAuthority {
        if !self.pressed_buttons.is_empty() {
            AnyButtonDownAuthority::KnownDown
        } else if self.buttons_complete {
            AnyButtonDownAuthority::KnownAllReleased
        } else {
            AnyButtonDownAuthority::Unknown(self.unavailable_reason)
        }
    }
}

impl JournalPointerCapture {
    fn new(observed: Authority<PointerCaptureOwner>) -> Self {
        let retained_native_binding = match observed {
            Authority::Known(PointerCaptureOwner::Native(binding)) => Some(binding),
            Authority::Known(_) | Authority::Unknown(_) => None,
        };
        Self {
            observed,
            retained_native_binding,
        }
    }

    fn observe(&mut self, observed: Authority<PointerCaptureOwner>) {
        self.observed = observed;
        if let Authority::Known(owner) = observed {
            self.retained_native_binding = match owner {
                PointerCaptureOwner::Native(binding) => Some(binding),
                PointerCaptureOwner::ProviderEndpoint
                | PointerCaptureOwner::Foreign
                | PointerCaptureOwner::None => None,
            };
        }
    }
}
impl PointerJournalLedgerVersion {
    const INITIAL: Self = Self(0);

    fn checked_next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
impl PreparedPointerJournal {
    /// Returns the exact provider lease that was validated during preparation.
    #[cfg(test)]
    pub(crate) const fn lease(&self) -> PointerInputLease {
        self.lease
    }

    /// Returns the journal that was validated during preparation.
    pub(crate) const fn journal(&self) -> &PointerEdgeJournal {
        &self.journal
    }
}
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
impl AcceptedPointerEdge {
    /// Returns the exact core-minted stream affected by this accepted edge.
    pub(crate) const fn stream(&self) -> PointerStreamId {
        self.stream
    }

    /// Returns the exact acknowledgement identity of this accepted edge.
    pub(crate) const fn ticket(&self) -> PointerEdgeTicket {
        self.ticket
    }

    pub(crate) const fn button_authority_after(&self) -> AnyButtonDownAuthority {
        self.button_authority_after
    }

    pub(crate) const fn capture_authority_for_reduction(&self) -> Authority<PointerCaptureOwner> {
        self.capture_authority_for_reduction
    }

    pub(crate) const fn capture_authority_after(&self) -> Authority<PointerCaptureOwner> {
        self.capture_authority_after
    }
}
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
impl PointerJournalCommit {
    #[cfg(test)]
    pub(crate) const fn lease(&self) -> PointerInputLease {
        self.lease
    }

    pub(crate) const fn journal(&self) -> &PointerEdgeJournal {
        &self.journal
    }

    /// Returns the stream and ticket identity of every journal edge in exact
    /// provider order.
    ///
    /// Entry `n` corresponds to journal edge `n`. A `StreamCancelled` entry
    /// still names the stream it terminates; only a later edge for the same
    /// provider pointer receives a successor stream incarnation.
    pub(crate) fn accepted_edges(&self) -> &[AcceptedPointerEdge] {
        &self.accepted_edges
    }
}
/// Cloning a ledger creates a speculative snapshot of the same logical
/// authority, for `DockEngine`'s atomic candidate reduction. It is not an
/// independent provider authority: the clone intentionally shares the ledger
/// identity so a token prepared before candidate cloning can commit on the
/// candidate that will replace the source state.
impl Clone for PointerJournalLedger {
    fn clone(&self) -> Self {
        Self {
            authority_domain: self.authority_domain,
            identity: Arc::clone(&self.identity),
            version: self.version,
            last_incarnation: self.last_incarnation,
            last_stream_incarnation: self.last_stream_incarnation,
            active_streams: self.active_streams.clone(),
            authority: self.authority.clone(),
            authority_checkpoint_boundary: self.authority_checkpoint_boundary,
            last_checkpoint: self.last_checkpoint.clone(),
            active: self.active,
            host_local_producer: self.host_local_producer.clone(),
            retired_host_local_producers: self.retired_host_local_producers.clone(),
            retired: self.retired.clone(),
            compacted_retired_through: self.compacted_retired_through,
        }
    }
}
impl PartialEq for PointerJournalLedger {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.identity, &other.identity)
            && self.authority_domain == other.authority_domain
            && self.version == other.version
            && self.last_incarnation == other.last_incarnation
            && self.last_stream_incarnation == other.last_stream_incarnation
            && self.active_streams == other.active_streams
            && self.authority == other.authority
            && self.authority_checkpoint_boundary == other.authority_checkpoint_boundary
            && self.last_checkpoint == other.last_checkpoint
            && self.active == other.active
            && self.host_local_producer == other.host_local_producer
            && self.retired_host_local_producers == other.retired_host_local_producers
            && self.retired == other.retired
            && self.compacted_retired_through == other.compacted_retired_through
    }
}

impl Eq for PointerJournalLedger {}
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
impl PointerJournalLedger {
    pub(crate) fn new(authority_domain: EngineAuthorityDomainId) -> Self {
        Self {
            authority_domain,
            identity: Arc::new(PointerJournalLedgerIdentity),
            version: PointerJournalLedgerVersion::INITIAL,
            last_incarnation: PointerProviderIncarnation(0),
            last_stream_incarnation: PointerStreamIncarnation(0),
            active_streams: BTreeMap::new(),
            authority: JournalPointerAuthority::unknown(
                AuthorityUnavailableReason::ProviderUnavailable,
            ),
            authority_checkpoint_boundary: None,
            last_checkpoint: None,
            active: None,
            host_local_producer: None,
            retired_host_local_producers: BTreeMap::new(),
            retired: BTreeMap::new(),
            compacted_retired_through: PointerProviderIncarnation(0),
        }
    }

    #[cfg(test)]
    pub(crate) fn retention_manifest(&self) -> crate::engine::resources::PointerRetentionManifest {
        let detailed_in_compacted_range = self
            .retired
            .keys()
            .filter(|lease| lease.incarnation <= self.compacted_retired_through)
            .count() as u64;
        let logical_compacted_leases = self
            .compacted_retired_through
            .0
            .saturating_sub(detailed_in_compacted_range);
        crate::engine::resources::PointerRetentionManifest::new(
            usize::from(self.active.is_some()),
            self.active_streams.len(),
            self.retired.len(),
            usize::from(self.compacted_retired_through.0 > 0),
            logical_compacted_leases,
        )
    }

    /// Returns the sole live provider lease, if this authority currently owns one.
    pub(crate) const fn active_lease(&self) -> Option<PointerInputLease> {
        match self.active {
            Some(active) => Some(active.lease),
            None => None,
        }
    }

    /// Reads device classification only from this exact active stream.
    pub(crate) fn stream_device(&self, stream: PointerStreamId) -> Option<PointerDeviceKind> {
        if self.active_lease() != Some(stream.lease()) {
            return None;
        }
        self.active_streams
            .get(&stream.pointer())
            .filter(|active| active.id == stream)
            .map(|active| active.device)
    }

    /// Checks this exact native stream's observed primary-button continuity.
    ///
    /// A checkpoint's held-button roster has no press origin. Retained capture
    /// dependencies and another pointer's held buttons grant no handoff proof.
    pub(crate) fn native_primary_press_continuity(
        &self,
        stream: PointerStreamId,
        binding: WindowBinding,
    ) -> bool {
        self.active_lease() == Some(stream.lease())
            && matches!(
                stream.lease().scope(),
                PointerProviderScope::NativeJoined(_)
            )
            && self
                .active_streams
                .get(&stream.pointer())
                .is_some_and(|active| active.id == stream)
            && self
                .authority
                .pressed_buttons
                .get(&(stream.pointer(), PointerButton::Primary))
                == Some(&Some(binding))
            && self
                .authority
                .captures
                .get(&stream.pointer())
                .is_some_and(|capture| {
                    capture.observed == Authority::Known(PointerCaptureOwner::Native(binding))
                })
    }

    pub(crate) fn bind_host_local_producer(
        &mut self,
        lease: PointerInputLease,
        monitor: HostLocalPointerProducerMonitor,
    ) {
        assert!(
            lease.scope().is_local(),
            "only a local lease can bind an affine producer monitor",
        );
        assert_eq!(
            self.active_lease(),
            Some(lease),
            "only the exact active lease can bind its producer monitor",
        );
        assert!(
            self.host_local_producer.is_none(),
            "one active pointer provider can retain only one producer monitor",
        );
        self.host_local_producer = Some((lease, monitor));
    }

    pub(crate) fn abandoned_host_local_provider(&self) -> Option<PointerInputLease> {
        let (lease, monitor) = self.host_local_producer.as_ref()?;
        (self.active_lease() == Some(*lease) && monitor.is_abandoned()).then_some(*lease)
    }

    #[cfg(test)]
    pub(crate) fn abandoned_retired_host_local_provider(&self) -> Option<PointerInputLease> {
        self.retired_host_local_producers
            .iter()
            .find_map(|(lease, monitor)| monitor.is_abandoned().then_some(*lease))
    }

    pub(crate) fn retained_committed_through(
        &self,
        lease: PointerInputLease,
    ) -> Result<PointerEdgeSequence, PointerJournalLedgerError> {
        if let Some(active) = self.active
            && active.lease == lease
        {
            return Ok(active.committed_through);
        }
        if let Some(retired) = self.retired.get(&lease) {
            return Ok(retired.committed_through);
        }
        self.require_active(lease)
    }

    #[cfg(test)]
    pub(crate) fn button_authority(&self) -> AnyButtonDownAuthority {
        self.authority.button_authority()
    }

    /// Creates the sole live provider incarnation with one immutable scope.
    ///
    /// `committed_through` is the provider watermark already known at the
    /// authority handoff. The first journal must begin exactly there.
    pub(crate) fn create_provider(
        &mut self,
        scope: PointerProviderScope,
        committed_through: PointerEdgeSequence,
    ) -> Result<PointerInputLease, PointerJournalLedgerError> {
        if let Some(active) = self.active {
            return Err(PointerJournalLedgerError::ProviderAlreadyActive {
                active: active.lease,
            });
        }
        self.validate_scope(scope)?;

        let incarnation = self
            .last_incarnation
            .checked_next()
            .ok_or(PointerJournalLedgerError::ProviderIncarnationExhausted)?;
        let next_version = self.next_version()?;
        let lease = PointerInputLease::new(self.authority_domain, incarnation.0, scope);
        self.last_incarnation = incarnation;
        self.version = next_version;
        self.active_streams.clear();
        self.authority =
            JournalPointerAuthority::unknown(AuthorityUnavailableReason::ProviderUnavailable);
        self.authority_checkpoint_boundary = Some(PointerAuthorityCheckpointBoundary::Enrollment(
            committed_through,
        ));
        self.last_checkpoint = None;
        self.active = Some(ActivePointerProvider {
            lease,
            committed_through,
            last_observed_at: None,
        });
        self.host_local_producer = None;
        Ok(lease)
    }

    /// Ends live streams and revokes button/capture facts without retiring the provider.
    pub(crate) fn cancel_live_streams_for_reset(
        &mut self,
        lease: PointerInputLease,
    ) -> Result<(), PointerJournalLedgerError> {
        let committed_through = self.require_active(lease)?;
        let next_version = self.next_version()?;
        self.active_streams.clear();
        self.authority = JournalPointerAuthority::unknown(AuthorityUnavailableReason::NotReported);
        self.authority_checkpoint_boundary = Some(
            PointerAuthorityCheckpointBoundary::RecoveryResync(committed_through),
        );
        self.last_checkpoint = None;
        self.version = next_version;
        Ok(())
    }

    /// Ends only streams with a held-button origin or retained capture at this binding.
    ///
    /// A last idle delivery is not ownership. Unknown capture keeps its preceding
    /// dependency without granting observed capture authority. Complete button
    /// knowledge for unrelated streams survives this narrower terminal fact.
    pub(crate) fn retire_native_binding_input(
        &mut self,
        lease: PointerInputLease,
        binding: WindowBinding,
    ) -> Result<Vec<PointerStreamId>, PointerJournalLedgerError> {
        self.require_active(lease)?;
        let next_version = self.next_version()?;
        let pointers = self
            .authority
            .captures
            .keys()
            .copied()
            .filter(|pointer| self.authority.references_native_binding(*pointer, binding))
            .collect::<Vec<_>>();
        let mut streams = Vec::with_capacity(pointers.len());
        for pointer in pointers {
            if let Some(stream) = self.active_streams.remove(&pointer) {
                streams.push(stream.id);
            }
            self.authority.retire_stream(pointer);
        }
        if matches!(
            self.authority_checkpoint_boundary,
            Some(PointerAuthorityCheckpointBoundary::Enrollment(_))
        ) {
            self.authority_checkpoint_boundary = None;
        }
        self.last_checkpoint = None;
        self.version = next_version;
        Ok(streams)
    }

    /// Validates a fresh recovery report without changing published authority.
    pub(crate) fn validate_reset_authority_resync(
        &self,
        lease: PointerInputLease,
        observed_through: PointerEdgeSequence,
    ) -> Result<(), PointerJournalLedgerError> {
        let committed_through = self.require_active(lease)?;
        if observed_through < committed_through {
            return Err(PointerJournalLedgerError::JournalReplay {
                lease,
                committed_through,
                submitted_previous: observed_through,
            });
        }
        if observed_through > committed_through {
            return Err(PointerJournalLedgerError::JournalAhead {
                lease,
                committed_through,
                submitted_previous: observed_through,
            });
        }
        if self.authority_checkpoint_boundary
            != Some(PointerAuthorityCheckpointBoundary::RecoveryResync(
                observed_through,
            ))
        {
            return Err(
                PointerJournalLedgerError::AuthorityCheckpointAfterPointerEdges {
                    lease,
                    observed_through,
                },
            );
        }
        Ok(())
    }

    /// Permanently retires one exact live provider incarnation.
    pub(crate) fn retire_provider(
        &mut self,
        lease: PointerInputLease,
    ) -> Result<(), PointerJournalLedgerError> {
        let committed_through = self.require_active(lease)?;
        let next_version = self.next_version()?;
        let tombstone = RetiredPointerInputLease {
            lease,
            committed_through,
        };
        self.active = None;
        if let Some((registered, monitor)) = self.host_local_producer.take() {
            assert_eq!(
                registered, lease,
                "only the retiring host-local lease can own its producer monitor",
            );
            let previous = self.retired_host_local_producers.insert(lease, monitor);
            assert!(
                previous.is_none(),
                "one lease can retain only one retired monitor"
            );
        }
        self.active_streams.clear();
        self.authority =
            JournalPointerAuthority::unknown(AuthorityUnavailableReason::ProviderUnavailable);
        self.authority_checkpoint_boundary = None;
        self.last_checkpoint = None;
        let _ = self.retired.insert(lease, tombstone);
        self.version = next_version;
        Ok(())
    }

    /// Compacts one exact retired lease after its producer lane has stopped and joined.
    ///
    /// The detailed final watermark is discarded, but the monotonic incarnation frontier
    /// continues to classify every delayed journal from this lease as retired. Callers must own
    /// the typed quiescence proof; ordinary retirement alone is not sufficient.
    #[cfg(test)]
    pub(crate) fn compact_quiesced_backend(
        &mut self,
        receipt: &BackendIngressDrainReceipt,
    ) -> Result<(), PointerJournalLedgerError> {
        self.compact_retired_provider(receipt.lease().pointer_provider())
    }

    /// Retires and compacts one host-local provider after its sole producer joined.
    ///
    /// Unlike ordinary retirement, this boundary never materializes a detailed
    /// tombstone. The exact lease and final producer watermark are validated in
    /// the same candidate which advances the compacted incarnation frontier.
    pub(crate) fn retire_quiesced_host_local(
        &mut self,
        receipt: &HostLocalPointerDrainReceipt,
    ) -> Result<HostLocalPointerQuiescenceDisposition, PointerJournalLedgerError> {
        let lease = receipt.lease();
        if receipt.is_consumed() {
            return Err(PointerJournalLedgerError::HostLocalQuiescenceReceiptConsumed { lease });
        }
        if !lease.scope().is_local() {
            return Err(PointerJournalLedgerError::HostLocalQuiescenceScopeMismatch { lease });
        }
        if lease.authority_domain() != self.authority_domain {
            return Err(PointerJournalLedgerError::ForeignLease {
                expected: self.authority_domain,
                submitted: lease.authority_domain(),
            });
        }
        let (committed_through, disposition) = if let Some(active) = self.active
            && active.lease == lease
        {
            (
                active.committed_through,
                HostLocalPointerQuiescenceDisposition::RetiredActive,
            )
        } else if let Some(retired) = self.retired.get(&lease) {
            (
                retired.committed_through,
                HostLocalPointerQuiescenceDisposition::CompactedPreviouslyRetired,
            )
        } else if lease.incarnation <= self.compacted_retired_through && lease.incarnation.0 != 0 {
            return Err(PointerJournalLedgerError::CompactedLease { lease });
        } else {
            return Err(PointerJournalLedgerError::UnknownLease { lease });
        };
        if receipt.committed_through() != committed_through {
            return Err(
                PointerJournalLedgerError::HostLocalQuiescenceWatermarkMismatch {
                    lease,
                    committed_through,
                    submitted: receipt.committed_through(),
                },
            );
        }
        let next_version = self.next_version()?;
        match disposition {
            HostLocalPointerQuiescenceDisposition::RetiredActive => {
                self.active = None;
                self.host_local_producer = None;
                self.active_streams.clear();
                self.authority = JournalPointerAuthority::unknown(
                    AuthorityUnavailableReason::ProviderUnavailable,
                );
                self.authority_checkpoint_boundary = None;
                self.last_checkpoint = None;
            }
            HostLocalPointerQuiescenceDisposition::CompactedPreviouslyRetired => {
                let removed = self.retired.remove(&lease);
                debug_assert!(removed.is_some(), "validated retirement remains present");
                let _ = self.retired_host_local_producers.remove(&lease);
            }
        }
        self.compacted_retired_through = self.compacted_retired_through.max(lease.incarnation);
        self.version = next_version;
        Ok(disposition)
    }

    #[cfg(test)]
    pub(crate) fn retire_abandoned_active_host_local(
        &mut self,
        lease: PointerInputLease,
    ) -> Result<(), PointerJournalLedgerError> {
        if !lease.scope().is_local() {
            return Err(PointerJournalLedgerError::HostLocalQuiescenceScopeMismatch { lease });
        }
        if self.abandoned_host_local_provider() != Some(lease) {
            return Err(PointerJournalLedgerError::HostLocalProducerNotAbandoned { lease });
        }
        let _ = self.require_active(lease)?;
        let next_version = self.next_version()?;
        self.active = None;
        self.host_local_producer = None;
        self.active_streams.clear();
        self.authority =
            JournalPointerAuthority::unknown(AuthorityUnavailableReason::ProviderUnavailable);
        self.authority_checkpoint_boundary = None;
        self.last_checkpoint = None;
        self.compacted_retired_through = self.compacted_retired_through.max(lease.incarnation);
        self.version = next_version;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn compact_abandoned_retired_host_local(
        &mut self,
        lease: PointerInputLease,
    ) -> Result<(), PointerJournalLedgerError> {
        let Some(monitor) = self.retired_host_local_producers.get(&lease) else {
            return Err(PointerJournalLedgerError::UnknownLease { lease });
        };
        if !monitor.is_abandoned() {
            return Err(PointerJournalLedgerError::HostLocalProducerNotAbandoned { lease });
        }
        if !self.retired.contains_key(&lease) {
            return Err(PointerJournalLedgerError::UnknownLease { lease });
        }
        let next_version = self.next_version()?;
        let _ = self.retired.remove(&lease);
        let _ = self.retired_host_local_producers.remove(&lease);
        self.compacted_retired_through = self.compacted_retired_through.max(lease.incarnation);
        self.version = next_version;
        Ok(())
    }

    #[cfg(test)]
    fn compact_retired_provider(
        &mut self,
        lease: PointerInputLease,
    ) -> Result<(), PointerJournalLedgerError> {
        if lease.authority_domain() != self.authority_domain {
            return Err(PointerJournalLedgerError::ForeignLease {
                expected: self.authority_domain,
                submitted: lease.authority_domain(),
            });
        }
        if !self.retired.contains_key(&lease) {
            if lease.incarnation <= self.compacted_retired_through && lease.incarnation.0 != 0 {
                return Err(PointerJournalLedgerError::CompactedLease { lease });
            }
            return Err(PointerJournalLedgerError::UnknownLease { lease });
        }
        let next_version = self.next_version()?;
        let removed = self.retired.remove(&lease);
        debug_assert!(removed.is_some(), "validated retirement remains present");
        let _ = self.retired_host_local_producers.remove(&lease);
        self.compacted_retired_through = self.compacted_retired_through.max(lease.incarnation);
        self.version = next_version;
        Ok(())
    }

    fn validate_scope(&self, scope: PointerProviderScope) -> Result<(), PointerJournalLedgerError> {
        let host = scope.host();
        let expected = self.authority_domain;
        let submitted = host.authority_domain();
        if submitted == expected {
            return Ok(());
        }
        Err(match scope {
            PointerProviderScope::NativeJoined(_) => {
                PointerJournalLedgerError::ForeignNativeJoinedHost {
                    host,
                    expected,
                    submitted,
                }
            }
            PointerProviderScope::HostLocal(_) => PointerJournalLedgerError::ForeignHostLocalHost {
                host,
                expected,
                submitted,
            },
        })
    }

    fn require_active(
        &self,
        lease: PointerInputLease,
    ) -> Result<PointerEdgeSequence, PointerJournalLedgerError> {
        if lease.authority_domain() != self.authority_domain {
            return Err(PointerJournalLedgerError::ForeignLease {
                expected: self.authority_domain,
                submitted: lease.authority_domain(),
            });
        }
        if let Some(active) = self.active
            && active.lease == lease
        {
            return Ok(active.committed_through);
        }
        if let Some(tombstone) = self.retired.get(&lease) {
            return Err(PointerJournalLedgerError::RetiredLease {
                lease: tombstone.lease,
                committed_through: tombstone.committed_through,
            });
        }
        if lease.incarnation <= self.compacted_retired_through && lease.incarnation.0 != 0 {
            return Err(PointerJournalLedgerError::CompactedLease { lease });
        }
        Err(PointerJournalLedgerError::UnknownLease { lease })
    }

    fn next_version(&self) -> Result<PointerJournalLedgerVersion, PointerJournalLedgerError> {
        self.version
            .checked_next()
            .ok_or(PointerJournalLedgerError::LedgerVersionExhausted)
    }
}

#[cfg(test)]
#[path = "ledger/tests.rs"]
mod native_joined_tests;

#[cfg(test)]
mod host_local_tests;
