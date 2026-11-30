# Dev code-signing certificate (Option B / signed testing only)

The dev loop uses Developer Mode + `Add-AppxPackage -Register` and needs no
cert at all (see `README.md`). Only create a cert to exercise the *signed*
path (release rehearsal). A cert in `CurrentUser\TrustedPeople` is NOT
enough on this build — the deployment service reads machine stores, so
trusting a self-signed cert needs admin and still may fail; prefer a
publicly trusted cert for shipping.

```powershell
# once (CN must equal Identity/@Publisher byte-for-byte: CN=LV24)
$cert = New-SelfSignedCertificate -Type Custom -Subject "CN=LV24" `
  -KeyUsage DigitalSignature -CertStoreLocation "Cert:\CurrentUser\My" `
  -NotAfter (Get-Date).AddYears(1) `
  -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
$pw = Read-Host -AsSecureString 'PFX password'
Export-PfxCertificate -Cert $cert -FilePath dev.pfx -Password $pw
Export-Certificate -Cert $cert -FilePath dev.cer

# sign (SHA-256 is mandatory for MSIX)
signtool sign /fd SHA256 /a /f dev.pfx /p <pw> out\LV24.WhatIsThis.msix
```

Never commit `dev.pfx`, `dev.cer` or passwords (repo secrets rule). Delete
test certs afterwards; removing from `CurrentUser\Root` with
`X509Store.Remove` pops a modal dialog — use
`certutil -user -delstore Root <thumbprint>` instead.
