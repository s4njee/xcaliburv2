# Spike: a loopback Kerberos test for SMB sign-on (share backlog N11)

**Question.** N11 is done when an SMB share mounts with a valid Kerberos ticket and no prompt,
and the password sheet shows without one, tested against a loopback KDC. Can that test run
unprivileged, like the Samba fixtures of N3 to N17?

**Findings** (2026-12-21, krb5 1.22, Samba 4.x on CachyOS).

1. **The KDC is easy.** MIT `krb5kdc` runs as the user on a loopback port with its own
   `krb5.conf` and `kdc.conf` (`KRB5_CONFIG`, `KRB5_KDC_PROFILE`):

       kdb5_util create -s -r XX.TEST -P masterpw
       kadmin.local -q "addprinc -pw userpw $USER@XX.TEST"
       kadmin.local -q "addprinc -randkey cifs/localhost@XX.TEST"
       kadmin.local -q "ktadd -k $DIR/smb.keytab cifs/localhost@XX.TEST"
       krb5kdc -n -P $DIR/kdc.pid
       kinit $USER@XX.TEST        # a ticket in FILE:$DIR/ccache

   with `kdc_listen`/`kdc_tcp_listen = 127.0.0.1:PORT`, `dns_canonicalize_hostname = false`,
   `rdns = false`, and `localhost = XX.TEST` in `[domain_realm]`.
2. **GVfs already tries the ticket.** `gvfsd-smb` sets `smbc_setOptionUseKerberos`,
   `UseCCache` and `FallbackAfterKerberos`, and its auth callback has a "ccache pass" and a
   "kerberos pass" before it asks the mount operation for a password. So a share whose server
   accepts the ticket mounts without xxplorer's sheet, and the sheet comes when it doesn't:
   xxplorer has nothing to add for GVfs SMB. `sec=krb5` on the kernel path is N16's.
3. **The server is the problem.** A standalone smbd (`security = user`) offers only NTLMSSP.
   `security = ads` with `kerberos method = dedicated keytab` starts only once it has a
   domain SID (`net setdomainsid`), but without a machine account in `secrets.tdb` (which
   only a join writes) its SPNEGO offers no Kerberos mechanism: `smbclient
   --use-kerberos=required` fails with "Could not find a suitable mechtype".
4. **What would work:** a Samba AD DC (`samba-tool domain provision`), whose own KDC issues
   the tickets. Unprivileged, Samba runs its own test suite that way only under the cwrap
   libraries (socket_wrapper, uid_wrapper, nss_wrapper, resolv_wrapper), which aren't
   installed here and are AUR-only on Arch. Otherwise it needs root, or a VM.

**Decision.** N11 waits on the owner: install the cwrap libraries (then an unprivileged AD DC
fixture can be tried), or run the check as root or in a VM. Nothing in xxplorer changes for
GVfs SMB meanwhile.
