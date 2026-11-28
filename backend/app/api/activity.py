"""Activity log route: ``GET /api/activity`` (see services/activity.py).

Filters: ``type`` and ``category`` (comma-separated), ``since``/``until``
(``YYYY-MM-DD`` in this PC's time zone, inclusive), ``q`` (words in the
text), ``limit`` and ``before`` (a timestamp, to page back).
"""

from __future__ import annotations

from datetime import datetime, timedelta

from fastapi import APIRouter, HTTPException, Query

from app.services.activity import CATEGORIES, TYPES


def _day(value: str | None, end: bool) -> float | None:
    if not value:
        return None
    try:
        d = datetime.strptime(value, "%Y-%m-%d")
    except ValueError:
        raise HTTPException(400, "Dates look like 2026-12-05") from None
    if end:
        d += timedelta(days=1)
        return d.timestamp() - 0.000001
    return d.timestamp()


def _list(value: str, allowed) -> set[str]:
    items = {v.strip() for v in (value or "").split(",") if v.strip()}
    bad = items - set(allowed)
    if bad:
        raise HTTPException(400, f"Unknown filter: {', '.join(sorted(bad))}")
    return items


def build_activity_router(library) -> APIRouter:
    router = APIRouter(prefix="/api")

    @router.get("/activity")
    def activity(
        type: str = Query("", max_length=500),
        category: str = Query("", max_length=200),
        since: str | None = Query(None, max_length=10),
        until: str | None = Query(None, max_length=10),
        q: str = Query("", max_length=200),
        limit: int = Query(300, ge=1, le=5000),
        before: float | None = None,
    ):
        out = library.activity.query(
            types=_list(type, TYPES), categories=_list(category, CATEGORIES),
            since=_day(since, False), until=_day(until, True), q=q, limit=limit, before=before,
        )
        out["categories"] = list(CATEGORIES)
        return out

    return router
