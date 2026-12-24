# The web console over HTTPS

For the person who sets up the mixer. FreeMix makes its own certificate authority (CA) the first time it serves
HTTPS. Each phone and computer has to trust it once.

## Start

    freemixd serve SHOW.freemix --web-listen 0.0.0.0:8443 --web-tls --web-host mixer.local --web-host 192.0.2.10

Name every host that people will type, names and addresses. The daemon prints:

    FREEMIXD_WEB_TLS v=1 url=https://mixer.local:8443 fingerprint=… trust=local_ca ca_fingerprint=…

`ca_fingerprint` is the one to compare below. The CA is kept in `web-tls/ca` in the directory given by
`--web-state-dir`. Keep that directory private and keep it: with a new one, every device has to trust a new CA.

## Trust it on each device

1. Open the address. The browser warns that the connection is not private (Chrome: `NET::ERR_CERT_AUTHORITY_INVALID`).
   That is expected before the CA is installed. Go on by hand this once.
2. The start page offers "Download the FreeMix certificate". Compare the SHA-256 fingerprint of the file with
   `ca_fingerprint` or with the one that Studio shows. Install it only if they match.
3. Install it:
   - iPhone and iPad: Settings > Profile Downloaded > Install, then General > About > Certificate Trust Settings and
     turn on full trust.
   - Android: search the settings for "Install a certificate" and choose CA certificate.
   - Mac: open the file in Keychain Access, then set "When using this certificate" to Always Trust.
   - Windows: open the file, Install Certificate, and choose the store "Trusted Root Certification Authorities".
   - Linux: Chrome and Firefox keep their own lists: Settings > Certificates > Authorities > Import, for web sites.
4. Open the address again. There must be no warning now. Do not sign in or pair on a page that still warns.

## What to know

- Sign in with a pairing link or QR code from Studio. The sign-in is kept in cookies that only this host gets
  (`Secure`, `HttpOnly`, `SameSite=Strict`).
- Under a name such as `mixer.local` the browser remembers for a week to use only HTTPS (HSTS). This covers every port
  of that name: another plain `http://` service on the same computer is then out of reach under that name. Use the IP
  address for it; addresses are exempt.
- 32 tally pages can be open at once, at most 4 for each sign-in. One more says so and gets in when a place is free.
- To stop trusting the mixer, remove the "FreeMix" certificate from the device.
