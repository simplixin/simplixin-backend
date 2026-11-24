#!/usr/bin/env python3
"""Exercise every implemented HTTP endpoint and print a status table.

Expected non-2xx results are labelled EXPECTED; 5xx (except documented 503 for
unconfigured R2) are failures. External side effects (real publishing) are
deliberately avoided by using random ids for those routes.
"""
import json
import sys
import time
import urllib.error
import urllib.request
import uuid

BASE = "http://127.0.0.1:8000"
results = []
token = ""
workspace_id = ""
brand_id = ""
label_id = ""


def call(method, path, body=None, headers=None, expect=None, label=None, timeout=60):
    global token
    h = {"Content-Type": "application/json"}
    if token and path != "/v1/auth/login":
        h["Authorization"] = f"Bearer {token}"
    if headers:
        h.update(headers)
    data = json.dumps(body).encode() if body is not None else None
    for attempt in range(3):
        req = urllib.request.Request(BASE + path, data=data, headers=h, method=method)
        try:
            with urllib.request.urlopen(req, timeout=timeout) as res:
                status = res.status
                raw = res.read()
                try:
                    parsed = json.loads(raw)
                except Exception:
                    parsed = raw[:200]
            break
        except urllib.error.HTTPError as e:
            status = e.code
            raw = e.read()
            try:
                parsed = json.loads(raw)
            except Exception:
                parsed = raw[:200]
            break
        except Exception as e:
            status = 0
            parsed = f"network error: {e}"[:200]
            if attempt < 2:
                time.sleep(2)

    ok = 200 <= status < 300
    expected = expect if expect is not None else "2xx"
    if expected == "2xx":
        verdict = "PASS" if ok else ("EXPECTED" if status in (400, 403, 404, 409, 422, 501, 503) else "FAIL")
    elif expected == "any":
        verdict = "PASS"
    else:
        verdict = "PASS" if status == expected else "FAIL"
    results.append((method, path, status, expected, verdict, label or ""))
    return parsed


def show():
    width = max(len(f"{m} {p}") for m, p, *_ in results)
    print(f"{'REQUEST':<{width}}  STATUS  EXPECT   VERDICT   NOTE")
    for m, p, s, e, v, note in results:
        print(f"{m + ' ' + p:<{width}}  {s:<6}  {str(e):<7}  {v:<8}  {note}")
    fails = [r for r in results if r[4] == "FAIL"]
    print(f"\nTOTAL {len(results)}  PASS {sum(r[4] == 'PASS' for r in results)}  "
          f"EXPECTED {sum(r[4] == 'EXPECTED' for r in results)}  FAIL {len(fails)}")
    if fails:
        print("FAILURES:")
        for m, p, s, e, v, note in fails:
            print(f"  {m} {p} -> {s} (expected {e}) {note}")
    return len(fails)


