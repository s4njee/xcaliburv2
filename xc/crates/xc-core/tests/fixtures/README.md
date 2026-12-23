The two encrypted 7z fixtures were generated with 7-Zip 26.06. They both
contain `inside` with the bytes `private contents` and use the synthetic
password `fixture password`. The header-encrypted fixture was created
with `-mhe=on`. The data-only fixture was created with `-mhe=off`.

`winzip-aes128.zip`, `winzip-aes256.zip`, and `zipcrypto.zip` are decoded
from the matching upstream libarchive 3.8.11 ZIP reader fixtures. They use
the synthetic passwords `password` (WinZip) and `12345678` (ZipCrypto).
See the [libarchive tests](https://github.com/libarchive/libarchive/tree/v3.8.11/libarchive/test)
and the [fixture license](../../../xc-cli/tests/fixtures/libarchive-COPYING).

`winzip-aes256-ae1.zip` is the upstream AES-256 Zstandard fixture with
the AE-1 extension and the password `password`. `rar5-encrypted.rar`
is the upstream encrypted RAR5 fixture used to exercise the backend gap.
`infozip.zip` was generated with Info-ZIP 3.0 using the synthetic
password `fixture password` and the same `inside` file as the 7z fixtures.
