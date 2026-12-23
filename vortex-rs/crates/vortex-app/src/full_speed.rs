//! Keeping the app at full speed while it works. macOS gives an app whose
//! window is covered the lowest priority ("App Nap"): a collection's downloads
//! and installs then crawl, or stop while other programs keep the Mac busy.
//! Saying that something the user started is under way prevents that. The Mac
//! may still go to sleep. Elsewhere there is nothing to do.

/// Held by the main view, which reports each tick whether work runs.
#[derive(Default)]
pub struct FullSpeed {
    #[cfg(target_os = "macos")]
    activity: Option<mac::Activity>,
}

impl FullSpeed {
    #[cfg(target_os = "macos")]
    pub fn set(&mut self, working: bool) {
        if working != self.activity.is_some() {
            self.activity = working.then(mac::Activity::begin);
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn set(&mut self, _working: bool) {}
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_foundation::{NSActivityOptions, NSObjectProtocol, NSProcessInfo, NSString};

    /// Work macOS knows about, until it is dropped.
    pub struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);

    impl Activity {
        pub fn begin() -> Self {
            let reason = NSString::from_str("Downloading and installing mods");
            // The first alone still ranks the app below everything on screen:
            // on a busy Mac it got a quarter of the work done.
            let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep | NSActivityOptions::LatencyCritical;
            Self(NSProcessInfo::processInfo().beginActivityWithOptions_reason(options, &reason))
        }
    }

    impl Drop for Activity {
        fn drop(&mut self) {
            // SAFETY: the token `begin` got, given back once.
            unsafe { NSProcessInfo::processInfo().endActivity(&self.0) }
        }
    }
}
