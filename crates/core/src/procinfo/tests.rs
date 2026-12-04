use super::*;

#[test]
fn cgroup_ids() {
    let flatpak = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-com.discordapp.Discord-1234.scope";
    assert_eq!(
        app_id_from_cgroup(flatpak).as_deref(),
        Some("com.discordapp.Discord")
    );
    let gnome = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-google\\x2dchrome-5678.scope";
    assert_eq!(app_id_from_cgroup(gnome).as_deref(), Some("google-chrome"));
    let kde = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.kde.dolphin@0a1b.service";
    assert_eq!(app_id_from_cgroup(kde).as_deref(), Some("org.kde.dolphin"));
    let kde_scope = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-firefox-a3f8c2910b4e4c7d91e2f3a4b5c6d7e8.scope";
    assert_eq!(app_id_from_cgroup(kde_scope).as_deref(), Some("firefox"));
    let kde_uuid = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-kde-org.kde.kate-a1b2c3d4-e5f6-4789-a0b1-c2d3e4f56789.scope";
    assert_eq!(
        app_id_from_cgroup(kde_uuid).as_deref(),
        Some("org.kde.kate")
    );
    let gnome_autostart = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-org.gnome.SettingsDaemon.XSettings@autostart.service";
    assert_eq!(
        app_id_from_cgroup(gnome_autostart).as_deref(),
        Some("org.gnome.SettingsDaemon.XSettings")
    );
    let snap = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/snap.firefox.firefox-1f2e.scope";
    assert_eq!(app_id_from_cgroup(snap).as_deref(), Some("firefox_firefox"));
    let snap_uuid = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/snap.code.code.a1b2c3d4-e5f6-4789-a0b1-c2d3e4f56789.scope";
    assert_eq!(app_id_from_cgroup(snap_uuid).as_deref(), Some("code_code"));
    assert_eq!(app_id_from_cgroup("0::/system.slice/sshd.service"), None);
}

#[test]
fn start_menu_entries() {
    let rules = |target: &str, arguments: &str, id: &str| {
        start_menu_rules(target, arguments, id).map(|r| r.join(","))
    };
    let some = |s: &str| Some(s.to_string());
    assert_eq!(
        rules(r"C:\Program Files\Steam\steam.exe", "", "Valve.Steam"),
        some("steam")
    );
    assert_eq!(
        rules(
            r"C:\Users\a\AppData\Local\Discord\Update.exe",
            "--processStart Discord.exe",
            "com.squirrel.Discord.Discord"
        ),
        some("Discord")
    );
    assert_eq!(
        rules("", "", "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
        some("SpotifyAB.SpotifyMusic_zpdnekdrzrea0")
    );
    assert_eq!(
        rules(r"D:\Games\X\Launcher.EXE", "", "x"),
        some(r"D:\Games\X\Launcher.EXE")
    );
    for none in [
        r"C:\App\unins000.exe",
        r"C:\App\Uninstall App.exe",
        r"C:\App\Update.exe",
        r"C:\App\readme.txt",
        r"C:\Chrome\chrome_proxy.exe",
        r"C:\Python\pythonw.exe",
        r"C:\DeepWork\deepwork.exe",
        "https://example.com/",
    ] {
        assert_eq!(rules(none, "", ""), None, "{none}");
    }
    for shell in [
        "MicrosoftWindows.Client.CBS_cw5n1h2txyewy!WebExperienceHost",
        "Microsoft.Windows.SecHealthUI_cw5n1h2txyewy!SecHealthUI",
    ] {
        assert_eq!(rules("", "", shell), None, "{shell}");
    }
    assert_eq!(
        rules("", "", "Microsoft.Windows.Photos_8wekyb3d8bbwe!App"),
        some("Microsoft.Windows.Photos_8wekyb3d8bbwe")
    );
    assert_eq!(rules("", "", "Microsoft.Windows.Explorer"), None);
    assert_eq!(rules("", "", r"{GUID}\a_b.exe"), None);
}

#[test]
fn app_units() {
    let unit = |path: &str| app_unit_from_cgroup(path).map(str::to_string);
    let base = "0::/user.slice/user-1000.slice/user@1000.service";
    assert_eq!(
        unit(&format!("{base}/app.slice/app-gnome-firefox-20.scope")).as_deref(),
        Some("app-gnome-firefox-20.scope")
    );
    assert_eq!(
        unit(&format!(
            "{base}/app.slice/app-org.kde.konsole@0a1b.service"
        ))
        .as_deref(),
        Some("app-org.kde.konsole@0a1b.service")
    );
    assert_eq!(
        unit(&format!("{base}/app.slice/snap.firefox.firefox-1f2e.scope")).as_deref(),
        Some("snap.firefox.firefox-1f2e.scope")
    );
    assert_eq!(
        unit(&format!(
            "{base}/session.slice/org.gnome.Shell@user.service"
        )),
        None
    );
    assert_eq!(
        unit(&format!("{base}/app.slice/xdg-desktop-portal.service")),
        None
    );
    assert_eq!(unit(&format!("{base}/app.slice")), None);
    assert_eq!(unit("0::/system.slice/sshd.service"), None);
}
