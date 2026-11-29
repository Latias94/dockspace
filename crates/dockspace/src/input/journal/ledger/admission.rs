//! Preparation and atomic publication of provider-ordered journal edges.

use super::*;

impl PointerJournalLedger {
    /// Validates and freezes one journal candidate without mutating the ledger.
    ///
    /// The returned token contains no tickets and cannot authorize input on
    /// its own. The host must first complete its exact receipt join, then pass
    /// the token to [`Self::commit_prepared`]. Rejected receipts can therefore
    /// retry preparation without consuming the provider watermark.
    pub(crate) fn prepare_candidate(
        &self,
        lease: PointerInputLease,
        journal: PointerEdgeJournal,
    ) -> Result<PreparedPointerJournal, PointerJournalLedgerError> {
        let committed_through = self.require_active(lease)?;
        journal
            .validate()
            .map_err(PointerJournalLedgerError::InvalidJournal)?;
        if journal.previous() < committed_through {
            return Err(PointerJournalLedgerError::JournalReplay {
                lease,
                committed_through,
                submitted_previous: journal.previous(),
            });
        }
        if journal.previous() > committed_through {
            return Err(PointerJournalLedgerError::JournalAhead {
                lease,
                committed_through,
                submitted_previous: journal.previous(),
            });
        }
        for edge in journal.edges() {
            let submitted = edge.location().lane();
            let matches_scope = matches!(
                (lease.scope(), submitted),
                (
                    PointerProviderScope::NativeJoined(_),
                    PointerEdgeLocationLane::Desktop
                        | PointerEdgeLocationLane::NativeLocal
                        | PointerEdgeLocationLane::NativeLocalToDesktop
                ) | (
                    PointerProviderScope::HostLocal(_),
                    PointerEdgeLocationLane::HostLocal
                )
            );
            if !matches_scope {
                return Err(PointerJournalLedgerError::LocationScopeMismatch {
                    lease,
                    sequence: edge.sequence(),
                    submitted,
                });
            }
            self.validate_capture_scope(lease, edge)?;
            self.validate_delivery_scope(lease, edge)?;
            self.validate_desktop_route_scope(lease, edge)?;
            self.validate_native_local_route_scope(lease, edge)?;
            self.validate_scroll_scope(lease, edge)?;
        }
        if let Some(checkpoint) = journal.authority_checkpoint()
            && let Authority::Known(pointers) = checkpoint.pointers()
        {
            for pointer in pointers {
                self.validate_capture_owner(
                    lease,
                    checkpoint.observed_through(),
                    pointer.capture_owner(),
                )?;
            }
        }

        Ok(PreparedPointerJournal {
            ledger_identity: Arc::clone(&self.identity),
            ledger_version: self.version,
            lease,
            committed_through,
            journal,
        })
    }

    /// Atomically commits one exact journal prepared by this ledger instance.
    ///
    /// The prepared token is accepted only when the live provider lease,
    /// committed watermark, and ledger mutation version still exactly match
    /// the state observed by `prepare_candidate`. Every successful edge then
    /// receives a ticket and exact stream bound to that lease. A successful
    /// empty interval also advances the ledger version so the token cannot be
    /// replayed.
    pub(crate) fn commit_prepared(
        &mut self,
        prepared: PreparedPointerJournal,
    ) -> Result<PointerJournalCommit, PointerJournalLedgerError> {
        if !Arc::ptr_eq(&self.identity, &prepared.ledger_identity) {
            return Err(PointerJournalLedgerError::ForeignPreparedJournal);
        }

        let active_through = self.require_active(prepared.lease)?;
        if self.version != prepared.ledger_version
            || active_through != prepared.committed_through
            || prepared.journal.previous() != prepared.committed_through
        {
            return Err(PointerJournalLedgerError::PreparedJournalStale {
                lease: prepared.lease,
                prepared_version: prepared.ledger_version.0,
                active_version: self.version.0,
                prepared_committed_through: prepared.committed_through,
                active_committed_through: active_through,
            });
        }

        let next_version = self.next_version()?;
        let (
            last_stream_incarnation,
            active_streams,
            authority,
            authority_checkpoint_boundary,
            last_checkpoint,
            accepted_edges,
            last_observed_at,
        ) = self.plan_accepted_edges(prepared.lease, &prepared.journal)?;

        let Some(active) = &mut self.active else {
            return Err(PointerJournalLedgerError::UnknownLease {
                lease: prepared.lease,
            });
        };
        if active.lease != prepared.lease {
            return Err(PointerJournalLedgerError::UnknownLease {
                lease: prepared.lease,
            });
        }
        active.committed_through = prepared.journal.through();
        active.last_observed_at = last_observed_at;
        self.last_stream_incarnation = last_stream_incarnation;
        self.active_streams = active_streams;
        self.authority = authority;
        self.authority_checkpoint_boundary = authority_checkpoint_boundary;
        self.last_checkpoint = last_checkpoint;
        self.version = next_version;

        Ok(PointerJournalCommit {
            lease: prepared.lease,
            journal: prepared.journal,
            accepted_edges,
        })
    }

