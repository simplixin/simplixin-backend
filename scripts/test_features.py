#!/usr/bin/env python3
"""Server-side feature test for the AI-first Simplixin API.

Uses Google AI Studio via the OpenAI-compatible endpoint configured in .env.
R2 is intentionally skipped: the PDF is sent as base64.
"""
import base64
import json
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid

BASE = "http://127.0.0.1:8000"
results = []


def call(method, path, body=None, token=None, timeout=90, expect=None, label=""):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(BASE + path, data=data, headers=headers, method=method)
    status, payload = 0, None
    for attempt in range(2):
        try:
            with urllib.request.urlopen(req, timeout=timeout) as res:
                status = res.status
                raw = res.read()
                payload = json.loads(raw) if raw else None
            break
        except urllib.error.HTTPError as err:
            status = err.code
            raw = err.read()
            try:
                payload = json.loads(raw)
            except Exception:
                payload = raw[:200].decode(errors="replace")
            break
        except Exception as err:
            status = 0
            payload = f"network error: {err}"
            if attempt == 0:
                time.sleep(2)
    ok = 200 <= status < 300
    if expect == "any":
        verdict = "PASS"
    elif expect is not None:
        verdict = "PASS" if status == expect else "FAIL"
    else:
        verdict = "PASS" if ok else "FAIL"
    results.append((method, path, status, verdict, label or str(expect or "2xx")))
    return status, payload


def report():
    print(f"{'REQUEST':<58} {'STATUS':<7} {'VERDICT':<8} NOTE")
    for method, path, status, verdict, note in results:
        print(f"{method + ' ' + path:<58} {status:<7} {verdict:<8} {note}")
    fails = [r for r in results if r[3] == "FAIL"]
    print(f"\nTOTAL {len(results)}  PASS {len(results)-len(fails)}  FAIL {len(fails)}")
    for method, path, status, _, note in fails:
        print(f"  FAIL {method} {path} -> {status} ({note})")
    return len(fails)


def make_pdf(lines):
    """Build a minimal text PDF without external dependencies."""
    text_ops = "BT /F1 12 Tf 72 720 Td " + " ".join(
        f"({line.replace('(', '\\\\(').replace(')', '\\\\)')}) Tj 0 -22 Td"
        for line in lines
    ) + " ET"
    stream = text_ops.encode("latin-1")
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
        b"/Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        b"<< /Length " + str(len(stream)).encode() + b" >>\nstream\n" + stream + b"\nendstream",
    ]
    out = bytearray(b"%PDF-1.4\n")
    offsets = [0]
    for index, obj in enumerate(objects, 1):
        offsets.append(len(out))
        out += f"{index} 0 obj\n".encode() + obj + b"\nendobj\n"
    xref = len(out)
    out += f"xref\n0 {len(objects)+1}\n".encode()
    out += b"0000000000 65535 f \n"
    for offset in offsets[1:]:
        out += f"{offset:010d} 00000 n \n".encode()
    out += f"trailer\n<< /Size {len(objects)+1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    return bytes(out)


