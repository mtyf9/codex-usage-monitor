//! Read Explorer controls on a separate COM thread; never query UIA on the UI thread.
use std::time::Instant;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Accessibility::*;

/// A failed query is not evidence that Explorer's controls occupy the whole taskbar.
pub struct Snapshot {
    pub taskbar: isize,
    pub bounds: RECT,
    pub scanned_at: Instant,
    pub occupied: Option<Vec<(i32, i32)>>,
    pub query_ok: bool,
}

impl Snapshot {
    pub fn observe(
        previous: Option<Self>,
        taskbar: isize,
        bounds: RECT,
        occupied: Option<Vec<(i32, i32)>>,
        completed_at: Instant,
    ) -> Self {
        if occupied.is_none() {
            if let Some(mut previous) =
                previous.filter(|s| s.taskbar == taskbar && s.bounds == bounds)
            {
                previous.query_ok = false;
                return previous;
            }
        }
        Self {
            taskbar,
            bounds,
            scanned_at: completed_at,
            query_ok: occupied.is_some(),
            occupied,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    AwaitingLayout,
    Ready(i32),
}

/// Fit and shrink on the preferred side only. If Explorer fills that side,
/// retain the readable minimum at the same edge instead of hiding or crossing sides.
pub fn fit_visible(
    left: i32,
    right: i32,
    preferred_width: i32,
    minimum_width: i32,
    desired: i32,
    on_left: bool,
    occupied: &[(i32, i32)],
    padding: i32,
) -> (i32, i32) {
    let midpoint = left + (right - left) / 2;
    let desired_right = desired + preferred_width;
    let (left, right) = if right - left > 1 {
        if on_left {
            (left, midpoint)
        } else {
            (midpoint, right)
        }
    } else {
        (left, right)
    };
    let available = (right - left).max(1);
    let preferred = preferred_width.clamp(1, available);
    let target = |width| {
        if on_left {
            desired
        } else {
            desired_right - width
        }
    };
    if let Some(x) = nearest_gap(left, right, preferred, target(preferred), occupied, padding) {
        return (x, preferred);
    }
    let minimum = minimum_width.clamp(1, preferred);
    // Binary search the largest width that actually fits; includes padding.
    let (mut low, mut high) = (minimum, preferred);
    let mut best = None;
    while low <= high {
        let width = low + (high - low) / 2;
        if let Some(x) = nearest_gap(left, right, width, target(width), occupied, padding) {
            best = Some((x, width));
            low = width + 1;
        } else {
            high = width - 1;
        }
    }
    best.unwrap_or((target(minimum).clamp(left, right - minimum), minimum))
}

/// Return None when UIA has no verified control ranges; the caller retains a visible fallback.
pub fn occupied_ranges(
    automation: &IUIAutomation,
    taskbar: HWND,
    bounds: RECT,
) -> Option<Vec<(i32, i32)>> {
    unsafe {
        let root = automation.ElementFromHandle(taskbar).ok()?;
        let elements = root
            .FindAll(
                TreeScope_Descendants,
                &automation.CreateTrueCondition().ok()?,
            )
            .ok()?;
        let mut ranges = Vec::new();
        for index in 0..elements.Length().ok()? {
            let element = elements.GetElement(index).ok()?;
            let kind = element.CurrentControlType().ok()?;
            if ![
                UIA_ButtonControlTypeId,
                UIA_ListItemControlTypeId,
                UIA_MenuItemControlTypeId,
                UIA_CheckBoxControlTypeId,
                UIA_RadioButtonControlTypeId,
                UIA_EditControlTypeId,
                UIA_HyperlinkControlTypeId,
                UIA_SliderControlTypeId,
                UIA_TabItemControlTypeId,
            ]
            .contains(&kind)
            {
                continue;
            }
            if element.CurrentIsOffscreen().ok()?.as_bool() {
                continue;
            }
            let rect = element.CurrentBoundingRectangle().ok()?;
            if rect.bottom > bounds.top && rect.top < bounds.bottom && rect.right > rect.left {
                ranges.push((rect.left, rect.right));
            }
        }
        // An empty tree can mean Explorer is rebuilding or its provider is unavailable.
        if ranges.is_empty() {
            None
        } else {
            Some(ranges)
        }
    }
}

/// Nearest whole-widget gap to the user's preferred screen x. Bounds are physical pixels.
pub fn nearest_gap(
    left: i32,
    right: i32,
    width: i32,
    desired: i32,
    occupied: &[(i32, i32)],
    padding: i32,
) -> Option<i32> {
    if width <= 0 || right - left < width {
        return None;
    }
    let mut ranges: Vec<_> = occupied
        .iter()
        .filter_map(|&(a, b)| {
            let a = a.saturating_sub(padding).max(left);
            let b = b.saturating_add(padding).min(right);
            (a < b).then_some((a, b))
        })
        .collect();
    ranges.sort_unstable();
    let mut cursor = left;
    let mut candidates = Vec::new();
    for (a, b) in ranges {
        if a - cursor >= width {
            candidates.push(desired.clamp(cursor, a - width));
        }
        cursor = cursor.max(b);
    }
    if right - cursor >= width {
        candidates.push(desired.clamp(cursor, right - width));
    }
    candidates
        .into_iter()
        .min_by_key(|&x| (i64::from(x) - i64::from(desired)).abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crowded_taskbar_shrinks_without_hiding_and_restores_when_space_returns() {
        assert_eq!(
            fit_visible(0, 1000, 200, 32, 700, false, &[(0, 800), (900, 1000)], 4),
            (804, 92)
        );
        assert_eq!(
            fit_visible(0, 1000, 200, 32, 700, false, &[(0, 1000)], 4),
            (868, 32)
        );
        assert_eq!(
            fit_visible(0, 1000, 200, 32, 700, false, &[(0, 500)], 4),
            (700, 200)
        );
        assert_eq!(
            fit_visible(-1080, 0, 200, 32, -200, false, &[(-1080, 0)], 4),
            (-32, 32)
        );
        assert_eq!(fit_visible(0, 16, 200, 32, 0, true, &[(0, 16)], 4), (0, 8));
    }
    #[test]
    fn left_anchor_never_jumps_to_right_when_only_right_has_space() {
        assert_eq!(fit_visible(0, 100, 200, 24, 0, true, &[], 4), (0, 50));
        let busy = [(0, 480)];
        assert_eq!(fit_visible(0, 1000, 200, 24, 0, true, &busy, 4), (0, 24));
        assert_eq!(
            fit_visible(0, 1000, 200, 24, 0, true, &[(60, 480)], 4),
            (0, 56)
        );
        assert_eq!(
            fit_visible(0, 1000, 200, 24, 0, true, &[(240, 480)], 4),
            (0, 200)
        );
        let (x, width) = fit_visible(0, 1000, 200, 24, 800, false, &[(500, 1000)], 4);
        assert_eq!((x, width), (976, 24));
    }
    #[test]
    fn transient_failures_keep_verified_layout_but_never_reuse_another_screen() {
        let bounds = RECT {
            left: 0,
            top: 1000,
            right: 1920,
            bottom: 1080,
        };
        let original = Instant::now() - std::time::Duration::from_secs(60);
        let first = Snapshot::observe(None, 1, bounds, Some(vec![(0, 800)]), original);
        let retry = Snapshot::observe(Some(first), 1, bounds, None, Instant::now());
        assert!(!retry.query_ok);
        assert_eq!(retry.scanned_at, original);
        assert_eq!(
            nearest_gap(0, 1600, 240, 1360, retry.occupied.as_ref().unwrap(), 8),
            Some(1360)
        );
        let changed = Snapshot::observe(Some(retry), 2, bounds, None, Instant::now());
        assert!(changed.occupied.is_none());
        let recovered = Snapshot::observe(
            Some(changed),
            2,
            bounds,
            Some(vec![(0, 1900)]),
            Instant::now(),
        );
        assert!(recovered.query_ok);
        assert_eq!(
            nearest_gap(0, 1920, 240, 1680, recovered.occupied.as_ref().unwrap(), 8),
            None
        );
        let resized = Snapshot::observe(
            Some(recovered),
            2,
            RECT {
                right: 2560,
                ..bounds
            },
            None,
            Instant::now(),
        );
        assert!(resized.occupied.is_none());
    }
    #[test]
    #[ignore = "reads the interactive desktop's Explorer taskbar"]
    fn live_explorer_layout() {
        use windows::Win32::System::Com::*;
        use windows::Win32::UI::HiDpi::*;
        unsafe {
            let old_dpi = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            {
                let automation: IUIAutomation =
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
                let taskbars = crate::native_interop::find_taskbars();
                assert!(!taskbars.is_empty(), "Explorer taskbar unavailable");
                for taskbar in taskbars {
                    let occupied = occupied_ranges(&automation, taskbar.hwnd, taskbar.rect)
                        .expect("Explorer must expose interactive controls for this live check");
                    let gap = nearest_gap(
                        taskbar.rect.left,
                        taskbar.rect.right,
                        240,
                        taskbar.rect.right - 240,
                        &occupied,
                        8,
                    );
                    if let Some(x) = gap {
                        assert!(occupied
                            .iter()
                            .all(|&(a, b)| x + 240 <= a - 8 || x >= b + 8));
                    }
                    println!(
                        "taskbar={:?} controls={} safe_x={gap:?}",
                        taskbar.rect,
                        occupied.len()
                    );
                }
            }
            CoUninitialize();
            SetThreadDpiAwarenessContext(old_dpi);
        }
    }
    #[test]
    fn centered_icons_and_left_start_button_are_avoided() {
        let occupied = [(0, 48), (500, 900), (1300, 1500)];
        assert_eq!(nearest_gap(0, 1300, 240, 700, &occupied, 8), Some(908));
        assert_eq!(nearest_gap(0, 1300, 240, 0, &occupied, 8), Some(56));
    }
    #[test]
    fn full_taskbar_or_oversized_widget_has_no_gap() {
        assert_eq!(nearest_gap(0, 800, 240, 500, &[(0, 700)], 8), None);
        assert_eq!(nearest_gap(0, 200, 240, 0, &[], 8), None);
    }
    #[test]
    fn overlapping_unsorted_controls_and_negative_monitor_coordinates() {
        assert_eq!(
            nearest_gap(
                -1920,
                -200,
                300,
                -700,
                &[(-1000, -500), (-1200, -900), (-2000, -1800)],
                8
            ),
            Some(-1508)
        );
        assert_eq!(
            nearest_gap(0, 1000, 200, 700, &[(400, 600), (200, 500)], 0),
            Some(700)
        );
    }
    #[test]
    fn exact_fit_and_dpi_scaled_padding() {
        assert_eq!(
            nearest_gap(0, 1000, 300, 500, &[(0, 100), (424, 1000)], 12),
            Some(112)
        );
    }
}
