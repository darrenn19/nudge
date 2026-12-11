# Installing Nudge on Windows

## For anyone installing it

You need Windows 10 (version 2004 or newer) or Windows 11, on a normal
64-bit PC, and an administrator's password if your account isn't one.

1. **Download** `NudgeSetup-0.1.0.exe` from the
   [Releases page](https://github.com/darrenn19/nudge/releases/latest).
2. **Open it.** Windows will probably warn you, because Nudge isn't from the
   Microsoft Store and isn't signed by a company Windows knows:
   - *"Windows protected your PC"*: click **More info**, then **Run anyway**.
   - If your browser says the file "isn't commonly downloaded", choose
     **Keep** (in Edge: the **…** menu next to the download → **Keep** →
     **Show more** → **Keep anyway**).
3. **Allow it to make changes** when Windows asks (the blue or yellow
   prompt). That's the only time administrator permission is needed.
4. **Read the terms, choose "I accept…", then Install.** That one choice
   turns on everything Nudge needs, all listed on that page:
   - Windows trusts Nudge's publisher, so the app installs;
   - Windows Firewall lets Nudge receive on every network;
   - Nudge starts quietly in the system tray when you sign in;
   - "Send with Nudge" appears when you right-click a file, and Nudge
     appears in the Share panel.
5. **Done.** Nudge opens. Pair your phone: click the QR code button on
   Nudge's home screen and scan it with Nudge on your phone.

**Removing it:** Settings → Apps → Installed apps → **Nudge Setup** →
Uninstall. This removes the app, its firewall rules, startup entry, menu
items and the publisher certificate. Your pairings stay in
`%APPDATA%\Nudge` in case you reinstall; delete that folder to remove them.

**If Setup says "Windows didn't install Nudge":** the reason is in
`C:\ProgramData\NudgeSetup\install.log`. The usual cause is a developer
build of Nudge already installed: remove it under Settings → Apps, then run
Setup again.

## For you: building a release

```powershell
powershell -ExecutionPolicy Bypass -File app\windows\installer\build-installer.ps1
```

This builds the app, packs and signs the MSIX with the **CN=Nudge Dev**
certificate in your Personal store, and writes
`app\build\installer\NudgeSetup-<version>.exe` (`-SkipBuild` reuses the
last Flutter build). Needs the Windows SDK and Inno Setup 6
(`winget install JRSoftware.InnoSetup --scope user`).

- **Keep the signing certificate.** Every release must be signed with the
  same certificate, or PCs that installed an earlier one can't update. It
  lives only in this PC's store (thumbprint `6127C96A…7613`, valid until
  2029-10-31). Back it up somewhere private: `certmgr.msc` → Personal →
  Certificates → *Nudge Dev* → All Tasks → Export (with the private key,
  password-protected). Never commit the `.pfx`. Anyone holding it could sign
  packages that the PCs trusting it would install.
- **Bump the version** in `app/pubspec.yaml` for each release, so the
  package updates in place.
- **Testing it on your own PC:** remove the developer install first
  (`Get-AppxPackage io.github.darrenn19.Nudge | Remove-AppxPackage`; your
  pairings in `%APPDATA%\Nudge` stay). Put it back afterwards with
  `package.ps1 -Install`.
- **Publishing:** attach the `.exe` to a GitHub release
  (`gh release create v0.1.0 app\build\installer\NudgeSetup-0.1.0.exe`).
  The link `https://github.com/darrenn19/nudge/releases/latest` always
  points at the newest one.

### Getting rid of the warnings (later)
The "Windows protected your PC" and "unknown publisher" warnings come from
the self-signed certificate. Two ways to remove them, both also removing
the certificate step from Setup:
- **Azure Trusted Signing** (about $10/month): sign the setup `.exe` and the
  MSIX with a certificate Windows trusts. SmartScreen warnings fade as
  downloads build reputation.
- **Microsoft Store:** Microsoft signs the package; installing is one click,
  and it updates itself.
