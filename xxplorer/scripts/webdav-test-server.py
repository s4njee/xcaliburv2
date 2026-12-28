#!/usr/bin/env python3
"""Serve a folder over WebDAV on this computer only, for tests (WIN-N07).

webdav-test-server.py FOLDER PORT [--no-dates]

Needs wsgidav and cheroot. With --no-dates it says yes to a new date for a file but keeps its own,
and knows no creation dates, as Nextcloud and others do.
"""

import sys

from cheroot import wsgi
from wsgidav import fs_dav_provider as disk
from wsgidav.wsgidav_app import WsgiDAVApp

folder, port = sys.argv[1], int(sys.argv[2])
if "--no-dates" in sys.argv[3:]:
    for kind in (disk.FileResource, disk.FolderResource):
        kind.get_creation_date = lambda self: None
        kind.set_last_modified = lambda self, *args, **options: True

app = WsgiDAVApp(
    {
        "provider_mapping": {"/": folder},
        "hotfixes": {"emulate_win32_lastmod": True},
        "simple_dc": {"user_mapping": {"*": True}},
        "verbose": 1,
    }
)
server = wsgi.Server(("127.0.0.1", port), app)
try:
    server.start()
except KeyboardInterrupt:
    server.stop()
