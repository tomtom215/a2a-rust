#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
"""Drive the official Go a2a-inspector binary headlessly against a live A2A SUT.

Validates:
  1. Agent Card discovery and schema/semantic validation (`POST /api/card:resolve`),
     requiring A2A v1.0 detection and all three canonical bindings (`JSONRPC`,
     `HTTP+JSON`, `GRPC`) to be advertised and supported with zero findings.
  2. Live A2A v1.0 exchanges over JSON-RPC, HTTP+JSON, and gRPC:
     SendMessage, SendStreamingMessage, GetTask, ListTasks,
     Create/Get/List/DeleteTaskPushNotificationConfig, GetExtendedAgentCard,
     and InputRequired + CancelTask — asserting zero call errors, zero call
     findings, and zero payload validation findings from a2a-inspector on every
     response and streamed event.

Uses only the Python 3 standard library.
"""
from __future__ import annotations

import argparse
import http.cookiejar
import json
import re
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

REQUIRED_BINDINGS = ("JSONRPC", "HTTP+JSON", "GRPC")
TERMINAL_TASK_STATES = frozenset(
    {
        "TASK_STATE_COMPLETED",
        "TASK_STATE_FAILED",
        "TASK_STATE_CANCELED",
        "TASK_STATE_REJECTED",
    }
)


def _api(
    opener: urllib.request.OpenerDirector,
    base: str,
    method: str,
    path: str,
    payload: dict[str, Any] | None = None,
) -> tuple[int, Any]:
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(base + path, data=data, headers=headers, method=method)
    try:
        with opener.open(req, timeout=20) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, (json.loads(raw) if raw else None)
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"a2a-inspector HTTP {exc.code} for {method} {path}: {body}") from exc


def _api_sse(
    opener: urllib.request.OpenerDirector,
    base: str,
    path: str,
    payload: dict[str, Any],
) -> list[dict[str, Any]]:
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        base + path,
        data=data,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    events: list[dict[str, Any]] = []
    try:
        with opener.open(req, timeout=20) as resp:
            for line in resp.read().decode("utf-8").splitlines():
                if line.startswith("data: "):
                    events.append(json.loads(line[6:]))
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"a2a-inspector HTTP {exc.code} for SSE POST {path}: {body}") from exc
    return events


def _event_state(evt: dict[str, Any]) -> str | None:
    raw = (evt.get("payload") or {}).get("raw") or {}
    for container in (raw.get("statusUpdate"), raw.get("task"), raw):
        if isinstance(container, dict):
            status = container.get("status")
            if isinstance(status, dict) and isinstance(status.get("state"), str):
                return status["state"]
    return None


def _wait_for_token_url(log_path: Path, port: int, timeout_s: float = 15.0) -> str:
    pattern = re.compile(rf"(http://127\.0\.0\.1:{port}/\?token=[^\s]+)")
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if log_path.exists():
            text = log_path.read_text(encoding="utf-8", errors="replace")
            match = pattern.search(text)
            if match:
                return match.group(1)
        time.sleep(0.1)
    log_text = log_path.read_text(encoding="utf-8", errors="replace") if log_path.exists() else ""
    raise RuntimeError(f"a2a-inspector did not print startup token URL within {timeout_s}s:\n{log_text}")


