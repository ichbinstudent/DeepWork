# Store listing

What the Chrome Web Store and Microsoft Edge Add-ons ask for. `./.github/scripts/package-extension.ps1`
builds the package to upload (`dist/deepwork-extension-<version>.zip`).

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
  > The extension needs the free DeepWork app for Windows or Linux and does nothing without it. You
  > create, start and stop blocks in the app.
  >
  > To do this, it compares the addresses of the pages you open with your blocks and tells the DeepWork
  > app on your computer which blocked site it replaced. It keeps no history and sends nothing over the
  > network. DeepWork is open source: https://github.com/ichbinstudent/DeepWork

- **Single purpose**: Show DeepWork's block page in place of websites that the user blocks in the
  DeepWork app.

## Permissions

| Permission | Why |
|---|---|
| `webNavigation` | Notices when a tab opens a website that the user blocks in the DeepWork app, to show the block page there instead. |
| `nativeMessaging` | Gets the list of blocked websites from the DeepWork app on the same computer, and tells it which blocked site was replaced. The extension uses no server. |
| `alarms` | Asks the app for the current blocks every 30 seconds, so that blocks start and end on time while the extension is idle. |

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
