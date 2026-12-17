Test certificates for S/MIME, made with OpenSSL; valid for 100 years.
Nothing here protects anything real.

- `ca.pem`: the test CA ("Kastell Test CA").
- `alice.pem`, `bob.pem`: user certificates (emailProtection) from that CA.
- `alice.p12`, `bob.p12`: certificate, key and CA; passwords `alice-pw`, `bob-pw`.
- `alice-key.pem`, `bob-key.pem`: the unencrypted keys, for the OpenSSL
  interoperability tests.
- `martin.p12`: the account of the Stalwart test server (`martin@kastell.test`),
  password `martin-pw`; used by the integration tests.
