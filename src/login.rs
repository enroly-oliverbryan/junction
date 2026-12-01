//! Launch at login: the "Open at Login" item in the app menu, backed by `SMAppService.mainApp`,
//! so Junction shows by name in System Settings > General > Login Items. Only a bundled build
//! (`scripts/install-app`) can register; `cargo run` gets no menu item.

use rune::{AppHandle, MenuItem};

use crate::State;

/// Whether this process runs from a `.app` bundle.
pub fn bundled() -> bool {
    std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
}

/// The menu item, checked while Junction opens at login. Picking it flips that and rebuilds the
/// item so the check follows.
pub fn menu_item(handle: AppHandle<State>) -> MenuItem<State> {
    let h = handle.clone();
    MenuItem::with_action("Open at Login", move |_: &mut State, _| {
        if let Err(e) = set_enabled(!enabled()) {
            crate::log::error(format_args!("open at login: {e}"));
        }
        if let Err(e) = h.set_menu(crate::menu(h.clone())) {
            crate::log::error(format_args!("menu: {e:?}"));
        }
    })
    .id("open-at-login")
    .checked(enabled())
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod imp {
    use objc2_service_management::{SMAppService, SMAppServiceStatus};

    pub fn enabled() -> bool {
        // SAFETY: plain ServiceManagement class/instance calls with no arguments.
        unsafe { SMAppService::mainAppService().status() == SMAppServiceStatus::Enabled }
    }

    pub fn set_enabled(on: bool) -> Result<(), String> {
        // SAFETY: as above; register/unregister report failure through the returned NSError.
        unsafe {
            let service = SMAppService::mainAppService();
            let result = if on { service.registerAndReturnError() } else { service.unregisterAndReturnError() };
            if on && service.status() == SMAppServiceStatus::RequiresApproval {
                // Turned off in System Settings: only the user can turn it back on there.
                SMAppService::openSystemSettingsLoginItems();
            }
            result.map_err(|e| e.localizedDescription().to_string())
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn enabled() -> bool {
        false
    }

    pub fn set_enabled(_: bool) -> Result<(), String> {
        Err("launch at login is macOS only".into())
    }
}

pub use imp::{enabled, set_enabled};
