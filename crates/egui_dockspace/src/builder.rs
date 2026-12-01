//! Construction of the egui docking facade.

use std::{fmt::Debug, hash::Hash};

use dockspace::model::DockspaceLayout;
#[cfg(feature = "motion")]
use dockspace::motion::{MotionPreference, MotionSettings};
use dockspace::policy::DockPolicy;
#[cfg(feature = "serde")]
use dockspace::runtime::persistence::{DockspaceDocumentBootstrap, DockspaceDocumentId};
use egui::Id;

use crate::DockInputConfig;
use crate::error::DockspaceError;
use crate::facade::Dockspace;
use crate::style::DockStyle;

/// Builder for one authoritative egui docking workspace.
#[must_use = "call build() to validate the configuration and create the docking workspace"]
pub struct DockspaceBuilder<Source = DockspaceLayout> {
    id: Id,
    source: Source,
    policy: DockPolicy,
    style: DockStyle,
    input: DockInputConfig,
    #[cfg(feature = "motion")]
    motion_settings: MotionSettings,
    #[cfg(feature = "motion")]
    motion_preference: MotionPreference,
    #[cfg(feature = "serde")]
    document: Option<DockspaceDocumentBootstrap>,
}

impl DockspaceBuilder {
    /// Starts a builder with a stable egui identity and product layout.
    pub fn new(id_salt: impl Hash + Debug, layout: DockspaceLayout) -> Self {
        Self::with_source(id_salt, layout)
    }

    /// Starts a builder that will strictly restore a complete JSON document.
    ///
    /// The bytes and recognizer are used during `build()`. The recognizer must
    /// accept every stored application key, including closed historical panes.
    /// Numeric item identities and document lineage come from the document.
    #[cfg(feature = "serde")]
    #[cfg_attr(docsrs, doc(cfg(feature = "serde")))]
    pub fn from_document_json<F>(
        id_salt: impl Hash + Debug,
        bytes: &[u8],
        recognize_external_item: F,
    ) -> DockspaceBuilder<(&[u8], F)>
    where
        F: Fn(DockspaceDocumentId, &str) -> bool,
    {
        DockspaceBuilder::with_source(id_salt, (bytes, recognize_external_item))
    }

    /// Binds the product layout to one session-owned document lineage.
    ///
    /// Every item in the layout must have been allocated through `bootstrap`.
    #[cfg(feature = "serde")]
    #[cfg_attr(docsrs, doc(cfg(feature = "serde")))]
    #[must_use]
    pub fn persistence(mut self, bootstrap: DockspaceDocumentBootstrap) -> Self {
        self.document = Some(bootstrap);
        self
    }

    /// Validates all construction inputs and creates the facade.
    ///
    /// # Errors
    ///
    /// Returns [`DockspaceError`] when style or layout validation fails.
    pub fn build(self) -> Result<Dockspace, DockspaceError> {
        self.build_with(|builder| {
            #[cfg(feature = "serde")]
            if let Some(document) = builder.document {
                return Dockspace::from_persistent_layout_parts(
                    builder.id,
                    builder.source,
                    builder.policy,
                    builder.style,
                    document,
                );
            }
            Dockspace::from_layout_parts(builder.id, builder.source, builder.policy, builder.style)
        })
    }
}

#[cfg(feature = "serde")]
#[cfg_attr(docsrs, doc(cfg(feature = "serde")))]
impl<F> DockspaceBuilder<(&[u8], F)>
where
    F: Fn(DockspaceDocumentId, &str) -> bool,
{
    /// Restores the complete document and applies the configured facade options.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid style, malformed or unsupported JSON, rejected
    /// pane identities, or a document that cannot initialize the core.
    pub fn build(self) -> Result<Dockspace, DockspaceError> {
        self.build_with(|builder| {
            let (bytes, recognize_external_item) = builder.source;
            Dockspace::from_document_json_parts(
                || builder.id,
                bytes,
                builder.policy,
                builder.style,
                recognize_external_item,
            )
        })
    }
}

impl<Source> DockspaceBuilder<Source> {
    fn with_source(id_salt: impl Hash + Debug, source: Source) -> Self {
        Self {
            id: Id::unique(("egui_dockspace", id_salt)),
            source,
            policy: DockPolicy::default(),
            style: DockStyle::default(),
            input: DockInputConfig::default(),
            #[cfg(feature = "motion")]
            motion_settings: MotionSettings::default(),
            #[cfg(feature = "motion")]
            motion_preference: MotionPreference::Unknown,
            #[cfg(feature = "serde")]
            document: None,
        }
    }

    /// Replaces the complete application docking policy.
    #[must_use]
    pub fn policy(mut self, policy: DockPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Replaces fixed renderer geometry and egui-relative visual overrides.
    #[must_use]
    pub fn style(mut self, style: DockStyle) -> Self {
        self.style = style;
        self
    }

    /// Replaces docking activation and gesture-cancellation bindings.
    #[must_use]
    pub fn input(mut self, input: DockInputConfig) -> Self {
        self.input = input;
        self
    }

    /// Sets the initial runtime motion settings.
    #[cfg(feature = "motion")]
    #[cfg_attr(docsrs, doc(cfg(feature = "motion")))]
    #[must_use]
    pub fn motion_settings(mut self, settings: MotionSettings) -> Self {
        self.motion_settings = settings;
        self
    }

    /// Supplies the application-observed initial motion preference.
    #[cfg(feature = "motion")]
    #[cfg_attr(docsrs, doc(cfg(feature = "motion")))]
    #[must_use]
    pub fn motion_preference(mut self, preference: MotionPreference) -> Self {
        self.motion_preference = preference;
        self
    }

    fn build_with(
        self,
        initialize: impl FnOnce(Self) -> Result<Dockspace, DockspaceError>,
    ) -> Result<Dockspace, DockspaceError> {
        let input = self.input;
        #[cfg(feature = "motion")]
        let (motion_settings, motion_preference) = (self.motion_settings, self.motion_preference);
        let mut dockspace = initialize(self)?;
        dockspace.set_input(input);
        #[cfg(feature = "motion")]
        {
            dockspace.set_motion_settings(motion_settings);
            dockspace.set_motion_preference(motion_preference);
        }
        Ok(dockspace)
    }
}
