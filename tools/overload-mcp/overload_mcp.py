#!/usr/bin/env python3
"""Thin MCP stdio bridge for the OverloadCore local Control Plane.

Uses only the Python standard library. Environment:
  OVERLOAD_API_URL   base URL of the ai_api Control Plane (default http://127.0.0.1:8787)
  OVERLOAD_API_TOKEN bearer token with the needed scopes
"""

import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request

SERVER_NAME = "overload-mcp"
SERVER_VERSION = "1.0.0"
DEFAULT_URL = "http://127.0.0.1:8787"

try:
    sys.stdin.reconfigure(encoding="utf-8")
    sys.stdout.reconfigure(encoding="utf-8")
except Exception:
    pass


class ApiError(Exception):
    def __init__(self, status, body):
        super().__init__(f"HTTP {status}: {body}")
        self.status = status
        self.body = body


import urllib.parse


LOOPBACK_HOSTS = {"127.0.0.1", "localhost", "::1"}


def _is_loopback(host):
    return host in LOOPBACK_HOSTS


def api_base():
    raw = os.environ.get("OVERLOAD_API_URL", DEFAULT_URL).rstrip("/")
    parsed = urllib.parse.urlparse(raw)
    host = (parsed.hostname or "").lower()
    scheme = (parsed.scheme or "").lower()
    require_https = os.environ.get("OVERLOAD_REQUIRE_HTTPS", "").strip().lower() in ("1", "true", "yes", "on")
    if require_https and host and host not in LOOPBACK_HOSTS and scheme != "https":
        raise ApiError(0, {
            "error": "remote OVERLOAD_API_URL must use HTTPS (refusing to send Bearer token over plain HTTP)"
        })
    return raw


def api_token():
    return os.environ.get("OVERLOAD_API_TOKEN", "")


def api_call(method, path, params=None, body=None):
    token = api_token()
    if not token:
        raise ApiError(0, {"error": "OVERLOAD_API_TOKEN is not set"})
    url = api_base() + path
    if params:
        filtered = {key: value for key, value in params.items() if value is not None}
        if filtered:
            url += "?" + urllib.parse.urlencode(filtered)
    headers = {
        "Authorization": f"Bearer {token}",
        "Accept": "application/json",
    }
    data = None
    if body is not None:
        data = json.dumps(body, ensure_ascii=False).encode("utf-8")
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            raw = response.read().decode("utf-8", "replace")
            return json.loads(raw) if raw else {}
    except urllib.error.HTTPError as error:
        raw = error.read().decode("utf-8", "replace")
        try:
            payload = json.loads(raw)
        except Exception:
            payload = {"error": raw}
        raise ApiError(error.code, payload) from None
    except urllib.error.URLError as error:
        raise ApiError(0, {"error": f"cannot reach OverloadCore at {api_base()}: {error.reason}"}) from None


def require_object(arguments):
    if arguments is None:
        return {}
    if not isinstance(arguments, dict):
        raise ValueError("arguments must be an object")
    return arguments


def require_string(arguments, key):
    value = arguments.get(key)
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"argument `{key}` must be a non-empty string")
    return value.strip()


TOOLS = [
    {
        "name": "status",
        "description": "OverloadCore status: uptime, version, enabled modules, TPS and online players.",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    },
    {
        "name": "player_info",
        "description": "Player profile: UUID, group, prefix, balance, last position, homes, last login.",
        "inputSchema": {
            "type": "object",
            "properties": {"player": {"type": "string", "description": "Player nickname"}},
            "required": ["player"],
            "additionalProperties": False,
        },
    },
    {
        "name": "get_config",
        "description": "Read all current config.toml sections (ai_api tokens are masked).",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
    },
    {
        "name": "update_config",
        "description": "Patch config sections/keys (e.g. {\"essentials\":{\"max_homes\":5}}); ai_api is read-only.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "changes": {"type": "object", "description": "Section/key patch object"}
            },
            "required": ["changes"],
            "additionalProperties": False,
        },
    },
    {
        "name": "lookup_protect",
        "description": "Query protect block logs (co_logs) with u/since/r/x/y/z/dim/limit filters.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "u": {"type": "string"},
                "since": {"type": "string", "description": "30s, 10m, 1h, 2d, 1w"},
                "r": {"type": "integer"},
                "x": {"type": "integer"},
                "y": {"type": "integer"},
                "z": {"type": "integer"},
                "dim": {"type": "string"},
                "limit": {"type": "integer"},
            },
            "additionalProperties": False,
        },
    },
    {
        "name": "lookup_economy",
        "description": "Query economy transactions (eco_transactions) with u/since/limit filters.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "u": {"type": "string"},
                "since": {"type": "string"},
                "limit": {"type": "integer"},
            },
            "additionalProperties": False,
        },
    },
    {
        "name": "investigate_player",
        "description": "Combined investigation: profile, co_logs, eco_transactions and a merged timeline.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "player": {"type": "string"},
                "since": {"type": "string"},
                "limit": {"type": "integer"},
            },
            "required": ["player"],
            "additionalProperties": False,
        },
    },
    {
        "name": "call_tool",
        "description": "Invoke an OverloadCore plugin tool: perm_set_group, perm_set_node, eco_give, eco_take, eco_set, protect_rollback, protect_restore, player_message, display_reload.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool": {"type": "string"},
                "arguments": {"type": "object"},
            },
            "required": ["tool"],
            "additionalProperties": False,
        },
    },
]


