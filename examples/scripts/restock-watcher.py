#!/usr/bin/env python3
"""Sahasra Zero-Browser Restock Watcher (Python 3 stdlib only).

Runs inside `ScriptHand` (`POST /v1/hands/script/run`) with **zero Chromium
processes** until a restock is confirmed or human verification is required.

Environment inputs injected by `sahasrad`:
- `SAHASRA_SESSION_COOKIES_FILE`: optional JSON file exported by Sahasra's
  Vault Cookie Bridge (read in-memory, never logged or printed).
- `SAHASRA_VARS_JSON`: JSON object containing runtime variables:
  - `stock_url` (required): JSON inventory endpoint to poll.
  - `order_url` (optional): JSON pre-payment order endpoint to POST on restock.
  - `checkout_url` (optional): fallback checkout URL when `order_url` is omitted.
  - `sku` (optional, default `"SAHASRA-LIMITED-01"`).
  - `qty` (optional, default `1`).
  - `poll_interval_ms` (optional, default `2000`, enforced floor `>= 500`).
  - `max_attempts` (optional, default `30`).
  - `timeout_secs` (optional, default `10.0`).

Structured stdout directives consumed by `sahasrad`:
- `{"action": "handoff_payment", "checkout_url": "...", "order_id": "..."}`
  -> Materializes Full Chromium at `checkout_url` paused for human payment review.
- `{"action": "halt_verification", "reason": "...", "url": "..."}`
  -> Immediately stops on HTTP 403 / CAPTCHA / anti-bot challenge for human takeover.
- `{"action": "done", ...}`
  -> Exits cleanly without spawning Chromium.
"""

from __future__ import annotations

from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
import json
import os
from pathlib import Path
import sys
import time
from typing import Any, Optional
import urllib.error
import urllib.parse
import urllib.request

MIN_POLL_INTERVAL_MS = 500
MAX_RETRY_AFTER_SECS = 300.0
CAPTCHA_GUARD_KEYWORDS: tuple[str, ...] = (
    "captcha",
    "recaptcha",
    "hcaptcha",
    "turnstile",
    "verify you are human",
    "robot check",
    "验证码",
    "滑块",
    "人机验证",
    "安全验证",
)


def emit(payload: dict[str, Any]) -> None:
    """Emit a single structured JSON handoff line to stdout."""
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def load_vars() -> dict[str, Any]:
    raw = os.environ.get("SAHASRA_VARS_JSON", "{}").strip()
    if not raw:
        return {}
    parsed = json.loads(raw)
    if not isinstance(parsed, dict):
        raise ValueError("SAHASRA_VARS_JSON must decode to a JSON object")
    return parsed


def load_session_cookies() -> list[dict[str, Any]]:
    cookie_file = os.environ.get("SAHASRA_SESSION_COOKIES_FILE", "").strip()
    if not cookie_file:
        return []
    path = Path(cookie_file)
    if not path.is_file():
        return []
    raw = json.loads(path.read_text(encoding="utf-8"))
    if isinstance(raw, list):
        return [c for c in raw if isinstance(c, dict)]
    if isinstance(raw, dict) and isinstance(raw.get("cookies"), list):
        return [c for c in raw["cookies"] if isinstance(c, dict)]
    return []


def build_cookie_header(cookies: list[dict[str, Any]], target_url: str) -> Optional[str]:
    parsed = urllib.parse.urlsplit(target_url)
    host = (parsed.hostname or "").lower()
    req_path = parsed.path or "/"
    is_https = parsed.scheme.lower() == "https"

    pairs: list[str] = []
    for entry in cookies:
        name = entry.get("name")
        value = entry.get("value")
        if not isinstance(name, str) or not name or not isinstance(value, str):
            continue
        if entry.get("secure") and not is_https:
            continue
        domain = str(entry.get("domain") or "").lstrip(".").lower()
        if domain and host != domain and not host.endswith("." + domain):
            continue
        cpath = str(entry.get("path") or "/")
        if not req_path.startswith(cpath):
            continue
        pairs.append(f"{name}={value}")
    return "; ".join(pairs) if pairs else None


