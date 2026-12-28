# whatsapp-rust: a refused pre-key bundle for one group member must not fail the group send

Text of a pull request for `oxidezap/whatsapp-rust`, written while fixing wa
(not opened). The change is in `~/0Projects/wa-lib-0.8` (branch
`fix/group-send-skips-rejected-account`, on the 0.8.0 sources, which is what
wa runs; its diff is `docs/whatsapp-rust-group-send.patch`) and the same hunks
apply to `main` (0.9) at `src/usync.rs` (`is_group_identity_rejection`,
`prepare_device_list_identity`, where the code is the same but for
`mode.is_group()`); a branch on a clone of `main` had the hunks applied, it was
lost with the scratch directory it lived in: re-apply the patch with
`git apply -C1 --reject` and the one hunk by hand.

## Title

Group send: skip a member whose ADV bootstrap pre-key request the server refuses (400/404/406), send to the others

## Problem

Sending to a group fails as a whole with `received a server error response:
code=400, text=bad-request` although only one member is the cause. On the wire
(group of 7, LID addressing, cold device cache):

1. `iq w:g2 get` (group metadata): ok
2. `iq usync get` for the members' devices: ok
3. `iq xmlns=encrypt type=get` with a single `<key><user jid=…/></key>`, no
   `reason` attribute: the server answers `<error code=400 text=bad-request>`
4. the send returns that error; nobody gets the message.

The request in 3 is the ADV bootstrap of an account that has no stored identity
yet: `prepare_device_list_identity` → `ensure_adv_account_identity` →
`query_adv_account_identity(primary, None)`. In `DeviceListApplyMode::
GroupRefresh` a failure of that account is tolerated only if
`is_group_identity_rejection` says so, and it recognises only
`DeviceListIdentityConflict` and `AdvPrimaryBundleError` (a bundle that is
missing or does not verify). A server `<error>` for the request is neither, so
it falls to `Err(error) => return Err(error.into())` and fails the whole
refresh, hence the whole send. A cold group retried a few seconds later fails
the same way, because nothing was cached.

WhatsApp Web does not do that: `GroupSkmsgJob` logs a session setup failure and
sends to the rest.

## Change

* `is_group_identity_rejection` also holds for a server refusal of that
  account's request with code 400, 404 or 406 (malformed for this account, not
  found, no longer registered). Other server codes (429, 5xx), a dropped
  connection, storage errors and a changed connection stay errors: they say
  nothing about the account and a retry may fix them.
* In a group refresh the refused account is `Rejected` (as a bundle that does
  not verify already is), so its devices are left out of this send; the message
  goes to everyone else.
* `note_rejected_account`: a `warn` that names the account only as
  `lid:…123 device 0` (server, last three digits, device), the code and text,
  whether the account is a LID or a PN, whether a LID/PN mapping is known for
  it, and the age of its cached device list. The device cache is not touched
  there: invalidating inside the refresh makes the refresh itself fail as
  "device registry kept changing while a group refresh was in flight" (seen on
  the first version of this change); the account is asked again by the next
  refresh.
* A strict refresh (a DM, which has nobody else to send to) still fails.

## Tests

* `a_server_refusal_of_one_account_is_a_group_identity_rejection`: 400, 404 and
  406 are rejections; 429, 500, 503, a closed connection and a changed scope
  are not; the shared (cloned) error is looked through.
* `a_bad_request_for_one_members_pre_key_bundle_skips_only_that_member`: a
  client with a captured transport; the test reads the `encrypt` request that
  `prepare_device_list_identity` writes for a LID member, answers it with
  `<iq type=error><error code=400 text=bad-request/>`, and expects
  `Rejected` in a group refresh and an error in a strict refresh.

## Not done

The failing request itself is not explained: which JID form the server rejects
(a stale device id, a LID asked in its PN form or the reverse, a deleted
account) is not known without the request's JID, which the library does not
log. This PR logs it, redacted, when it skips an account.
