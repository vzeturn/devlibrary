"""Store the ai_ro password (stdin) in the dev-library cloud kit (RT-2698). Prints key names only."""

import os
import sys

sys.path.insert(0, os.path.expanduser("~/Projects/request-tracking/agent"))
from rt_watcher import rt_call  # noqa: E402

PROJECT = "dev-library"
NAMES = ("SR_SQL_RO_USER", "SR_SQL_RO_PASSWORD")


def main() -> None:
    password = sys.stdin.read().strip()
    if not password:
        sys.exit("no password on stdin; kit not changed")
    meta = {
        name: {
            "provider": "SQL Server (AWS demo host azolo-demo-sql)",
            "purpose": "read-only login ai_ro: EXECUTE and VIEW DEFINITION on SMILE_FO.dbo.rptReservMasterList",
            "used_where": "devlibrary scripts/sr-sql-ro",
        }
        for name in NAMES
    }
    rt_call(
        "set_cloud_kit",
        {
            "project_id": PROJECT,
            "merge": True,
            "secrets": {NAMES[0]: "ai_ro", NAMES[1]: password},
            "meta": meta,
        },
    )
    print(f"kit {PROJECT}: set {', '.join(NAMES)}")


if __name__ == "__main__":
    main()
