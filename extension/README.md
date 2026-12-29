# DeepWork Companion Extension (Manifest V3)

The DeepWork Companion extension renders DeepWork's in-tab block page (with the active block name, live unblock countdown, break hint, and custom message or rotating quote) or redirects blocked tabs to your configured `redirect_url` for both **HTTPS** and **HTTP** websites — **without** installing a local root CA or decrypting TLS traffic.

## Security & Architecture

- **Strictly read-only**: The extension communicates with `deepwork-daemon --native-host` over WebExtension Native Messaging (`io.github.ichbinstudent.deepwork`). The native host enforces an explicit read-only allowlist (`ping`, `get_state`, `block_rendered`) and rejects any mutating daemon commands (such as `stop_block`, `unlock`, `set_settings`, or `delete_block`).
- **No TLS decryption**: The browser reports each page that a tab opens (`webNavigation.onBeforeNavigate`), and the extension shows its own page instead of a blocked one. In Firefox, Manifest V3 `declarativeNetRequest` rules stop the blocked page as well.
- **No access to websites in Chrome, Edge and Brave**: There, DeepWork's browser policy does the blocking, so the extension can't read or change any page.
- **Fail-safe enforcement**: In Chrome, Edge and Brave the browser policy (`URLBlocklist`) stays on, so private windows and browsers without the extension are blocked as before; the extension replaces the browser's own message with DeepWork's page. In Firefox, `deepwork-daemon` takes `WebsiteFilter` out while the extension is connected and restores it when the extension is disabled, removed or stops sending heartbeats. DoH stays disabled in all of them.

## Installing the Extension

- **Chrome, Chromium, Edge, Brave, Vivaldi**: add it from the
  [Chrome Web Store](https://chromewebstore.google.com/detail/affbhkbblidmmbokjacjjbeglikdnmmf). Edge asks
  you first to allow extensions from other stores. On Windows, Chrome and Brave add it by themselves,
  unless you turn that off when you install DeepWork.
- **Firefox (142+)**: add it from
  [Firefox Add-ons](https://addons.mozilla.org/firefox/addon/deepwork-companion/).

It connects to DeepWork without any setup, and the browser keeps it up to date. In the app, *Settings →
Block page → Set Up* has both addresses and shows whether the extension is connected.

### From DeepWork's Folder

DeepWork also comes with the extension, for development and for computers that can't open the stores:

- **Chrome, Chromium, Edge, Brave, Vivaldi**: open `chrome://extensions`, turn on **Developer mode**, choose
  **Load unpacked** and select the folder `browser-extension`. The extension's ID is always
  `affbhkbblidmmbokjacjjbeglikdnmmf`, as in the store.
- **Firefox (142+)**: open `about:debugging#/runtime/this-firefox`, choose **Load Temporary Add-on** and
  select `manifest.json` in the folder `browser-extension-firefox`. Firefox removes the extension when it's
  closed; only the one from Firefox Add-ons stays.

After an update of DeepWork, restart the browser, or reload the extension on the browser's page for
extensions. Until then the browser keeps the old one.

The folders are in `C:\Program Files\DeepWork` on Windows, in `/usr/share/deepwork` with the Linux packages
and in `/usr/local/share/deepwork` after `install.sh`. [STORE.md](STORE.md) has what the stores need.

Firefox takes any file you select as a sign to load `manifest.json` from the same folder. That's why it
has a folder of its own: `manifest.firefox.json` is the `manifest.json` there.

## The Connection to the Service

Browsers start `deepwork-daemon --native-host` through a small script, `deepwork-native-host.sh` (Linux) or
`deepwork-native-host.cmd` (Windows). They find it in a *native messaging host manifest* called
`io.github.ichbinstudent.deepwork`:

- **Linux**: `packaging/linux/install-extension.sh` puts links to the manifests into
  `native-messaging-hosts` in `/etc/opt/chrome`, `/etc/chromium`, `/etc/opt/edge` and `/usr/lib/mozilla`
  (`/usr/lib64/mozilla` on Fedora). Brave and Vivaldi use Chrome's or Chromium's.
- **Windows**: the installer registers them under `HKLM\Software\<browser>\NativeMessagingHosts`.
- **macOS** (not supported yet): copy the templates from `native-messaging/` to `NativeMessagingHosts` in
  the browser's folder in `~/Library/Application Support`, and the script to `/usr/local/lib/deepwork`.

## Running Extension Tests

```sh
node --test extension/tests/*.test.mjs
```
