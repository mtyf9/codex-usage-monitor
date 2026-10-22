//! Bind to a display target, not its position in Explorer's taskbar enumeration.
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};

#[derive(Clone, Debug)]
pub struct DisplayTarget {
    pub key: String,
    pub gdi_name: String,
    pub name: String,
}

fn wide_text(value: &[u16]) -> String {
    String::from_utf16_lossy(&value[..value.iter().position(|&c| c == 0).unwrap_or(value.len())])
}

pub fn active_targets() -> Vec<DisplayTarget> {
    unsafe {
        // Topology may change between buffer sizing and querying. Retry, but never spin.
        for _ in 0..3 {
            let (mut path_count, mut mode_count) = (0, 0);
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
                != ERROR_SUCCESS
            {
                return Vec::new();
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            let result = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            );
            if result == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if result != ERROR_SUCCESS {
                return Vec::new();
            }
            let mut targets = Vec::new();
            for path in paths.iter().take(path_count as usize) {
                let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                        adapterId: path.sourceInfo.adapterId,
                        id: path.sourceInfo.id,
                    },
                    ..Default::default()
                };
                let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                        size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                        adapterId: path.targetInfo.adapterId,
                        id: path.targetInfo.id,
                    },
                    ..Default::default()
                };
                if DisplayConfigGetDeviceInfo(&mut source.header) != 0
                    || DisplayConfigGetDeviceInfo(&mut target.header) != 0
                {
                    continue;
                }
                let key = wide_text(&target.monitorDevicePath);
                if !key.is_empty() {
                    targets.push(DisplayTarget {
                        key,
                        gdi_name: wide_text(&source.viewGdiDeviceName),
                        name: wide_text(&target.monitorFriendlyDeviceName),
                    });
                }
            }
            return targets;
        }
    }
    Vec::new()
}

/// First match the physical target. Accept the old GDI name only for migration.
pub fn selected_index(
    targets: &[DisplayTarget],
    preferred: Option<&str>,
    primary: usize,
    legacy_index: usize,
) -> Option<usize> {
    if targets.is_empty() {
        return None;
    }
    match preferred {
        Some(key) => targets
            .iter()
            .position(|t| t.key.eq_ignore_ascii_case(key))
            .or_else(|| {
                targets
                    .iter()
                    .position(|t| t.gdi_name.eq_ignore_ascii_case(key))
            })
            .or(Some(primary.min(targets.len() - 1))),
        None => Some(legacy_index.min(targets.len() - 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "reads the interactive desktop's connected display devices"]
    fn live_display_keys_match_taskbars_and_survive_reordering() {
        use crate::native_interop;
        let taskbars = native_interop::find_taskbars();
        assert!(!taskbars.is_empty());
        let targets = active_targets();
        assert!(!targets.is_empty(), "QueryDisplayConfig unavailable");
        let mapped = native_interop::taskbar_displays(&taskbars);
        for (i, target) in mapped.iter().enumerate() {
            assert!(!target.key.is_empty());
            assert_ne!(
                target.key, target.gdi_name,
                "must use a physical device path"
            );
            assert!(targets.iter().any(|t| t.key == target.key));
            let mut reversed = mapped.clone();
            reversed.reverse();
            let selected = selected_index(&reversed, Some(&target.key), 0, i).unwrap();
            assert_eq!(reversed[selected].key, target.key);
            println!(
                "{}: {} · {} · physical key matched",
                i + 1,
                target.gdi_name,
                target.name
            );
        }
    }
    fn target(key: &str, gdi: &str) -> DisplayTarget {
        DisplayTarget {
            key: key.into(),
            gdi_name: gdi.into(),
            name: "same model".into(),
        }
    }
    #[test]
    fn physical_selection_survives_reorder_renumber_and_primary_change() {
        let before = [
            target("panel-a", "DISPLAY1"),
            target("panel-b", "DISPLAY2"),
            target("panel-c", "DISPLAY3"),
        ];
        let preferred = before[1].key.clone();
        let after = [target("panel-c", "DISPLAY1"), target("panel-b", "DISPLAY3")];
        assert_eq!(selected_index(&after, Some(&preferred), 0, 0), Some(1));
        let reordered = [after[1].clone(), after[0].clone()];
        assert_eq!(selected_index(&reordered, Some(&preferred), 1, 1), Some(0));
    }
    #[test]
    fn disconnected_target_falls_back_without_overwriting_preference_and_returns() {
        let preferred = "panel-b";
        assert_eq!(
            selected_index(&[target("panel-a", "DISPLAY1")], Some(preferred), 0, 4),
            Some(0)
        );
        assert_eq!(selected_index(&[], Some(preferred), 0, 0), None);
        let reconnected = [
            target("panel-c", "DISPLAY2"),
            target(preferred, "DISPLAY5"),
            target("panel-a", "DISPLAY1"),
        ];
        assert_eq!(selected_index(&reconnected, Some(preferred), 2, 0), Some(1));
        // The choice made from an open menu is its key, even if menu indices change.
        assert_eq!(selected_index(&reconnected, Some("panel-a"), 0, 0), Some(2));
    }
    #[test]
    fn legacy_and_case_insensitive_keys_migrate_without_using_a_model_name() {
        let targets = [target("panel-a", "DISPLAY1"), target("panel-b", "DISPLAY2")];
        assert_eq!(selected_index(&targets, Some("display2"), 0, 0), Some(1));
        assert_eq!(selected_index(&targets, Some("PANEL-B"), 0, 0), Some(1));
        assert_eq!(selected_index(&targets, None, 0, 9), Some(1));
    }
}
