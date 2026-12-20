# Windows release checklist

How to publish Stillleaf for Windows. The app itself is described in [WINDOWS_APP.md](WINDOWS_APP.md); the update feed contract is [website/UPDATES.md](../website/UPDATES.md). Never store certificates, passwords or keys in the repository. They belong in GitHub secrets or a password manager.

## Code signing (one-time setup)

An unsigned installer runs, but Windows SmartScreen warns first ("Windows protected your PC"), and some people will stop there. `.github/workflows/windows-release.yml` signs the app and the installer with Authenticode as soon as either route below is configured. It then fails the job if Windows does not report both files as validly signed and timestamped. With neither configured, it builds an unsigned preview and says so.

SmartScreen reputation builds up per certificate as people download and run it. A brand-new certificate can still trigger a warning for the first releases. Check each provider's current rules and prices before buying.

### Route 1: a certificate file (OV or EV)

1. Buy a code-signing certificate from a certificate authority, as an individual or an organization. Its subject is the publisher name Windows shows; it should match the website's legal publisher.
2. Export it with its private key as a password-protected `.pfx`. Keep the file and password in a password manager.
3. In the repository's Settings → Secrets and variables → Actions, add:
   - `WINDOWS_CERTIFICATE_PFX`: the `.pfx` encoded as base64 (PowerShell: `[Convert]::ToBase64String([IO.File]::ReadAllBytes("cert.pfx"))`)
   - `WINDOWS_CERTIFICATE_PASSWORD`: its password

Certificates kept on a hardware token cannot be exported. Use route 2 for those, or sign locally with `signtool`.

### Route 2: Azure Trusted Signing

Microsoft's cloud signing service. You verify your identity with Microsoft and sign through an Azure account; there is no file to keep safe.

1. Create a Trusted Signing account and certificate profile in Azure, and an app registration (service principal) with the signing role on it.
2. Add secrets `AZURE_TENANT_ID`, `AZURE_CLIENT_ID` and `AZURE_CLIENT_SECRET`.
3. Add variables `AZURE_SIGNING_ENDPOINT` (for example `https://eus.codesigning.azure.net`), `AZURE_SIGNING_ACCOUNT` and `AZURE_SIGNING_PROFILE`.

Route 1 wins if both are configured.

## Other repository variables

| Variable | Example | Effect |
|---|---|---|
| `STILLLEAF_WINDOWS_UPDATE_FEED_URL` | `https://stillleaf.app/updates/windows.json` | Lets the release check for updates. Leave unset until the website publishes the feed. |
| `STILLLEAF_DOWNLOAD_BASE_URL` | `https://stillleaf.app/download` | Fills the download URL in `release-manifest.json`. |

## Each release

1. Bump `version` in `Windows/app/tauri.conf.json` in a reviewed pull request.
2. Tag `windows-v<version>` on `main` and push the tag. The workflow then:
   - runs the tests;
   - builds and signs the installer;
   - writes `Stillleaf-<version>-x64-setup.exe`, its `.SHA256SUMS` and `release-manifest.json`;
   - opens a **draft** GitHub release.
3. On a clean Windows 11 account, install from the draft release and check:
   - the signature (right-click → Properties → Digital Signatures) and what SmartScreen shows;
   - Library import, drag and drop, and double-clicking an `.epub`;
   - reading time stops when you switch away, lock or sleep;
   - Today, History, Timeline, Reviews and Settings;
   - sync with a Mac through one folder;
   - updating over the previous version keeps the data;
   - uninstalling leaves `%APPDATA%\com.stillleaf.windows` in place.
4. Publish the release. Copy `release-manifest.json`'s fields into the `windows` entry of `website/src/releases.js`, set `state: "available"` and `verified: true`, and deploy the website ([website/DEPLOY.md](../website/DEPLOY.md)). The website then publishes `/updates/windows.json` too.

## What a release must not do

- Publish a build that has not been installed by a person on a clean account.
- Overwrite a published installer. Ship a new version instead.
- Reuse a version or build number. The update check compares build numbers.
