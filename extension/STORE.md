# Store listing

What the Chrome Web Store, Microsoft Edge Add-ons and [Firefox Add-ons](#firefox-add-ons) ask for.
The extension is in two of them:

- [Chrome Web Store](https://chromewebstore.google.com/detail/affbhkbblidmmbokjacjjbeglikdnmmf), also for
  Edge, Brave, and Vivaldi
- [Firefox Add-ons](https://addons.mozilla.org/firefox/addon/deepwork-companion/)

`./.github/scripts/package-extension.ps1` builds and validates the packages to upload:
`dist/deepwork-extension-<version>.zip` for Chrome and Edge, and
`dist/deepwork-extension-firefox-<version>.zip` for Firefox. CI (`browser-extension` artifact) and
the Release workflow (`.github/workflows/release.yml`) also build these ZIPs automatically.

The Chrome Web Store gave the extension the ID `affbhkbblidmmbokjacjjbeglikdnmmf`. `key` in
`manifest.json` is its public key (*Package → View public key*), so that a copy loaded by hand gets
the same ID. The uploaded package leaves `key` out.

`StoreExtension` in `windows/deepwork.iss` has the ID, too: the installer makes Chrome and Brave add the
extension from the store by themselves. The extension tests check that the IDs match.

Edge can add it from the Chrome Web Store. A listing in Microsoft Edge Add-ons would get another ID,
which would have to be added to `allowed_origins` as well.

## A new version

Browsers get the extension from the stores, not from DeepWork. So send a new version to both stores
**before** the release of DeepWork that needs it, and publish that release once the stores have it. It
has to work with the DeepWork that people have until then. Reviews take up to a few days.

A version number can only be used once. Raise `version` in both manifests, take the packages from the
`browser-extension` artifact of CI on `main`, and compare the [texts](#texts) and the
[permissions](#permissions) with what the stores have.

- [Chrome Web Store](https://chrome.google.com/webstore/devconsole): *Package → Upload new package*,
  then *Store listing* and *Privacy*, then *Submit for review*.
- [Firefox Add-ons](https://addons.mozilla.org/developers/addons): *Upload New Version*. The texts are
  under *Edit Product Page*.

## Texts

- **Name**: DeepWork Companion
- **Category**: Workflow & Planning
- **Language**: English
- **Summary**: from `manifest.json`
- **Privacy policy**: <https://github.com/ichbinstudent/DeepWork/blob/main/docs/PRIVACY.md>
- **Description**:

  > DeepWork blocks distracting websites and apps while you work. This companion shows DeepWork's own
  > page when you open a blocked site, with the time left, your own message, or a redirect to a page
  > of your choice.
  >
  > If you work with DeepWork's Focus Coach, the companion also tells it which website you are on, so
  > that the coach notices when you drift away from your goal. It does that only while a session with
  > the coach runs.
  >
  > The extension needs the free DeepWork app for Windows or Linux and does nothing without it. You
  > create, start and stop blocks in the app.
  >
  > To do this, it compares the addresses of the pages you open with your blocks and tells the DeepWork
  > app on your computer which blocked site it replaced, and during a session with the coach, the
  > address and the title of the page in front. It keeps no history and sends nothing over the network.
  > DeepWork is open source: https://github.com/ichbinstudent/DeepWork

- **Single purpose**: Keep the user from distracting websites together with the DeepWork app: show its
  block page in place of websites that the user blocks there, and tell its Focus Coach during a session
  which page is in front.

## Permissions

| Permission | Why |
|---|---|
| `webNavigation` | Notices when a tab opens a website that the user blocks in the DeepWork app, to show the block page there instead. |
| `nativeMessaging` | Gets the list of blocked websites from the DeepWork app on the same computer, and tells it which blocked site was replaced. The extension uses no server. |
| `alarms` | Asks the app for the current blocks every 30 seconds, so that blocks start and end on time while the extension is idle. |
| `tabs` | Reads the address and the title of the active tab **only** while the user runs a Focus Coach session in the DeepWork app, so that the app on the same computer notices when they drift away from their goal. Closes a tab when the user chooses *Park & close* there, and tells open block pages when the block ends. |

The extension asks for no access to websites (`host_permissions`): the browser's policy blocks them,
and showing another page in a tab needs no access. Asking for it would mean a longer review, and
"Read and change all your data on all websites" when somebody installs it. Only the Firefox version
has it, because there the extension does the blocking.

- **Remote code**: no
- **Test instructions**:

  > Needs the free DeepWork app, no account. 1. Install it from
  > https://github.com/ichbinstudent/DeepWork/releases and restart the browser. 2. In the app, create a
  > block with the website example.com and start it. 3. Open https://example.com: DeepWork's page appears
  > instead. The "tabs" permission is for Focus Coach (DeepWork 0.7.0 and newer): start a session on the
  > app's Coach page, open youtube.com, and the app asks about it after a while.

- **Data usage**: tick *Web history*, nothing else. Google also counts data that never leaves the
  computer: the extension checks addresses and passes the name of a blocked site to the app. All three
  statements below the list are true.

## Firefox Add-ons

Firefox only keeps an extension that Mozilla has signed. Sending it to
[addons.mozilla.org](https://addons.mozilla.org/developers/addon/submit/distribution) gets it signed, and
listing it there also lets Firefox update it by itself.

1. Sign in with the Mozilla account of the listing and choose *Upload New Version*.
2. Upload `deepwork-extension-firefox-<version>.zip` and tick **Firefox** only, not Android.
3. *Do you use a code generator, minifier or bundler?* **No**. The package contains the source as it is.
4. Fill in the notes to the reviewer, send it, and compare the listing:
   - **Name, summary, description, privacy policy**: as [above](#texts)
   - **Add-on URL**: `deepwork-companion`
   - **Categories**: Other
   - **License**: GNU General Public License v3.0
   - **Support website**: <https://github.com/ichbinstudent/DeepWork/issues>
   - **Screenshots** (optional): the block page, at 1280 × 800
   - **Notes to reviewer**: see below

Notes to reviewer:

> This extension needs the free, open source DeepWork app and does nothing without it. No account is
> needed. To test it:
>
> 1. Install DeepWork from https://github.com/ichbinstudent/DeepWork/releases (Windows 11, or Debian 13,
>    Ubuntu 25.04, Fedora 42 and newer). On Linux, use Firefox from a .deb or .rpm package, not the Snap or Flatpak.
> 2. In the app, create a block with the website example.com and start it.
> 3. Open https://example.com. DeepWork's page appears in place of the site.
> 4. Focus Coach needs DeepWork 0.7.0 or newer: start a session on the Coach page and open youtube.com. After
>    a while, a question appears in the page.
>
> Native messaging: the extension gets the list of blocked sites from the DeepWork service on the same
> computer. It sends the service the name of a blocked site that it replaced, so that the user doesn't get
> a notification about it as well. Only while the user explicitly runs an Adaptive Focus Coach session, it
> also sends the active tab's address and title to the local service to detect drift and can close a tab the
> user explicitly parks. That is why it declares browsingActivity. Each request also carries the browser's
> name and the extension's version, which the app needs to show the connection and to know which browser
> the extension covers. Nothing leaves the computer.
>
> Host permissions & scripting: blocks can be for any website, and redirecting a blocked page to DeepWork's
> page with declarativeNetRequest needs access to that site. During an active Focus Coach session only,
> `scripting` injects an in-page Shadow-DOM check-in prompt (`src/coach_overlay.js`) without reloading the
> tab. Outside that prompt, the extension doesn't read or change page content.
>
> The code isn't minified or generated: https://github.com/ichbinstudent/DeepWork/tree/main/extension

`data_collection_permissions` in `manifest.firefox.json` has `browsingActivity`, because Mozilla's
[policies](https://extensionworkshop.com/documentation/publish/add-on-policies/) also count what an extension
sends to an app on the same computer. Firefox asks the user about it when they add the extension. It does so
from version 140 on (142 on Android), so older versions can't install the extension.