    fn validate_capture_scope(
        &self,
        lease: PointerInputLease,
        edge: &PointerEdge,
    ) -> Result<(), PointerJournalLedgerError> {
        self.validate_capture_owner(lease, edge.sequence(), edge.capture_owner())
    }

    fn validate_delivery_scope(
        &self,
        lease: PointerInputLease,
        edge: &PointerEdge,
    ) -> Result<(), PointerJournalLedgerError> {
        let Authority::Known(delivery_owner) = edge.delivery_owner() else {
            return Ok(());
        };

        match (lease.scope(), delivery_owner) {
            (
                PointerProviderScope::NativeJoined(_),
                PointerEventDeliveryOwner::ProviderEndpoint,
            )
            | (PointerProviderScope::HostLocal(_), PointerEventDeliveryOwner::Native(_)) => {
                Err(PointerJournalLedgerError::DeliveryScopeMismatch {
                    lease,
                    sequence: edge.sequence(),
                    submitted: delivery_owner,
                })
            }
            (PointerProviderScope::NativeJoined(_), PointerEventDeliveryOwner::Native(binding))
                if binding.authority_domain() != self.authority_domain =>
            {
                Err(PointerJournalLedgerError::ForeignDeliveryBinding {
                    lease,
                    sequence: edge.sequence(),
                    binding,
                    expected: self.authority_domain,
                    submitted: binding.authority_domain(),
                })
            }
            _ => Ok(()),
        }
    }

    fn validate_capture_owner(
        &self,
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        capture: Authority<PointerCaptureOwner>,
    ) -> Result<(), PointerJournalLedgerError> {
        let Authority::Known(capture_owner) = capture else {
            return Ok(());
        };

        match (lease.scope(), capture_owner) {
            (PointerProviderScope::NativeJoined(_), PointerCaptureOwner::ProviderEndpoint)
            | (PointerProviderScope::HostLocal(_), PointerCaptureOwner::Native(_)) => {
                Err(PointerJournalLedgerError::CaptureScopeMismatch {
                    lease,
                    sequence,
                    submitted: capture_owner,
                })
            }
            (PointerProviderScope::NativeJoined(_), PointerCaptureOwner::Native(binding))
                if binding.authority_domain() != self.authority_domain =>
            {
                Err(PointerJournalLedgerError::ForeignCaptureBinding {
                    lease,
                    sequence,
                    binding,
                    expected: self.authority_domain,
                    submitted: binding.authority_domain(),
                })
            }
            _ => Ok(()),
        }
    }

    fn validate_desktop_route_scope(
        &self,
        lease: PointerInputLease,
        edge: &PointerEdge,
    ) -> Result<(), PointerJournalLedgerError> {
        let route = match edge.location() {
            PointerEdgeLocation::Desktop { route }
            | PointerEdgeLocation::NativeLocalToDesktop { desktop: route, .. } => route,
            PointerEdgeLocation::NativeLocal { .. } | PointerEdgeLocation::HostLocal { .. } => {
                return Ok(());
            }
        };
        let Authority::Known(DesktopHoveredWindow::Dock(binding)) = route.hovered() else {
            return Ok(());
        };
        if binding.authority_domain() != self.authority_domain {
            return Err(PointerJournalLedgerError::ForeignDesktopRouteBinding {
                lease,
                sequence: edge.sequence(),
                binding,
                expected: self.authority_domain,
                submitted: binding.authority_domain(),
            });
        }
        Ok(())
    }

