Test certificates for S/MIME, made with OpenSSL; valid for 100 years.
Nothing here protects anything real.

- `ca.pem`: the test CA ("Kastell Test CA").
- `alice.pem`, `bob.pem`: user certificates (emailProtection) from that CA.
- `alice.p12`, `bob.p12`: certificate, key and CA; passwords in `alice.pw`, `bob.pw`
  (kept in files so that no password is written into the code).
- `alice-key.pem`, `bob-key.pem`: the unencrypted keys, for the OpenSSL
  interoperability tests.
- `martin.p12`: the account of the Stalwart test server (`martin@kastell.test`),
  password in `martin.pw`; used by the integration tests.

`openpgp-rpgp-0.22.asc` is an OpenPGP key of Alice (passphrase `pw-a`) and
`openpgp-rpgp-0.22-message.asc` a message she encrypted and signed for herself,
both written by Kastell 0.15.0 with rPGP 0.22. They check that keys and mail
from earlier versions stay readable.