def main():
    email = f"feature-{uuid.uuid4().hex[:8]}@example.test"
    password = "Password123!"

    status, reg = call("POST", "/v1/auth/register", {"email": email, "password": password, "name": "Feature Test"})
    if not isinstance(reg, dict) or "access_token" not in reg:
        print("FATAL: register failed", reg)
        return report()
    token = reg["access_token"]
    user_id = reg["user"]["id"]
    workspace_id = reg["user"]["memberships"][0]["workspace_id"]

    call("GET", "/v1/auth/me", token=token)
    call("POST", "/v1/subscriptions/manual", {"plan_code": "agency"}, token=token)
    status, ents = call("GET", "/v1/entitlements", token=token)
    allowed = {
        e["code"] for e in (ents or {}).get("entitlements", [])
        if e.get("allowed") or e.get("value") not in (None, False, 0, "0")
    } if isinstance(ents, dict) else set()
    print("entitlements:", sorted(allowed))

    call("POST", "/v1/brands/sync", {}, token=token)
    _, brands = call("GET", "/v1/brands", token=token)
    brand_id = brands[0]["id"] if isinstance(brands, list) and brands else None
    if not brand_id:
        _, made = call("POST", "/v1/brands", {
            "name": "Test brand", "description": "Automation test",
        }, token=token)
        brand_id = made.get("id") if isinstance(made, dict) else None
    if brand_id:
        db_url = next(
            line.split("=",1)[1].strip().strip('"').strip("'")
            for line in open(".env") if line.startswith("DATABASE_URL=")
        )
        def db_exec(sql):
            subprocess.run(["psql", db_url, "-v", "ON_ERROR_STOP=1", "-t", "-c", sql],
                           check=True, capture_output=True, text=True)
        suffix = uuid.uuid4().hex[:8]
        db_exec(
            f"insert into public.social_connections (workspace_id, provider_code, external_profile_id, status) "
            f"values ('{workspace_id}', 'zernio', 'test-profile-{suffix}', 'active');"
        )
        db_exec(
            f"insert into public.social_accounts (workspace_id, connection_id, provider_code, platform, "
            f"external_account_id, brand_id, status) "
            f"select '{workspace_id}', id, 'zernio', 'instagram', 'test-account-{suffix}', "
            f"'{brand_id}', 'active' from public.social_connections "
            f"where workspace_id = '{workspace_id}' and external_profile_id = 'test-profile-{suffix}';"
        )
    _, accounts = call("GET", f"/v1/brands/{brand_id}/accounts", token=token) if brand_id else (0, [])
    account_id = accounts[0]["id"] if isinstance(accounts, list) and accounts else None
    print(f"brand={brand_id} account={account_id}")

    # --- PDF RAG -------------------------------------------------------------
    pdf = make_pdf([
        "Simplixin Brand Knowledge",
        "Our tone of voice is calm, capable and human.",
        "We never use engagement spam, deception or platform evasion.",
        "Human approval is required before any content is published.",
    ])
    encoded = base64.b64encode(pdf).decode()
    status, ingest = call("POST", "/v1/knowledge/pdf", {
        "source_name": "Brand knowledge test",
        "content_base64": encoded,
        "mime_type": "application/pdf",
    }, token=token, timeout=120)
    document_id = ingest.get("document_id") if isinstance(ingest, dict) else None

    # wait until the RAG worker marks the document indexed
    if document_id:
        for _ in range(20):
            _, docs = call("GET", "/v1/knowledge/documents", token=token)
            rows = docs if isinstance(docs, list) else (docs or {}).get("items", [])
            if any(row.get("id") == document_id and row.get("status") == "indexed" for row in rows):
                break
            time.sleep(3)
    status, answer = call("POST", "/v1/knowledge/ask", {
        "question": "What is our tone of voice?", "limit": 5,
    }, token=token, timeout=120)
    if isinstance(answer, dict):
        print("RAG answer:", str(answer.get("answer"))[:200])

    # --- agents ---------------------------------------------------------------
    _, agent = call("POST", "/v1/agents", {
        "name": "Test assistant",
        "config": {"system_prompt": "You are a concise assistant."},
    }, token=token)
    agent_id = agent.get("id") if isinstance(agent, dict) else None
    if agent_id:
        status, execution = call("POST", f"/v1/agents/{agent_id}/execute", {
            "prompt": "Say hello in one short sentence.", "trigger_type": "manual",
        }, token=token, timeout=120)
        if isinstance(execution, dict):
            print("agent answer:", str(execution.get("answer"))[:160])

    # --- automation ------------------------------------------------------------
    if account_id and brand_id:
        status, rule = call("POST", "/v1/automation/rules", {
            "account_id": account_id,
            "brand_id": brand_id,
            "trigger_type": "comment_any",
            "reply_dm_text": "Thanks for commenting!",
            "cooldown_hours": 24,
        }, token=token)
        rule_id = rule.get("id") if isinstance(rule, dict) else None
        call("GET", "/v1/automation/rules", token=token)
        call("GET", "/v1/automation/logs", token=token)
        call("PUT", f"/v1/automation/settings/{account_id}", {
            "is_enabled": True, "default_cooldown_hours": 24, "daily_dm_limit": 1000,
        }, token=token)
        if rule_id:
            call("POST", "/mcp", {
                "jsonrpc": "2.0", "id": 10, "method": "tools/call",
                "params": {"name": "enqueue-automation-event", "arguments": {
                    "account_id": account_id,
                    "comment_id": f"test-{uuid.uuid4().hex[:8]}",
                    "platform_comment_id": f"test-{uuid.uuid4().hex[:8]}",
                    "user_id": f"platform-user-{uuid.uuid4().hex[:6]}",
                    "comment_text": "hello",
                    "post_id": "test-post",
                }},
            }, token=token, timeout=60)
            time.sleep(4)
            call("GET", "/v1/automation/logs", token=token)

    # --- workflows -------------------------------------------------------------
    _, workflow = call("POST", "/v1/workflows", {
        "name": "Feature test workflow",
        "nodes": [
            {"id": "trigger-1", "type": "manual_trigger", "position": {"x": 0, "y": 0}, "data": {"config": {}}},
            {"id": "delay-1", "type": "delay", "position": {"x": 200, "y": 0}, "data": {"config": {"milliseconds": "10"}}},
        ],
        "edges": [{"id": "e1", "source": "trigger-1", "target": "delay-1"}],
        "enabled": True,
    }, token=token)
    workflow_id = workflow.get("id") if isinstance(workflow, dict) else None
    call("GET", "/v1/workflows", token=token)
    if workflow_id:
        _, run = call("POST", f"/v1/workflows/{workflow_id}/run", {"input": {}}, token=token)
        execution_id = run.get("execution_id") if isinstance(run, dict) else None
        for _ in range(15):
            _, history = call("GET", f"/v1/workflows/{workflow_id}/executions", token=token)
            rows = history if isinstance(history, list) else []
            done = [row for row in rows if row.get("id") == execution_id and row.get("status") in ("success", "failed")]
            if done:
                print("workflow result:", done[0].get("status"), done[0].get("output", {}).get("steps"))
                break
            time.sleep(2)

    # --- cost + MCP + negatives ------------------------------------------------
    call("GET", "/v1/cost/report?group_by=kind", token=token)
    call("GET", "/v1/cost/budget?limit_cents=100000", token=token)
    _, tools = call("POST", "/mcp", {
        "jsonrpc": "2.0", "id": 20, "method": "tools/list", "params": {},
    }, token=token)
    if isinstance(tools, dict):
        names = [t["name"] for t in tools.get("result", {}).get("tools", [])]
        print(f"MCP tools: {len(names)}")
    call("POST", "/v1/webhooks/zernio", {"id": "evt", "type": "post.published"},
         token=None, expect=401, label="bad webhook signature")
    call("GET", "/v1/workspaces/00000000-0000-0000-0000-000000000000",
         token=token, expect=404, label="cross-workspace isolation")

    return report()


if __name__ == "__main__":
    sys.exit(1 if main() else 0)