    fn validate_native_local_route_scope(
        &self,
        lease: PointerInputLease,
        edge: &PointerEdge,
    ) -> Result<(), PointerJournalLedgerError> {
        let route = match edge.location() {
            PointerEdgeLocation::NativeLocal {
                route: Authority::Known(route),
            }
            | PointerEdgeLocation::NativeLocalToDesktop { local: route, .. } => route,
            PointerEdgeLocation::Desktop { .. }
            | PointerEdgeLocation::NativeLocal {
                route: Authority::Unknown(_),
            }
            | PointerEdgeLocation::HostLocal { .. } => return Ok(()),
        };
        let binding = route.binding();
        if binding.authority_domain() != self.authority_domain {
            return Err(PointerJournalLedgerError::ForeignNativeLocalRouteBinding {
                lease,
                sequence: edge.sequence(),
                binding,
                expected: self.authority_domain,
                submitted: binding.authority_domain(),
            });
        }
        Ok(())
    }

    fn validate_scroll_scope(
        &self,
        lease: PointerInputLease,
        edge: &PointerEdge,
    ) -> Result<(), PointerJournalLedgerError> {
        let PointerEdgeKind::Scrolled(scroll) = edge.kind() else {
            return Ok(());
        };
        let Authority::Known(endpoint) = scroll.delivery() else {
            return Ok(());
        };
        if endpoint.host().authority_domain() != self.authority_domain {
            return Err(PointerJournalLedgerError::ForeignScrollDeliveryHost {
                lease,
                sequence: edge.sequence(),
                host: endpoint.host(),
            });
        }
        let scope = lease.scope();
        if endpoint.host() != scope.host() || (scope.is_local() && endpoint.binding().is_some()) {
            return Err(PointerJournalLedgerError::ScrollDeliveryScopeMismatch {
                lease,
                sequence: edge.sequence(),
                endpoint,
            });
        }
        if scope.is_local() {
            return Ok(());
        }
        let binding = endpoint.binding().ok_or(
            PointerJournalLedgerError::NativeScrollDeliveryBindingMissing {
                lease,
                sequence: edge.sequence(),
                endpoint,
            },
        )?;
        if let Authority::Known(owner) = edge.delivery_owner()
            && owner != PointerEventDeliveryOwner::Native(binding.window())
        {
            return Err(PointerJournalLedgerError::ScrollDeliveryOwnerMismatch {
                lease,
                sequence: edge.sequence(),
                endpoint,
                owner,
            });
        }
        Ok(())
    }

