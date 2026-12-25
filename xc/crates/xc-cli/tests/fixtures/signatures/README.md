# ML-DSA-65 and SLH-DSA known answers

These public fixtures come from the NIST ACVP Server FIPS 204 and FIPS 205 datasets.

- `ml-dsa65-keygen.bin` contains all 25 ML-DSA-65 cases in group 2 of
  the `keyGen` internal projection. Each record concatenates the 32-byte
  seed and the 1952-byte expected public key, in source order.
  [NIST keyGen source](https://github.com/usnistgov/ACVP-Server/blob/c719d09ba78c58c8a2083f0967c23fafb2e088bc/gen-val/json-files/ML-DSA-keyGen-FIPS204/internalProjection.json)
- `ml-dsa65-sigver.json` contains group 3 cases 43, 35, and 40 from the
  `sigVer` internal projections at the commits recorded with each case.
  These cases exercise pure, external verification with an empty context,
  the interface used by xc. Cases 43 and 35 are valid. Case 40 is invalid.
  [Case 43](https://github.com/usnistgov/ACVP-Server/blob/2972def23bf9f3680c2c531561ed9bdd0f1086ad/gen-val/json-files/ML-DSA-sigVer-FIPS204/internalProjection.json)
  · [Case 35](https://github.com/usnistgov/ACVP-Server/blob/112690e8484dba7077709a05b1f3af58ddefdd5d/gen-val/json-files/ML-DSA-sigVer-FIPS204/internalProjection.json)
  · [Case 40](https://github.com/usnistgov/ACVP-Server/blob/c719d09ba78c58c8a2083f0967c23fafb2e088bc/gen-val/json-files/ML-DSA-sigVer-FIPS204/internalProjection.json)
- `slh-dsa-sha2-192f-keygen.json` contains all 10 cases of group 7, SLH-DSA-SHA2-192f, of the `keyGen`
  internal projection: the three seeds and the expected public key.
  [NIST keyGen source](https://github.com/usnistgov/ACVP-Server/blob/c719d09ba78c58c8a2083f0967c23fafb2e088bc/gen-val/json-files/SLH-DSA-keyGen-FIPS205/internalProjection.json)
