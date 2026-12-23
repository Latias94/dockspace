/// Localizable action labels, drag hints and placeholders for dock chrome.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DockLabels {
    /// Pin Tab.
    pub pin_tab: String,
    /// Unpin Tab.
    pub unpin_tab: String,
    /// Split Right.
    pub split_right: String,
    /// Split Down.
    pub split_down: String,
    /// Zoom.
    pub zoom: String,
    /// Unzoom.
    pub unzoom: String,
    /// Float Panel.
    pub float_panel: String,
    /// Pop Out.
    pub pop_out: String,
    /// Dock Back.
    pub dock_back: String,
    /// Close.
    pub close: String,
    /// Close Others.
    pub close_others: String,
    /// Close Tabs to the Right.
    pub close_to_right: String,
    /// Close All.
    pub close_all: String,
    /// Collapse Drawer.
    pub collapse_drawer: String,
    /// Expand Drawer.
    pub expand_drawer: String,
    /// Switch to Island.
    pub switch_to_island: String,
    /// Switch to Docked.
    pub switch_to_docked: String,
    /// Hold Shift to float.
    pub hold_shift_to_float: String,
    /// Hold Shift to dock.
    pub hold_shift_to_dock: String,
    /// Release Shift to float.
    pub release_shift_to_float: String,
    /// Release to float.
    pub release_to_float: String,
    /// Release to pop out.
    pub release_to_pop_out: String,
    /// Hold Alt to redock.
    pub alt_to_redock: String,
    /// Drop not allowed.
    pub drop_rejected: String,
    /// Drop panels here.
    pub empty_central: String,
    /// Dragging panel out.
    pub dragging_out: String,
    /// Panel unavailable.
    pub missing_panel: String,
}

impl Default for DockLabels {
    fn default() -> Self {
        Self {
            pin_tab: "Pin Tab".into(),
            unpin_tab: "Unpin Tab".into(),
            split_right: "Split Right".into(),
            split_down: "Split Down".into(),
            zoom: "Zoom".into(),
            unzoom: "Unzoom".into(),
            float_panel: "Float Panel".into(),
            pop_out: "Pop Out".into(),
            dock_back: "Dock Back".into(),
            close: "Close".into(),
            close_others: "Close Others".into(),
            close_to_right: "Close Tabs to the Right".into(),
            close_all: "Close All".into(),
            collapse_drawer: "Collapse Drawer".into(),
            expand_drawer: "Expand Drawer".into(),
            switch_to_island: "Switch to Island".into(),
            switch_to_docked: "Switch to Docked".into(),
            hold_shift_to_float: "Hold Shift to float".into(),
            hold_shift_to_dock: "Hold Shift to dock".into(),
            release_shift_to_float: "Release Shift to float".into(),
            release_to_float: "Release to float".into(),
            release_to_pop_out: "Release to pop out".into(),
            alt_to_redock: "Hold Alt to redock".into(),
            drop_rejected: "Drop not allowed".into(),
            empty_central: "Drop panels here".into(),
            dragging_out: "Dragging panel out".into(),
            missing_panel: "Panel unavailable".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DockLabels;

    #[test]
    fn english_defaults_are_distinct_and_can_be_overridden_independently() {
        let labels = DockLabels::default();
        let values = [
            &labels.pin_tab,
            &labels.unpin_tab,
            &labels.split_right,
            &labels.split_down,
            &labels.zoom,
            &labels.unzoom,
            &labels.float_panel,
            &labels.pop_out,
            &labels.dock_back,
            &labels.close,
            &labels.close_others,
            &labels.close_to_right,
            &labels.close_all,
            &labels.collapse_drawer,
            &labels.expand_drawer,
            &labels.switch_to_island,
            &labels.switch_to_docked,
            &labels.hold_shift_to_float,
            &labels.hold_shift_to_dock,
            &labels.release_shift_to_float,
            &labels.release_to_float,
            &labels.release_to_pop_out,
            &labels.alt_to_redock,
            &labels.drop_rejected,
            &labels.empty_central,
            &labels.dragging_out,
            &labels.missing_panel,
        ];
        for (index, value) in values.iter().enumerate() {
            assert_ne!(value.trim(), "");
            assert!(!values[..index].contains(value));
        }
        let mut custom = labels.clone();
        custom.close = "Fermer".into();
        assert_eq!(labels.close, "Close");
        assert_eq!(custom.close_all, labels.close_all);
        assert_ne!(custom, labels);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn localized_labels_round_trip() {
        let labels = DockLabels {
            split_down: "Dividir abajo".into(),
            release_to_float: "Relâcher pour détacher".into(),
            missing_panel: "Nicht verfügbar".into(),
            ..DockLabels::default()
        };
        let encoded = serde_json::to_string(&labels).unwrap();
        assert_eq!(
            serde_json::from_str::<DockLabels>(&encoded).unwrap(),
            labels
        );
    }
}