def parse_retry_after_secs(header_value: Optional[str], default_secs: float) -> float:
    if not header_value:
        return default_secs
    trimmed = header_value.strip()
    try:
        secs = float(trimmed)
        return max(0.5, min(secs, MAX_RETRY_AFTER_SECS))
    except ValueError:
        pass
    try:
        dt = parsedate_to_datetime(trimmed)
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=timezone.utc)
        delta = (dt - datetime.now(timezone.utc)).total_seconds()
        return max(0.5, min(delta, MAX_RETRY_AFTER_SECS))
    except (TypeError, ValueError):
        return default_secs


def detect_verification_challenge(
    status: int,
    headers: Any,
    body_text: str,
) -> Optional[str]:
    if status == 403:
        return "http_403_forbidden_or_anti_bot"
    lowered_headers = {k.lower(): str(v).lower() for k, v in headers.items()} if headers else {}
    if lowered_headers.get("cf-mitigated") == "challenge":
        return "cloudflare_challenge_header"
    if lowered_headers.get("x-captcha-required") in ("1", "true", "yes"):
        return "captcha_required_header"
    body_lower = body_text.lower()
    for keyword in CAPTCHA_GUARD_KEYWORDS:
        if keyword in body_lower:
            return f"captcha_guard_keyword:{keyword}"
    return None


def is_in_stock(payload: Any) -> bool:
    if not isinstance(payload, dict):
        return False
    source = payload.get("data") if isinstance(payload.get("data"), dict) else payload
    if source.get("in_stock") is True:
        return True
    available = source.get("available")
    if isinstance(available, (int, float)) and available > 0:
        return True
    status = str(source.get("status") or "").strip().lower()
    return status in ("available", "in_stock", "ready", "open")


def extract_field(payload: Any, key: str) -> Optional[str]:
    if not isinstance(payload, dict):
        return None
    val = payload.get(key)
    if isinstance(val, str) and val.strip():
        return val.strip()
    nested = payload.get("data")
    if isinstance(nested, dict):
        nested_val = nested.get(key)
        if isinstance(nested_val, str) and nested_val.strip():
            return nested_val.strip()
    return None


def http_request(
    method: str,
    url: str,
    *,
    headers: dict[str, str],
    body: Optional[bytes],
    timeout_secs: float,
) -> tuple[int, dict[str, str], str]:
    req = urllib.request.Request(url, data=body, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout_secs) as resp:
            status = int(getattr(resp, "status", resp.getcode()))
            resp_headers = {k.lower(): v for k, v in resp.headers.items()}
            text = resp.read().decode("utf-8", errors="replace")
            return status, resp_headers, text
    except urllib.error.HTTPError as err:
        resp_headers = {k.lower(): v for k, v in err.headers.items()} if err.headers else {}
        text = ""
        try:
            text = err.read().decode("utf-8", errors="replace")
        except Exception:
            pass
        return int(err.code), resp_headers, text