    fn plan_accepted_edges(
        &self,
        lease: PointerInputLease,
        journal: &PointerEdgeJournal,
    ) -> Result<
        (
            PointerStreamIncarnation,
            BTreeMap<PointerId, ActivePointerStream>,
            JournalPointerAuthority,
            Option<PointerAuthorityCheckpointBoundary>,
            Option<PointerAuthorityCheckpoint>,
            Vec<AcceptedPointerEdge>,
            Option<Duration>,
        ),
        PointerJournalLedgerError,
    > {
        let mut last_stream_incarnation = self.last_stream_incarnation;
        let mut active_streams = self.active_streams.clone();
        let mut authority = self.authority.clone();
        let mut authority_checkpoint_boundary = self.authority_checkpoint_boundary;
        let mut last_checkpoint = self.last_checkpoint.clone();
        let mut accepted_edges = Vec::with_capacity(journal.len());
        let mut last_observed_at = self.active.and_then(|active| active.last_observed_at);

        if let Some(checkpoint) = journal.authority_checkpoint() {
            if authority_checkpoint_boundary.map(PointerAuthorityCheckpointBoundary::watermark)
                != Some(checkpoint.observed_through())
            {
                return Err(
                    PointerJournalLedgerError::AuthorityCheckpointAfterPointerEdges {
                        lease,
                        observed_through: checkpoint.observed_through(),
                    },
                );
            }
            if matches!(
                authority_checkpoint_boundary,
                Some(PointerAuthorityCheckpointBoundary::RecoveryResync(_))
            ) {
                authority.apply_checkpoint(checkpoint);
                if matches!(checkpoint.pointers(), Authority::Known(_)) {
                    authority_checkpoint_boundary = None;
                }
                // Unknown reports keep the recovery opportunity open for fresh facts,
                // including a later complete observation at this same pointer watermark.
                last_checkpoint = None;
            } else if last_checkpoint.as_ref().is_some_and(|retained| {
                retained.observed_through() == checkpoint.observed_through()
            }) {
                if last_checkpoint.as_ref() != Some(checkpoint) {
                    return Err(PointerJournalLedgerError::ConflictingAuthorityCheckpoint {
                        lease,
                        observed_through: checkpoint.observed_through(),
                    });
                }
            } else {
                authority.apply_checkpoint(checkpoint);
                last_checkpoint = Some(checkpoint.clone());
            }
        }

        for edge in journal.edges() {
            if let PointerEdgeKind::Continuation(token) | PointerEdgeKind::CaptureAcquired(token) =
                edge.kind()
                && active_streams.get(&edge.pointer()).map(|stream| stream.id) != Some(token.owner)
            {
                return Err(PointerJournalLedgerError::ContinuationStreamMismatch {
                    sequence: edge.sequence(),
                });
            }
            if let Some(submitted) = edge.metadata().observed_at() {
                if let Some(previous) = last_observed_at
                    && submitted < previous
                {
                    return Err(PointerJournalLedgerError::NonMonotonicTime {
                        sequence: edge.sequence(),
                        previous,
                        submitted,
                    });
                }
                last_observed_at = Some(submitted);
            }
            let metadata = edge.metadata();
            let mut stream = match active_streams.get(&edge.pointer()).copied() {
                Some(stream) => stream,
                None => {
                    last_stream_incarnation = last_stream_incarnation
                        .checked_next()
                        .ok_or(PointerJournalLedgerError::StreamIncarnationExhausted)?;
                    let stream = ActivePointerStream {
                        id: PointerStreamId::new(lease, edge.pointer(), last_stream_incarnation.0),
                        device: metadata.device(),
                    };
                    let _ = active_streams.insert(edge.pointer(), stream);
                    stream
                }
            };
            if metadata.device() != PointerDeviceKind::Unknown {
                if stream.device != PointerDeviceKind::Unknown && stream.device != metadata.device()
                {
                    return Err(PointerJournalLedgerError::DeviceKindChanged {
                        sequence: edge.sequence(),
                        stream: stream.id,
                        expected: stream.device,
                        submitted: metadata.device(),
                    });
                }
                stream.device = metadata.device();
                active_streams.insert(edge.pointer(), stream);
            }
            authority.apply_edge(edge)?;
            let stream_ended = edge.ends_stream();
            let (button_authority_after, capture_authority_for_reduction) =
                authority.edge_authority_after(edge.pointer());
            if matches!(
                edge.kind(),
                PointerEdgeKind::ContactEnded(_) | PointerEdgeKind::StreamEnded
            ) && authority.pointer_has_pressed_buttons(edge.pointer())
            {
                return Err(PointerJournalLedgerError::StreamEndLeavesButtonsPressed {
                    pointer: edge.pointer(),
                    sequence: edge.sequence(),
                });
            }
            if stream_ended {
                authority.retire_stream(edge.pointer());
            }
            let capture_authority_after = authority.edge_authority_after(edge.pointer()).1;
            accepted_edges.push(AcceptedPointerEdge {
                stream: stream.id,
                ticket: PointerEdgeTicket::new(lease, edge.sequence()),
                button_authority_after,
                capture_authority_for_reduction,
                capture_authority_after,
            });

            if stream_ended {
                let _ = active_streams.remove(&edge.pointer());
            }
        }

        if !journal.is_empty() {
            authority_checkpoint_boundary = match authority_checkpoint_boundary {
                Some(PointerAuthorityCheckpointBoundary::RecoveryResync(_)) => Some(
                    PointerAuthorityCheckpointBoundary::RecoveryResync(journal.through()),
                ),
                _ => None,
            };
            last_checkpoint = None;
        }

        Ok((
            last_stream_incarnation,
            active_streams,
            authority,
            authority_checkpoint_boundary,
            last_checkpoint,
            accepted_edges,
            last_observed_at,
        ))
    }
}
