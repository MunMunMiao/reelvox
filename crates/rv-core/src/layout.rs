//! Shell, stage, and track-table layout metrics.

pub const TABLE_HEIGHT_MIN: i32 = 150;
pub const TRACK_ROW_HEIGHT: i32 = 27;
pub const TRACK_HEADER_HEIGHT: i32 = 25;
pub const TOP_BAR_HEIGHT: i32 = 40;
pub const TABS_BAR_HEIGHT: i32 = 34;
pub const MAC_TRAFFIC_LIGHTS_INSET_PX: i32 = 76;

/// Baseline main-window floor (`360 x 260 px`).
pub const MIN_WINDOW_WIDTH: i32 = 360;
pub const MIN_WINDOW_HEIGHT: i32 = 260;

/// Baseline canvas stage floor (`360 x 220 px`, excluding `TOP_BAR_HEIGHT`).
pub const MIN_STAGE_WIDTH: i32 = 360;
pub const MIN_STAGE_HEIGHT: i32 = 220;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_metrics_match_shell_baseline() {
        assert_eq!(TOP_BAR_HEIGHT, 40);
        assert_eq!(TABS_BAR_HEIGHT, 34);
        assert_eq!(TRACK_HEADER_HEIGHT, 25);
        assert_eq!(TRACK_ROW_HEIGHT, 27);
        assert_eq!(MIN_WINDOW_WIDTH, 360);
        assert_eq!(MIN_WINDOW_HEIGHT, 260);
        assert_eq!(MIN_STAGE_WIDTH, 360);
        assert_eq!(MIN_STAGE_HEIGHT, 220);
        assert_eq!(MIN_STAGE_HEIGHT + TOP_BAR_HEIGHT, MIN_WINDOW_HEIGHT);
    }
}