def main() -> int:
    try:
        vars_map = load_vars()
    except Exception as exc:
        emit({"action": "done", "ok": False, "error": f"invalid SAHASRA_VARS_JSON: {exc}"})
        return 1

    stock_url = str(vars_map.get("stock_url") or "").strip()
    if not stock_url:
        emit({"action": "done", "ok": False, "error": "missing required variable `stock_url`"})
        return 1

    order_url = str(vars_map.get("order_url") or "").strip() or None
    fallback_checkout_url = str(vars_map.get("checkout_url") or "").strip() or None
    sku = str(vars_map.get("sku") or "SAHASRA-LIMITED-01")
    qty = max(1, int(vars_map.get("qty", 1)))
    poll_interval_ms = max(MIN_POLL_INTERVAL_MS, int(vars_map.get("poll_interval_ms", 2000)))
    max_attempts = max(1, int(vars_map.get("max_attempts", 30)))
    timeout_secs = max(1.0, float(vars_map.get("timeout_secs", 10.0)))

    cookies = load_session_cookies()
    etag: Optional[str] = None

    for attempt in range(1, max_attempts + 1):
        req_headers: dict[str, str] = {
            "Accept": "application/json",
            "User-Agent": "SahasraRestockWatcher/1.0",
        }
        cookie_hdr = build_cookie_header(cookies, stock_url)
        if cookie_hdr:
            req_headers["Cookie"] = cookie_hdr
        if etag:
            req_headers["If-None-Match"] = etag

        status, resp_headers, body_text = http_request(
            "GET",
            stock_url,
            headers=req_headers,
            body=None,
            timeout_secs=timeout_secs,
        )

        # 1. Fail-closed verification / CAPTCHA guard (never bypass!)
        challenge = detect_verification_challenge(status, resp_headers, body_text)
        if challenge is not None:
            emit(
                {
                    "action": "halt_verification",
                    "reason": challenge,
                    "url": stock_url,
                    "attempts": attempt,
                }
            )
            return 0

        # 2. Respect HTTP 429 / 503 Retry-After backoff
        if status in (429, 503):
            delay = parse_retry_after_secs(
                resp_headers.get("retry-after"), poll_interval_ms / 1000.0
            )
            if attempt < max_attempts:
                time.sleep(delay)
            continue

        # 3. ETag 304 Not Modified -> unchanged inventory, zero JSON parse needed
        if status == 304:
            if attempt < max_attempts:
                time.sleep(poll_interval_ms / 1000.0)
            continue

        if "etag" in resp_headers and resp_headers["etag"]:
            etag = resp_headers["etag"]

        if 200 <= status < 300:
            try:
                stock_json = json.loads(body_text)
            except json.JSONDecodeError:
                stock_json = {}

            if is_in_stock(stock_json):
                checkout_url = extract_field(stock_json, "checkout_url") or fallback_checkout_url
                order_id = extract_field(stock_json, "order_id")

                if order_url:
                    order_headers: dict[str, str] = {
                        "Accept": "application/json",
                        "Content-Type": "application/json",
                        "User-Agent": "SahasraRestockWatcher/1.0",
                    }
                    order_cookie = build_cookie_header(cookies, order_url)
                    if order_cookie:
                        order_headers["Cookie"] = order_cookie

                    order_body = json.dumps({"sku": sku, "qty": qty}).encode("utf-8")
                    o_status, o_headers, o_text = http_request(
                        "POST",
                        order_url,
                        headers=order_headers,
                        body=order_body,
                        timeout_secs=timeout_secs,
                    )
                    o_challenge = detect_verification_challenge(o_status, o_headers, o_text)
                    if o_challenge is not None:
                        emit(
                            {
                                "action": "halt_verification",
                                "reason": o_challenge,
                                "url": order_url,
                                "attempts": attempt,
                            }
                        )
                        return 0
                    if 200 <= o_status < 300:
                        try:
                            o_json = json.loads(o_text)
                        except json.JSONDecodeError:
                            o_json = {}
                        checkout_url = extract_field(o_json, "checkout_url") or checkout_url
                        order_id = extract_field(o_json, "order_id") or order_id
                    else:
                        emit(
                            {
                                "action": "done",
                                "ok": False,
                                "error": f"order endpoint returned HTTP {o_status}",
                                "attempts": attempt,
                            }
                        )
                        return 0

                emit(
                    {
                        "action": "handoff_payment",
                        "checkout_url": checkout_url or stock_url,
                        "order_id": order_id,
                        "sku": sku,
                        "attempts": attempt,
                    }
                )
                return 0

        if attempt < max_attempts:
            time.sleep(poll_interval_ms / 1000.0)

    emit(
        {
            "action": "done",
            "ok": True,
            "in_stock": False,
            "sku": sku,
            "attempts": max_attempts,
        }
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
