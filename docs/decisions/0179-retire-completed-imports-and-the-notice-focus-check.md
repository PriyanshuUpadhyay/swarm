---
status: accepted
date: 2026-12-07
deciders: [user]
supersedes: ["0106", "0107"]
amends: ["0031", "0102"]
informed-by:
  - 'Owner-approved Phase 1 feature cuts, 2026-12-07'
---

# 0179. Retire completed imports and the notice Focus check

The one-time moves are done. Swarm no longer imports chats from Conductor, converts old routing
files to profiles, or adopts an unregistered native account home during login.

Chats already imported are unchanged. The Resume behavior from ADR 0107 stays: it opens the
same native session again, not a new chat. Old managed edits from the import remain readable
and can still be reverted. Without `profiles.json`, Swarm uses its built-in profiles and
writes nothing. It can still read profile files that contain old import metadata.

New registrations get private homes under Swarm's account directory. Existing registrations
that already point at an old native home keep using it, including when the owner logs in
again. Native account discovery is unchanged.

Swarm no longer scans or caches the macOS unified log to see whether a Focus held a notice.
The log read was only a diagnosis. Notice health now reports the helper's own macOS settings.
The test button still sends a notice; its status does not confirm delivery.