def run_validation(inspector_bin: str, sut_url: str, port: int) -> int:
    with tempfile.NamedTemporaryFile(prefix="a2a-inspector-", suffix=".log", delete=False) as tf:
        log_path = Path(tf.name)

    proc: subprocess.Popen[bytes] | None = None
    failures = 0

    def check_result(label: str, res: dict[str, Any]) -> None:
        nonlocal failures
        call = res.get("call") or {}
        err = call.get("error")
        cfind = call.get("findings") or []
        pfind = ((res.get("payload") or {}).get("validation") or {}).get("findings") or []
        ok = (err is None) and (len(cfind) == 0) and (len(pfind) == 0)
        status = "PASS" if ok else "FAIL"
        print(f"  [{status}] {label}: err={err} call_findings={cfind} payload_findings={pfind}")
        if not ok:
            failures += 1

    try:
        with log_path.open("wb") as log_file:
            proc = subprocess.Popen(
                [inspector_bin, "--no-open", "--host", "127.0.0.1", "--port", str(port)],
                stdout=log_file,
                stderr=subprocess.STDOUT,
            )

        auth_url = _wait_for_token_url(log_path, port)
        base = f"http://127.0.0.1:{port}"

        cj = http.cookiejar.CookieJar()
        opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cj))
        with opener.open(auth_url, timeout=10) as resp:
            resp.read()

        print(f"=== a2a-inspector card resolution ({sut_url}) ===")
        status, card_res = _api(opener, base, "POST", "/api/card:resolve", {"url": sut_url})
        versions = card_res.get("versions") or []
        interfaces = card_res.get("interfaces") or []
        check_result("CardResolve", card_res)
        if status != 200 or "1.0" not in versions:
            print(f"  [FAIL] CardResolve version: status={status} versions={versions}")
            failures += 1

        by_binding = {
            iface.get("protocolBinding"): iface
            for iface in interfaces
            if iface.get("supported") is True
        }
        missing = [b for b in REQUIRED_BINDINGS if b not in by_binding]
        if missing:
            print(f"  [FAIL] Missing supported canonical bindings: {missing} (found: {list(by_binding)})")
            failures += 1
            return 1

        for binding in REQUIRED_BINDINGS:
            iface = by_binding[binding]
            print(f"\n=== a2a-inspector live binding validation: {binding} ({iface['url']}) ===")
            _, conn = _api(
                opener,
                base,
                "POST",
                "/api/connections",
                {"cardUrl": card_res["cardUrl"], "interface": iface},
            )
            cid = conn["id"]
            try:
                # 1. SendMessage
                _, res = _api(
                    opener,
                    base,
                    "POST",
                    f"/api/connections/{cid}/messages:send",
                    {"compose": {"text": f"inspector hello ({binding})"}},
                )
                check_result("SendMessage", res)
                raw_send = (res.get("payload") or {}).get("raw") or {}
                task_id = (raw_send.get("task") or {}).get("id") or raw_send.get("id")
                if not task_id:
                    print(f"  [FAIL] SendMessage returned no task id: {raw_send}")
                    failures += 1
                    continue

                # 2. SendStreamingMessage
                evts = _api_sse(
                    opener,
                    base,
                    f"/api/connections/{cid}/messages:stream",
                    {
                        "compose": {"text": f"inspector stream ({binding})"},
                        "options": {"newContext": True},
                    },
                )
                stream_errs = [e["call"].get("error") for e in evts if (e.get("call") or {}).get("error")]
                stream_cfind = [
                    f for e in evts for f in ((e.get("call") or {}).get("findings") or [])
                ]
                stream_pfind = [
                    f
                    for e in evts
                    for f in (((e.get("payload") or {}).get("validation") or {}).get("findings") or [])
                ]
                stream_states = [s for e in evts if (s := _event_state(e)) is not None]
                saw_terminal = any(s in TERMINAL_TASK_STATES for s in stream_states)
                ok = (
                    len(evts) >= 2
                    and saw_terminal
                    and not stream_errs
                    and not stream_cfind
                    and not stream_pfind
                )
                print(
                    f"  [{'PASS' if ok else 'FAIL'}] SendStreamingMessage: "
                    f"events={len(evts)} states={stream_states} errs={stream_errs} "
                    f"cfind={stream_cfind} pfind={stream_pfind}"
                )
                if not ok:
                    failures += 1

                # 3. GetTask
                qtask = urllib.parse.quote(task_id, safe="")
                _, res = _api(opener, base, "GET", f"/api/connections/{cid}/tasks/{qtask}")
                check_result("GetTask", res)

                # 4. ListTasks
                # a2a-go/v2 represents ListTasksRequest.PageSize as a non-pointer int
                # and encodes unset PageSize as optional int32 page_size = Some(0) on
                # gRPC (omitted via omitempty on JSON-RPC/HTTP+JSON). Per a2a.proto
                # §3.1.4 page_size must be 1..=100 when present, so our gRPC server
                # rightly rejects page_size=0 with InvalidParamsError. Verify both the
                # spec-compliant rejection of 0 and a valid pageSize=50 gRPC listing.
                if binding == "GRPC":
                    _, res_zero = _api(opener, base, "GET", f"/api/connections/{cid}/tasks")
                    zero_err = (res_zero.get("call") or {}).get("error") or {}
                    zero_ok = zero_err.get("a2aError") == "InvalidParamsError"
                    print(
                        f"  [{'PASS' if zero_ok else 'FAIL'}] ListTasks(gRPC unset->0 rejected): "
                        f"a2aError={zero_err.get('a2aError')}"
                    )
                    if not zero_ok:
                        failures += 1
                    _, res = _api(opener, base, "GET", f"/api/connections/{cid}/tasks?pageSize=50")
                    check_result("ListTasks(pageSize=50)", res)
                else:
                    _, res = _api(opener, base, "GET", f"/api/connections/{cid}/tasks")
                    check_result("ListTasks", res)
                listed_tasks = ((res.get("payload") or {}).get("raw") or {}).get("tasks") or []
                if not listed_tasks:
                    print(f"  [FAIL] ListTasks returned 0 tasks after creating {task_id}")
                    failures += 1

                # 5. Push notification config CRUD
                _, res = _api(
                    opener,
                    base,
                    "POST",
                    f"/api/connections/{cid}/tasks/{qtask}/pushNotificationConfigs",
                    {
                        "id": "inspector-cfg-1",
                        "external": {"url": "https://example.com/webhook"},
                    },
                )
                check_result("CreateTaskPushNotificationConfig", res)
                cfg_id = ((res.get("payload") or {}).get("raw") or {}).get("id")
                if cfg_id:
                    qcfg = urllib.parse.quote(cfg_id, safe="")
                    _, res = _api(
                        opener,
                        base,
                        "GET",
                        f"/api/connections/{cid}/tasks/{qtask}/pushNotificationConfigs/{qcfg}",
                    )
                    check_result("GetTaskPushNotificationConfig", res)
                    _, res = _api(
                        opener,
                        base,
                        "GET",
                        f"/api/connections/{cid}/tasks/{qtask}/pushNotificationConfigs",
                    )
                    check_result("ListTaskPushNotificationConfigs", res)
                    _, res = _api(
                        opener,
                        base,
                        "DELETE",
                        f"/api/connections/{cid}/tasks/{qtask}/pushNotificationConfigs/{qcfg}",
                    )
                    check_result("DeleteTaskPushNotificationConfig", res)
                else:
                    print("  [FAIL] CreateTaskPushNotificationConfig returned no config id")
                    failures += 1

                # 6. GetExtendedAgentCard
                _, res = _api(opener, base, "GET", f"/api/connections/{cid}/extendedAgentCard")
                check_result("GetExtendedAgentCard", res)

                # 7. InputRequired + CancelTask
                raw_msg = json.dumps(
                    {
                        "messageId": f"tck-input-required-inspector-{binding}",
                        "role": "ROLE_USER",
                        "parts": [{"text": "need input"}],
                    }
                )
                _, res = _api(
                    opener,
                    base,
                    "POST",
                    f"/api/connections/{cid}/messages:send",
                    {"rawMessage": raw_msg, "options": {"newContext": True}},
                )
                check_result("SendMessage(input-required)", res)
                ir_raw = (res.get("payload") or {}).get("raw") or {}
                ir_id = (ir_raw.get("task") or {}).get("id") or ir_raw.get("id")
                if ir_id:
                    qir = urllib.parse.quote(ir_id, safe="")
                    _, res = _api(
                        opener, base, "POST", f"/api/connections/{cid}/tasks/{qir}:cancel"
                    )
                    check_result("CancelTask", res)
                else:
                    print("  [FAIL] SendMessage(input-required) returned no task id")
                    failures += 1
            finally:
                try:
                    _api(opener, base, "DELETE", f"/api/connections/{cid}")
                except Exception:  # noqa: BLE001
                    pass

        print(f"\na2a-inspector validation finished: {failures} failure(s)")
        return 1 if failures else 0
    finally:
        if proc is not None and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
        try:
            log_path.unlink(missing_ok=True)
        except OSError:
            pass


def main() -> int:
    parser = argparse.ArgumentParser(description="Headless Go a2a-inspector validation against a live SUT")
    parser.add_argument("--inspector", required=True, help="Path to the a2a-inspector binary")
    parser.add_argument(
        "--sut-url",
        default="http://127.0.0.1:9999",
        help="HTTP origin of the live A2A SUT (default: http://127.0.0.1:9999)",
    )
    parser.add_argument(
        "--port",
        type=int,
        default=18080,
        help="Loopback port for a2a-inspector (default: 18080)",
    )
    args = parser.parse_args()
    return run_validation(args.inspector, args.sut_url, args.port)


if __name__ == "__main__":
    sys.exit(main())
