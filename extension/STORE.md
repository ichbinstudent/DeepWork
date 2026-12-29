# Store listing

What the Chrome Web Store, Microsoft Edge Add-ons and [Firefox Add-ons](#firefox-add-ons) ask for.
`./.github/scripts/package-extension.ps1` builds and validates the packages to upload:
`dist/deepwork-extension-<version>.zip` for Chrome and Edge, and
`dist/deepwork-extension-firefox-<version>.zip` for Firefox. CI (`browser-extension` artifact) and
the Release workflow (`.github/workflows/release.yml`) also build these ZIPs automatically.

The Chrome Web Store gave the extension the ID `affbhkbblidmmbokjacjjbeglikdnmmf`. `key` in
`manifest.json` is its public key (*Package → View public key*), so that a copy loaded by hand gets
the same ID. The uploaded package leaves `key` out.

Once the extension is published, put the ID into `StoreExtension` in `windows/deepwork.iss`. From then
on, the installer lets Chrome and Brave add the extension by themselves. Release DeepWork with the ID
before sending the extension to review: older versions don't connect to it.

Edge gives the extension another ID, which has to be added to `allowed_origins` too. The extension
tests check that the IDs match.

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
  > app on your computer which blocked site it replaced, and during a session with the coach, the name
  > and the title of the website in front. It keeps no history and sends nothing over the network.
  > DeepWork is open source: https://github.com/ichbinstudent/DeepWork

- **Single purpose**: Keep the user from distracting websites together with the DeepWork app: show its
  block page in place of websites that the user blocks there, and tell its Focus Coach during a session
  which website is in front.

## Permissions

| Permission | Why |
|---|---|
| `webNavigation` | Notices when a tab opens a website that the user blocks in the DeepWork app, to show the block page there instead. |
| `nativeMessaging` | Gets the list of blocked websites from the DeepWork app on the same computer, and tells it which blocked site was replaced. The extension uses no server. |
| `alarms` | Asks the app for the current blocks every 30 seconds, so that blocks start and end on time while the extension is idle. |
| `tabs` | Reads the active tab's domain and title **only** during an active Focus Coach session to detect context drift locally, and closes a tab when the user chooses *Park & close*. |

The extension asks for no access to websites (`host_permissions`): the browser's policy blocks them,
and showing another page in a tab needs no access. Asking for it would mean a longer review, and
"Read and change all your data on all websites" when somebody installs it. Only the Firefox version
has it, because there the extension does the blocking.

- **Remote code**: no
- **Test instructions**: install DeepWork from <https://github.com/ichbinstudent/DeepWork/releases>, create a
  block with the website `example.com`, start it, and open <https://example.com>
- **Data usage**: tick *Web history*, nothing else. Google also counts data that never leaves the
  computer: the extension checks addresses and passes the name of a blocked site to the app. All three
  statements below the list are true.

## Firefox Add-ons

Firefox only keeps an extension that Mozilla has signed. Sending it to
[addons.mozilla.org](https://addons.mozilla.org/developers/addon/submit/distribution) gets it signed, and
listing it there also lets Firefox update it by itself.

**Before the first submission**, publish DeepWork 0.7.0. It's the first published version whose Linux
packages connect the extension, and Mozilla's reviewers may try it on Linux. A version number can only be used
once, so raise `version` in both manifests on release day, as [RELEASING.md](../docs/RELEASING.md) says.

1. Sign in with a Mozilla account and choose **On this site**.
2. Upload `deepwork-extension-firefox-<version>.zip` and tick **Firefox** only, not Android.
3. *Do you use a code generator, minifier or bundler?* **No**. The package contains the source as it is.
4. Fill in the listing and send it:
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
>
> Native messaging: the extension gets the list of blocked sites from the DeepWork service on the same
> computer. It sends the service the name of a blocked site that it replaced, so that the user doesn't get
> a notification about it as well. Only while the user explicitly runs an Adaptive Focus Coach session, it
> also sends the active tab's domain and title to the local service to detect drift and can close a tab the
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

**Once it's published**, link to it in the app's *Set Up* dialog in place of the steps for Firefox, and
update [README.md](README.md) and `docs/PLATFORMS.md`.