def call_bridge_tool(name, arguments):
    arguments = require_object(arguments)
    if name == "status":
        return api_call("GET", "/api/v1/status")
    if name == "player_info":
        player = require_string(arguments, "player")
        return api_call("GET", "/api/v1/players/" + urllib.parse.quote(player, safe=""))
    if name == "get_config":
        return api_call("GET", "/api/v1/config")
    if name == "update_config":
        changes = arguments.get("changes")
        if not isinstance(changes, dict):
            raise ValueError("argument `changes` must be an object")
        return api_call("PATCH", "/api/v1/config", body=changes)
    if name == "lookup_protect":
        return api_call("GET", "/api/v1/logs/protect", params=arguments)
    if name == "lookup_economy":
        return api_call("GET", "/api/v1/logs/economy", params=arguments)
    if name == "investigate_player":
        params = {
            "u": require_string(arguments, "player"),
            "since": arguments.get("since"),
            "limit": arguments.get("limit"),
        }
        return api_call("GET", "/api/v1/investigate", params=params)
    if name == "call_tool":
        tool = require_string(arguments, "tool")
        tool_arguments = arguments.get("arguments") or {}
        if not isinstance(tool_arguments, dict):
            raise ValueError("argument `arguments` must be an object")
        return api_call(
            "POST",
            "/api/v1/tools/" + urllib.parse.quote(tool, safe=""),
            body=tool_arguments,
        )
    raise ValueError(f"unknown bridge tool: {name}")


def handle_request(request):
    if not isinstance(request, dict):
        return {"jsonrpc": "2.0", "id": None, "error": {"code": -32600, "message": "Invalid Request"}}
    request_id = request.get("id")
    method = request.get("method")
    params = request.get("params") or {}

    def result(value):
        return {"jsonrpc": "2.0", "id": request_id, "result": value}

    def error(code, message):
        return {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": message}}

    if method == "initialize":
        protocol = params.get("protocolVersion") if isinstance(params, dict) else None
        return result(
            {
                "protocolVersion": protocol or "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
            }
        )
    if method == "notifications/initialized":
        return None
    if method == "ping":
        return result({})
    if method == "tools/list":
        return result({"tools": TOOLS})
    if method == "tools/call":
        if not isinstance(params, dict):
            return error(-32602, "Invalid params")
        name = params.get("name")
        arguments = params.get("arguments") or {}
        try:
            data = call_bridge_tool(name, arguments)
            return result(
                {
                    "content": [
                        {"type": "text", "text": json.dumps(data, ensure_ascii=False)}
                    ]
                }
            )
        except ApiError as exc:
            payload = exc.body if isinstance(exc.body, dict) else {"error": str(exc.body)}
            text = json.dumps(payload, ensure_ascii=False)
            return result(
                {
                    "content": [{"type": "text", "text": text}],
                    "isError": True,
                }
            )
        except Exception as exc:
            return result(
                {
                    "content": [{"type": "text", "text": json.dumps({"error": str(exc)}, ensure_ascii=False)}],
                    "isError": True,
                }
            )
    if request_id is None:
        return None
    return error(-32601, f"Method not found: {method}")


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except Exception as exc:
            response = {
                "jsonrpc": "2.0",
                "id": None,
                "error": {"code": -32700, "message": f"Parse error: {exc}"},
            }
        else:
            if isinstance(request, list):
                responses = []
                for item in request:
                    answer = handle_request(item)
                    if answer is not None:
                        responses.append(answer)
                if not responses:
                    continue
                sys.stdout.write(json.dumps(responses, ensure_ascii=False) + "\n")
                sys.stdout.flush()
                continue
            response = handle_request(request)
            if response is None:
                continue
        sys.stdout.write(json.dumps(response, ensure_ascii=False) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
