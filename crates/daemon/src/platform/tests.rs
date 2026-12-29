use super::*;

impl Options {
    /// Everything stays below `root`.
    pub(crate) fn test(root: &std::path::Path) -> Self {
        Self {
            root: root.into(),
            state_dir: root.join("state"),
            sandbox: true,
            keep_apps: false,
            force_net: false,
            filter_uid_min: 1000,
            filter_ports: (0, 0),
        }
    }
}

impl Platform {
    /// A platform that has only `system`.
    pub(crate) fn test(system: impl System + 'static) -> Self {
        Self {
            os: "test",
            system: Box::new(system),
            browsers: None,
            processes: None,
            windows: None,
            net: None,
            admin: None,
        }
    }
}

#[test]
fn capabilities_follow_the_pieces() {
    let opts = Options {
        root: "/nonexistent".into(),
        state_dir: "/nonexistent/state".into(),
        sandbox: true,
        keep_apps: false,
        force_net: false,
        filter_uid_min: DEFAULT_UID_MIN,
        filter_ports: (41443, 41080),
    };
    let caps = unsupported(&opts).capabilities();
    assert!(caps.websites);
    assert!(!caps.apps && !caps.freeze && !caps.hardcore && !caps.https_filter);
    let native = native(&opts).capabilities();
    assert!(native.websites);
    #[cfg(windows)]
    {
        assert!(native.freeze);
        assert!(native.restart_lock);
    }
}