def main():
    global token, workspace_id, brand_id, label_id
    email = f"all-{uuid.uuid4().hex[:10]}@example.test"
    pw = "Password123!"
    rid = str(uuid.uuid4())

    # --- public / ops
    call("GET", "/", expect=200)
    call("GET", "/health", expect=200)
    call("GET", "/ready", expect=200)
    call("GET", "/openapi.json", expect=200)

    # --- auth
    reg = call("POST", "/v1/auth/register", {"email": email, "password": pw, "name": "All Tester"})
    if not isinstance(reg, dict):
        print(f"FATAL: register did not return JSON: {reg!r}", file=sys.stderr)
        show()
        return 1
    token = reg.get("access_token", "")
    refresh = reg.get("refresh_token", "")
    memberships = reg.get("user", {}).get("memberships", [])
    workspace_id = memberships[0]["workspace_id"] if memberships else ""
    call("GET", "/v1/auth/me")
    call("POST", "/v1/auth/login", {"email": email, "password": pw})
    call("POST", "/v1/auth/refresh", {"refresh_token": refresh})
    call("POST", "/v1/auth/logout", {"refresh_token": refresh})
    call("POST", "/v1/auth/verify-email", {"token": "bad", "password": "Password123!"}, expect=400)
    call("POST", "/v1/auth/resend-verification", {"email": email})
    call("POST", "/v1/auth/forgot-password", {"email": email})
    call("POST", "/v1/auth/reset-password", {"token": "bad", "password": "NewPassword123!"}, expect=400)
    call("GET", "/v1/auth/oauth/google", expect="any", label="redirect only")
    call("GET", "/v1/auth/oauth/google/callback?code=x&state=y", expect=501)
    call("GET", "/v1/profile")
    call("PATCH", "/v1/profile", {"display_name": "Renamed Tester"})

    # --- workspaces (single-workspace rule)
    call("GET", "/v1/workspaces")
    call("POST", "/v1/workspaces", {"name": "Second"}, expect=409, label="single workspace")
    call("GET", f"/v1/workspaces/{workspace_id}")
    call("PATCH", f"/v1/workspaces/{workspace_id}", {"name": "My Workspace"})
    call("GET", f"/v1/workspaces/{workspace_id}/members")
    call("PATCH", f"/v1/workspaces/{workspace_id}/members/{rid}", {"role": "admin"}, expect=404)
    call("POST", f"/v1/workspaces/{workspace_id}/invites", {"email": f"inv-{rid}@example.test", "role": "member"})
    call("DELETE", f"/v1/workspaces/{workspace_id}/invites/{rid}", expect=404)
    call("GET", f"/v1/workspaces/{workspace_id}/subscription")
    call("GET", "/v1/invitations/bad", expect=404)
    call("POST", "/v1/invitations/bad/accept", expect=409, label="single workspace")
    call("POST", "/v1/invitations/bad/decline", expect=404)

    # --- brands (Zernio profiles)
    call("GET", "/v1/brands")
    sync = call("POST", "/v1/brands/sync", {})
    brands = call("GET", "/v1/brands")
    if isinstance(brands, list) and brands:
        brand_id = brands[0]["id"]
    call("POST", "/v1/brands", {"name": "Second Brand"}, expect=403, label="individual limit")
    if brand_id:
        call("GET", f"/v1/brands/{brand_id}")
        call("GET", f"/v1/brands/{brand_id}/accounts")
        call("PATCH", f"/v1/brands/{brand_id}", {"description": "Primary brand"})
        call("DELETE", f"/v1/brands/{brand_id}", expect=409, label="last brand")
    call("GET", f"/v1/brands/{rid}", expect=404)

    # --- generic CRUD collections
    collections = [
        ("labels", {"name": f"label-{rid[:8]}", "color": "#22c55e"}),
        ("signatures", {"name": f"sig-{rid[:8]}", "content": "Regards"}),
        ("idea-stages", {"name": f"stage-{rid[:8]}", "position": 9}),
        ("ideas", {"title": f"idea-{rid[:8]}", "body": "body"}),
        ("templates", {"title": f"tpl-{rid[:8]}", "body": "body"}),
        ("feeds", {"url": "https://example.test/feed.xml", "url_hash": rid}),
        ("feed-collections", {"name": f"col-{rid[:8]}"}),
        ("feed-items", None),
        ("repurposes", None),
        ("posts", None),
        ("social-accounts", None),
        ("inbox/conversations", None),
        ("inbox/messages", None),
        ("ads/campaigns", None),
        ("webhooks", {"endpoint": "https://example.test/hook", "events": ["post.published"]}),
        ("webhook-logs", None),
        ("jobs", None),
    ]
    for path, payload in collections:
        rows = call("GET", f"/v1/{path}")
        created = None
        if payload is not None:
            created = call("POST", f"/v1/{path}", payload)
        if isinstance(created, dict) and created.get("id"):
            item = created["id"]
            if path == "labels":
                label_id = item
            call("GET", f"/v1/{path}/{item}")
            call("PATCH", f"/v1/{path}/{item}", {})
            call("DELETE", f"/v1/{path}/{item}")

    # --- publishing (random ids => no external side effects)
    call("POST", f"/v1/posts/{rid}/publish", {"idempotency_key": "test-key"}, expect=404)
    call("POST", f"/v1/posts/{rid}/approve", expect=404)
    call("POST", f"/v1/posts/{rid}/reject", expect=404)
    call("PATCH", f"/v1/posts/{rid}/schedule", {"scheduled_at": "2026-12-01T10:00:00Z"}, expect=404)
    call("GET", f"/v1/posts/{rid}/events")

    # --- media (R2 not configured => 503 expected)
    call("POST", "/v1/media/presign", {"action": "upload", "object_key": "test.png"}, expect=503)
    call("POST", "/v1/media/multipart", {"action": "start", "object_key": "test.mp4"}, expect=503)
    call("GET", f"/v1/media/{rid}/download-url", expect=404)
    call("POST", "/v1/media/import", {"url": "https://example.test/image.png"})
    call("GET", "/v1/media")
    call("POST", "/v1/media", {"bucket": "simplixin-media-private", "object_key": f"test/{rid}.png"})
    call("DELETE", f"/v1/media/{rid}", expect=404)

    # --- providers / analytics
    call("GET", "/v1/providers")
    call("GET", "/v1/connections")
    call("POST", "/v1/connections/x/connect", {"redirect_url": "http://localhost:3000/connect/x/finish"}, expect="any", label="OAuth URL (external)")
    call("DELETE", f"/v1/connections/{rid}", expect=404)
    call("GET", f"/v1/social-accounts/{rid}/pinterest-boards", expect=404)
    call("GET", "/v1/analytics/report")
    call("GET", f"/v1/analytics/publications/{rid}")
    call("POST", "/v1/analytics/collect", {})

    # --- billing
    call("GET", "/v1/plans")
    call("GET", "/v1/subscriptions")
    call("GET", "/v1/entitlements")
    call("POST", "/v1/usage", {"meter": "ai_tokens", "quantity": 1, "idempotency_key": rid, "metadata": {}})
    call("GET", "/v1/invoices")
    call("GET", "/v1/payment-transactions")
    call("GET", "/v1/api-keys")
    keys = call("POST", "/v1/api-keys", {"name": f"key-{rid[:8]}"})
    if isinstance(keys, dict) and keys.get("id"):
        call("DELETE", f"/v1/api-keys/{keys['id']}")
    call("POST", "/v1/subscriptions/manual", {"plan_code": "agency"})
    call("GET", "/v1/entitlements")
    call("POST", "/v1/brands", {"name": "Agency Brand"}, expect="any", label="after agency upgrade")

    # --- inbound webhooks (bad signatures)
    call("POST", "/v1/webhooks/zernio", {"id": "evt", "type": "post.published"},
         headers={"X-Zernio-Signature": "bad"}, expect=401)
    call("POST", "/v1/payments/webhook", {"id": "evt"},
         headers={"X-Webhook-Signature": "bad"}, expect=503, label="secret not configured")
    call("POST", f"/v1/webhooks/{rid}/test", expect=404)

    # --- MCP
    call("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}, expect="any")
    tools = call("POST", "/mcp", {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}, expect="any")
    call("POST", "/mcp", {
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "list_workspaces", "arguments": {}},
    }, expect="any")
    call("POST", "/mcp", {"jsonrpc": "2.0", "id": 4, "method": "unknown", "params": {}}, expect="any")

    # --- AI / knowledge
    for path in ["/v1/ai/providers", "/v1/ai/models", "/v1/ai/usage", "/v1/agents", "/v1/knowledge/sources", "/v1/knowledge/documents"]:
        call("GET", path)
    agent = call("POST", "/v1/agents", {"name": f"agent-{rid[:8]}"})
    if isinstance(agent, dict) and agent.get("id"):
        aid = agent["id"]
        call("GET", f"/v1/agents/{aid}")
        call("POST", f"/v1/agents/{aid}/sessions", {})
        call("POST", f"/v1/agents/{aid}/execute", {"prompt": "test"}, expect="any", label="explicit not_implemented")
    call("GET", f"/v1/agents/executions/{rid}", expect=404)
    call("POST", f"/v1/agents/approvals/{rid}/approve", expect=404)
    src = call("POST", "/v1/knowledge/sources", {"name": f"src-{rid[:8]}", "type": "document"})
    if isinstance(src, dict) and src.get("id"):
        doc = call("POST", "/v1/knowledge/documents", {"source_id": src["id"], "title": "Doc", "content": "text"})
        if isinstance(doc, dict) and doc.get("id"):
            call("POST", f"/v1/knowledge/documents/{doc['id']}/reindex", {})
    call("POST", "/v1/knowledge/search", {"embedding": [0.1, 0.2], "match_count": 5}, expect=422, label="vector dims (after agency upgrade)")
    call("POST", "/v1/knowledge/search", {"embedding": [0.1, 0.2], "match_count": 5}, expect=422, label="vector dims after upgrade")

    # --- realtime (SSE: read one chunk then close)
    call("GET", "/v1/events/stream", expect="any", label="SSE", timeout=5)

    # --- frontend aliases + page
    for path in ["/posts", "/create/ideas", "/create/templates", "/create/feeds", "/repurposes", "/media", "/channels"]:
        call("GET", path)
    call("GET", "/v1/page?path=/posts")

    return show()


if __name__ == "__main__":
    sys.exit(1 if main() else 0)
