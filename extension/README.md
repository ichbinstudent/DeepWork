# DeepWork Companion Extension (Manifest V3)

The DeepWork Companion extension renders DeepWork's in-tab block page (with the active block name, live unblock countdown, break hint, and custom message or rotating quote) or redirects blocked tabs to your configured `redirect_url` for both **HTTPS** and **HTTP** websites — **without** installing a local root CA or decrypting TLS traffic.

## Security & Architecture

- **Strictly read-only**: The extension communicates with `deepwork-daemon --native-host` over WebExtension Native Messaging (`io.github.ichbinstudent.deepwork`). The native host enforces an explicit read-only allowlist (`ping`, `get_state`, `block_rendered`) and rejects any mutating daemon commands (such as `stop_block`, `unlock`, `set_settings`, or `delete_block`).
- **No TLS decryption**: The browser reports each page that a tab opens (`webNavigation.onBeforeNavigate`), and the extension shows its own page instead of a blocked one. In Firefox, Manifest V3 `declarativeNetRequest` rules stop the blocked page as well.
- **No access to websites in Chrome, Edge and Brave**: There, DeepWork's browser policy does the blocking, so the extension can't read or change any page.
- **Fail-safe enforcement**: In Chrome, Edge and Brave the browser policy (`URLBlocklist`) stays on, so private windows and browsers without the extension are blocked as before; the extension replaces the browser's own message with DeepWork's page. In Firefox, `deepwork-daemon` takes `WebsiteFilter` out while the extension is connected and restores it when the extension is disabled, removed or stops sending heartbeats. DoH stays disabled in all of them.

## Installing the Extension

### Recommended: Set up from DeepWork Settings

1. Open the DeepWork desktop app and go to **Settings → Block page**.
2. Click **Set up** on the **Browser extension** row.
3. Click **Open folder** to open the bundled extension directory, load it in your browser, and click **Pair browsers** to register per-user native messaging manifests automatically (no `sudo`, manual JSON edits, or Windows Registry edits required).

### Windows, with DeepWork installed

The installer includes the extension for Chrome, Edge and Brave and registers its connection to the
service. Chrome and Brave only add extensions from the Chrome Web Store by themselves, so until this
one is published ([listing](STORE.md)), load it by hand as described below, from
`C:\Program Files\DeepWork\browser-extension`.

### Chromium-based browsers (Chrome, Edge, Brave)

1. Open `chrome://extensions` (or `edge://extensions` / `brave://extensions`).
2. Enable **Developer mode**.
3. Click **Load unpacked** and select this `extension/` directory. Its ID is always
   `affbhkbblidmmbokjacjjbeglikdnmmf`.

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
2. Copy the manifest template to your browser's native messaging host directory:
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

The installer does this. By hand:

1. Place `deepwork-native-host.cmd` alongside `deepwork-daemon.exe` and update `"path"` in the manifest JSON to its full Windows path (e.g. `C:\\Program Files\\DeepWork\\deepwork-native-host.cmd`).
2. Register the manifest path in the Windows Registry:
   - **Chrome**: `HKCU\Software\Google\Chrome\NativeMessagingHosts\io.github.ichbinstudent.deepwork`
   - **Edge**: `HKCU\Software\Microsoft\Edge\NativeMessagingHosts\io.github.ichbinstudent.deepwork`
   - **Firefox**: `HKCU\Software\Mozilla\NativeMessagingHosts\io.github.ichbinstudent.deepwork`

## Running Extension Tests

```sh
node --test extension/tests/rules.test.mjs
```
