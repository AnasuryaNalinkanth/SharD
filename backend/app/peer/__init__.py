"""Direct PC-to-PC transfers ("peer links"), like a torrent between your own PCs.

- ``crypto``: keys and the authenticated handshake.
- ``stun``: asks free public STUN servers for this PC's public address.
- ``transport``: one UDP socket, hole punching, and a reliable encrypted stream.
- ``protocol``: piece requests and answers over that stream.
- ``signaling``: how two PCs find each other, through the user's own Discord
  bot (or a share link's webhook). Only sealed messages go through Discord.
- ``service``: ties it together for the library (what this PC can serve, and
  fetching pieces from a peer while a download runs, with Discord as fallback).
"""
