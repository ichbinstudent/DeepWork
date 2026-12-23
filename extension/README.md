# DeepWork Companion Extension (Manifest V3)

The DeepWork Companion extension renders DeepWork's in-tab block page (with the active block name, live unblock countdown, break hint, and custom message or rotating quote) or redirects blocked tabs to your configured `redirect_url` for both **HTTPS** and **HTTP** websites — **without** installing a local root CA or decrypting TLS traffic.

## Security & Architecture

- **Strictly read-only**: The extension communicates with `deepwork-daemon --native-host` over WebExtension Native Messaging (`io.github.ichbinstudent.deepwork`). The native host enforces an explicit read-only allowlist (`ping`, `get_state`, `block_rendered`) and rejects any mutating daemon commands (such as `stop_block`, `unlock`, `set_settings`, or `delete_block`).
- **No TLS decryption**: Navigations are intercepted inside the browser via Manifest V3 `declarativeNetRequest` dynamic rules, with automatic fallback to `webNavigation.onBeforeNavigate` when blocklists exceed browser rule quotas or use multi-allowlist intersections.
- **Fail-safe enforcement**: While the extension is connected and sending heartbeats, `deepwork-daemon` defers browser-policy URL blocklists (`URLBlocklist`/`WebsiteFilter`) so the extension renders DeepWork's block page instead of generic browser error pages, while keeping DoH disabled. If the extension is disabled, uninstalled, or stops heartbeating, `deepwork-daemon` automatically restores full browser enterprise policies, hosts-file blocking, and Linux proxy filtering.

## Installing the Extension

### Chromium-based browsers (Chrome, Edge, Brave)

1. Open `chrome://extensions` (or `edge://extensions` / `brave://extensions`).
2. Enable **Developer mode**.
3. Click **Load unpacked** and select this `extension/` directory.
4. Copy the generated Extension ID.

### Firefox (128+)

1. Copy `extension/manifest.firefox.json` over `manifest.json` in a staging copy of `extension/` (Firefox MV3 uses `background.scripts` and `browser_specific_settings.gecko`).
2. Open `about:debugging#/runtime/this-firefox`.
3. Click **Load Temporary Add-on…** and select the Firefox `manifest.json` (or package as a signed `.xpi` for permanent installation).

## Registering the Native Messaging Host

Native messaging manifests point to `deepwork-native-host.sh` (Linux/macOS) or `deepwork-native-host.cmd` (Windows), which launches `deepwork-daemon --native-host`.

### Linux

1. Install the launcher script:
   ```sh
   sudo install -Dm755 extension/native-messaging/deepwork-native-host.sh /usr/local/lib/deepwork/deepwork-native-host.sh
   ```
2. Copy the manifest template to your browser's native messaging host directory (replace `REPLACE_WITH_EXTENSION_ID` for Chromium):
   - **Chrome**: `~/.config/google-chrome/NativeMessagingHosts/io.github.ichbinstudent.deepwork.json`
   - **Chromium**: `~/.config/chromium/NativeMessagingHosts/io.github.ichbinstudent.deepwork.json`
   - **Brave**: `~/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/io.github.ichbinstudent.deepwork.json`
   - **Edge**: `~/.config/microsoft-edge/NativeMessagingHosts/io.github.ichbinstudent.deepwork.json`
   - **Firefox**: `~/.mozilla/native-messaging-hosts/io.github.ichbinstudent.deepwork.json`

### macOS

1. Install `deepwork-native-host.sh` to `/usr/local/lib/deepwork/deepwork-native-host.sh` (`chmod +x`).
2. Copy the manifest template to:
   - **Chrome**: `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/io.github.ichbinstudent.deepwork.json`
   - **Brave**: `~/Library/Application Support/BraveSoftware/Brave-Browser/NativeMessagingHosts/io.github.ichbinstudent.deepwork.json`
   - **Edge**: `~/Library/Application Support/Microsoft Edge/NativeMessagingHosts/io.github.ichbinstudent.deepwork.json`
   - **Firefox**: `~/Library/Application Support/Mozilla/NativeMessagingHosts/io.github.ichbinstudent.deepwork.json`

### Windows

1. Place `deepwork-native-host.cmd` alongside `deepwork-daemon.exe` and update `"path"` in the manifest JSON to its full Windows path (e.g. `C:\\Program Files\\DeepWork\\deepwork-native-host.cmd`).
2. Register the manifest path in the Windows Registry:
   - **Chrome**: `HKCU\Software\Google\Chrome\NativeMessagingHosts\io.github.ichbinstudent.deepwork`
   - **Edge**: `HKCU\Software\Microsoft\Edge\NativeMessagingHosts\io.github.ichbinstudent.deepwork`
   - **Firefox**: `HKCU\Software\Mozilla\NativeMessagingHosts\io.github.ichbinstudent.deepwork`

## Running Extension Tests

```sh
node --test extension/tests/rules.test.mjs
```
